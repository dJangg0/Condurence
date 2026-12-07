//! Pull requests for a workspace branch, through the `gh` CLI.
//!
//! Condurence never reads a GitHub token. State comes from `gh pr view`. Creating and merging
//! a PR use `gh pr create` and `gh pr merge`, and `git` pushes the branch and brings the base
//! branch into it.

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::git;
use crate::git::remotes;
use crate::github;
use crate::graph::AgentProvider;
use crate::mcp::compiler;

const PR_TIMEOUT: Duration = Duration::from_secs(60);
const PULL_FIELDS: &str = "number,url,state,isDraft,mergeable,mergeStateStatus,reviewDecision,statusCheckRollup,headRefOid";
/// PRs read for one repository's list. Newer ones come first, so a repository past this many PRs
/// shows its older branches without a merge state.
const LIST_LIMIT: &str = "200";

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ChecksState {
    /// The PR has no checks configured.
    None,
    Pending,
    Passing,
    Failing,
}

/// The fields of a PR that drive the workspace's primary button. States stay as GitHub spells
/// them, so the frontend can match them directly.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestStatus {
    pub number: u64,
    pub url: String,
    /// `OPEN`, `CLOSED` or `MERGED`.
    pub state: String,
    pub is_draft: bool,
    /// `MERGEABLE`, `CONFLICTING`, or `UNKNOWN` while GitHub computes it.
    pub mergeable: String,
    pub merge_state_status: String,
    pub review_decision: Option<String>,
    pub checks: ChecksState,
    /// The commit at the tip of the PR's branch, as GitHub last saw it. For a merged PR this is
    /// the last commit that was merged, so it says whether the branch has moved on since.
    pub head_sha: Option<String>,
}

/// What `sync_with_base` did. `conflicts` lists the files still unmerged when it stopped.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SyncOutcome {
    pub pushed: bool,
    pub conflicts: Vec<String>,
    pub message: String,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
struct GhPull {
    number: u64,
    url: String,
    state: String,
    #[serde(default)]
    is_draft: bool,
    #[serde(default)]
    mergeable: String,
    #[serde(default)]
    merge_state_status: String,
    review_decision: Option<String>,
    #[serde(default)]
    status_check_rollup: Vec<GhCheck>,
    #[serde(default)]
    head_ref_oid: Option<String>,
}

/// One `statusCheckRollup` entry. Check runs carry `status` and `conclusion`. Commit statuses
/// carry `state`.
#[derive(Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct GhCheck {
    pub status: Option<String>,
    pub conclusion: Option<String>,
    pub state: Option<String>,
}

enum Outcome {
    Passing,
    Pending,
    Failing,
}

fn check_outcome(check: &GhCheck) -> Outcome {
    if let Some(status) = check.status.as_deref() {
        if status != "COMPLETED" {
            return Outcome::Pending;
        }
        return match check.conclusion.as_deref() {
            Some("FAILURE" | "TIMED_OUT" | "CANCELLED" | "STARTUP_FAILURE" | "ACTION_REQUIRED") => Outcome::Failing,
            // SUCCESS, NEUTRAL, SKIPPED and STALE do not block a merge.
            _ => Outcome::Passing,
        };
    }
    match check.state.as_deref() {
        Some("PENDING" | "EXPECTED") => Outcome::Pending,
        Some("FAILURE" | "ERROR") => Outcome::Failing,
        _ => Outcome::Passing,
    }
}

/// Collapses the check list into one state. Any failure wins, then anything still running.
pub fn classify_checks(checks: &[GhCheck]) -> ChecksState {
    if checks.is_empty() {
        return ChecksState::None;
    }
    let mut pending = false;
    for check in checks {
        match check_outcome(check) {
            Outcome::Failing => return ChecksState::Failing,
            Outcome::Pending => pending = true,
            Outcome::Passing => {}
        }
    }
    if pending {
        ChecksState::Pending
    } else {
        ChecksState::Passing
    }
}

fn to_status(pull: GhPull) -> PullRequestStatus {
    PullRequestStatus {
        number: pull.number,
        url: pull.url,
        state: pull.state,
        is_draft: pull.is_draft,
        mergeable: if pull.mergeable.is_empty() { "UNKNOWN".into() } else { pull.mergeable },
        merge_state_status: if pull.merge_state_status.is_empty() {
            "UNKNOWN".into()
        } else {
            pull.merge_state_status
        },
        review_decision: pull.review_decision.filter(|decision| !decision.is_empty()),
        checks: classify_checks(&pull.status_check_rollup),
        head_sha: pull.head_ref_oid.filter(|sha| !sha.is_empty()),
    }
}

/// Parses one `gh pr view --json` object.
pub fn parse_pull(json: &[u8]) -> AppResult<PullRequestStatus> {
    let pull: GhPull = serde_json::from_slice(json)?;
    Ok(to_status(pull))
}

/// The PR for `branch`, or `None` when no PR was ever opened from it.
pub async fn status(
    gh: Option<&Path>,
    worktree: &Path,
    branch: &str,
    remote: &str,
) -> AppResult<Option<PullRequestStatus>> {
    let gh = gh.ok_or_else(|| AppError::msg(github::GH_MISSING))?;
    validate_branch(branch)?;
    validate_branch(remote)?;
    let repo = remotes::gh_repo_args(worktree, remote).await;
    let mut args: Vec<&str> = vec!["pr", "view", branch, "--json", PULL_FIELDS];
    args.extend(repo.iter().map(String::as_str));
    let output = github::run_gh_within(gh, worktree, &args, PR_TIMEOUT).await?;
    if !output.status.success() {
        if String::from_utf8_lossy(&output.stderr).contains("no pull requests found") {
            return Ok(None);
        }
        crate::error::bail!("{}", first_line(&output.stderr, "gh pr view failed"));
    }
    parse_pull(&output.stdout).map(Some)
}

/// One PR from the repository's list, with the branch it was opened from.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BranchPull {
    pub branch: String,
    pub number: u64,
    pub url: String,
    /// `OPEN`, `CLOSED` or `MERGED`.
    pub state: String,
    /// The commit at the tip of the PR's branch as GitHub last saw it.
    pub head_sha: Option<String>,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
struct GhListedPull {
    number: u64,
    url: String,
    state: String,
    head_ref_name: String,
    #[serde(default)]
    head_ref_oid: Option<String>,
}

/// Parses the array `gh pr list --json` prints.
pub fn parse_list(json: &[u8]) -> AppResult<Vec<BranchPull>> {
    let pulls: Vec<GhListedPull> = serde_json::from_slice(json)?;
    Ok(pulls
        .into_iter()
        .map(|pull| BranchPull {
            branch: pull.head_ref_name,
            number: pull.number,
            url: pull.url,
            state: pull.state,
            head_sha: pull.head_ref_oid.filter(|sha| !sha.is_empty()),
        })
        .collect())
}

/// Every PR the repository has, open, merged or closed. It is read once for the whole repository, so
/// each workspace can show whether its work has merged without a request of its own.
pub async fn list(gh: Option<&Path>, repo: &Path, remote: &str) -> AppResult<Vec<BranchPull>> {
    let gh = gh.ok_or_else(|| AppError::msg(github::GH_MISSING))?;
    validate_branch(remote)?;
    let repo_args = remotes::gh_repo_args(repo, remote).await;
    let mut args: Vec<&str> = vec![
        "pr",
        "list",
        "--state",
        "all",
        "--limit",
        LIST_LIMIT,
        "--json",
        "number,url,state,headRefName,headRefOid",
    ];
    args.extend(repo_args.iter().map(String::as_str));
    let output = github::run_gh_within(gh, repo, &args, PR_TIMEOUT).await?;
    if !output.status.success() {
        crate::error::bail!("{}", first_line(&output.stderr, "gh pr list failed"));
    }
    parse_list(&output.stdout)
}

/// The title and description a new PR starts from, read from the branch's commits.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestDraft {
    pub title: String,
    pub body: String,
}

/// The default title and description for a branch with these commit subjects, oldest first. One commit
/// names the PR after itself. Several commits take the branch name, and list each subject in the body.
pub fn draft_from_subjects(branch: &str, subjects: &[&str]) -> PullRequestDraft {
    match subjects {
        [only] => PullRequestDraft { title: (*only).to_string(), body: String::new() },
        _ => PullRequestDraft {
            title: branch.to_string(),
            body: subjects.iter().map(|subject| format!("- {subject}")).collect::<Vec<_>>().join("\n"),
        },
    }
}

/// The title and description a new PR of this branch starts from. Reads the branch's commits since the
/// base, so the draft matches what `gh pr create --fill` would have written.
pub async fn draft(worktree: &Path, branch: &str, base: &str, remote: &str) -> AppResult<PullRequestDraft> {
    validate_branch(branch)?;
    validate_branch(base)?;
    validate_branch(remote)?;
    let range = format!("{remote}/{base}..{branch}");
    let log = git::cmd::run(worktree, &["log", "--reverse", "--format=%s", range.as_str()]).await.unwrap_or_default();
    let subjects: Vec<&str> = log.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    Ok(draft_from_subjects(branch, &subjects))
}

/// The most characters a PR title may hold. GitHub accepts longer ones, but a title that long is not a title.
const PR_TITLE_CHARS: usize = 256;

/// Pushes `branch` and opens a PR into `base`. The title and description are the user's when given, and
/// otherwise come from the commits, as `gh pr create --fill` writes them.
pub async fn create(
    gh: Option<&Path>,
    worktree: &Path,
    branch: &str,
    base: &str,
    remote: &str,
    title: Option<&str>,
    body: Option<&str>,
) -> AppResult<PullRequestStatus> {
    let gh = gh.ok_or_else(|| AppError::msg(github::GH_MISSING))?;
    validate_branch(branch)?;
    validate_branch(base)?;
    validate_branch(remote)?;
    // Checked before anything is pushed: a title that gh would refuse must not leave a branch behind.
    let title = title.map(str::trim);
    if let Some(title) = title {
        if title.is_empty() {
            crate::error::bail!("The PR needs a title.");
        }
        if title.contains('\n') || title.chars().count() > PR_TITLE_CHARS {
            crate::error::bail!("A PR title is one line, at most {PR_TITLE_CHARS} characters.");
        }
    }
    // A branch with no commits beyond the base has nothing for a PR to show. Checked before the push,
    // so no empty branch is published, and so `gh` is not left to fail with its own message.
    // If the base's remote-tracking ref is missing, the check is skipped and gh decides as before.
    let ahead_range = format!("{remote}/{base}..{branch}");
    if let Ok(count) = git::cmd::run(worktree, &["rev-list", "--count", ahead_range.as_str()]).await {
        if count.trim() == "0" {
            crate::error::bail!(
                "{branch} has no commits beyond {remote}/{base} yet, so there is no PR to open. Commit your changes first, then create the PR."
            );
        }
    }
    // Push first, so `gh pr create` never has to ask about an unpushed branch.
    git::cmd::run(worktree, &["push", "--set-upstream", remote, branch]).await?;
    let repo = remotes::gh_repo_args(worktree, remote).await;
    // `=` keeps a title or body that starts with a dash from being read as a flag.
    let title_arg = title.map(|title| format!("--title={title}"));
    let body_arg = format!("--body={}", body.unwrap_or(""));
    let mut args: Vec<&str> = vec!["pr", "create", "--base", base, "--head", branch];
    match &title_arg {
        Some(title_arg) => args.extend([title_arg.as_str(), body_arg.as_str()]),
        None => args.push("--fill"),
    }
    args.extend(repo.iter().map(String::as_str));
    let output = github::run_gh_within(gh, worktree, &args, PR_TIMEOUT).await?;
    if !output.status.success() {
        crate::error::bail!("{}", first_line(&output.stderr, "gh pr create failed"));
    }
    status(Some(gh), worktree, branch, remote)
        .await?
        .ok_or_else(|| AppError::msg("the PR was created, but gh could not read it back"))
}

/// Moves a workspace onto a new branch at its current commit, bringing its commits and its
/// uncommitted edits along. Work done on the base branch itself cannot be a PR, because a PR needs a
/// branch of its own to start from. This gives it one. The branch it leaves is not touched, so
/// commits made there stay there. Only ever runs from an explicit user action.
pub async fn start_branch(worktree: &Path, branch: &str) -> AppResult<()> {
    validate_branch(branch)?;
    git::cmd::run(worktree, &["switch", "--create", branch]).await?;
    Ok(())
}

/// Stages every change in the worktree and commits it, so a PR opened afterwards includes the
/// agent's edits. Returns the new commit, or `None` when nothing was changed. Only ever runs from
/// an explicit user action, never automatically.
pub async fn commit_changes(worktree: &Path, message: &str) -> AppResult<Option<String>> {
    let message = message.trim();
    if message.is_empty() {
        crate::error::bail!("Write a commit message before committing the changes.");
    }
    if git::cmd::run(worktree, &["status", "--porcelain"]).await?.trim().is_empty() {
        return Ok(None);
    }
    git::cmd::run(worktree, &["add", "-A"]).await?;
    git::cmd::run(worktree, &["commit", "-m", message]).await?;
    let head = git::cmd::run(worktree, &["rev-parse", "HEAD"]).await?;
    Ok(Some(head.trim().to_string()))
}

/// Squash-merges the PR for `branch`. The check runs here as well as on GitHub, so the app
/// never asks for a merge it already knows will be refused.
pub async fn merge(gh: Option<&Path>, worktree: &Path, branch: &str, remote: &str) -> AppResult<PullRequestStatus> {
    let gh = gh.ok_or_else(|| AppError::msg(github::GH_MISSING))?;
    let current = status(Some(gh), worktree, branch, remote)
        .await?
        .ok_or_else(|| AppError::msg("This branch has no pull request yet."))?;
    if let Some(reason) = merge_blocker(&current) {
        crate::error::bail!("{reason}");
    }
    let number = current.number.to_string();
    let repo = remotes::gh_repo_args(worktree, remote).await;
    let mut args: Vec<&str> = vec!["pr", "merge", number.as_str(), "--squash"];
    args.extend(repo.iter().map(String::as_str));
    let output = github::run_gh_within(gh, worktree, &args, PR_TIMEOUT).await?;
    if !output.status.success() {
        crate::error::bail!("{}", first_line(&output.stderr, "gh pr merge failed"));
    }
    status(Some(gh), worktree, branch, remote)
        .await?
        .ok_or_else(|| AppError::msg("the PR was merged, but gh could not read it back"))
}

/// Why a PR cannot be merged yet, or `None` when it can.
fn merge_blocker(pr: &PullRequestStatus) -> Option<String> {
    match pr.state.as_str() {
        "OPEN" => {}
        "MERGED" => return Some("This PR is already merged.".into()),
        _ => return Some("This PR is closed.".into()),
    }
    if pr.is_draft {
        return Some("Mark the PR ready for review before merging.".into());
    }
    if pr.mergeable == "CONFLICTING" || pr.merge_state_status == "DIRTY" {
        return Some("The PR has conflicts. Resolve them first.".into());
    }
    if pr.mergeable != "MERGEABLE" {
        return Some("GitHub is still checking mergeability. Try again in a moment.".into());
    }
    if pr.merge_state_status == "BLOCKED" {
        return Some("Branch protection is blocking this merge. Approve it or meet the requirement on GitHub.".into());
    }
    match pr.checks {
        ChecksState::Failing => Some("Checks are failing.".into()),
        ChecksState::Pending => Some("Checks are still running.".into()),
        ChecksState::None | ChecksState::Passing => None,
    }
}

/// Brings `base` into the branch and pushes it, so the PR picks up the merge.
///
/// If `base` conflicts with the branch, the merge stays open and `conflicts` lists the files.
/// The caller then starts an agent to resolve them. The next call finishes the merge once the
/// conflicts are gone.
pub async fn sync_with_base(worktree: &Path, branch: &str, base: &str, remote: &str) -> AppResult<SyncOutcome> {
    validate_branch(branch)?;
    validate_branch(base)?;
    validate_branch(remote)?;
    let merging = git::cmd::raw(worktree, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])
        .await?
        .status
        .success();

    if merging {
        let conflicts = unmerged_files(worktree).await?;
        if !conflicts.is_empty() {
            return Ok(SyncOutcome {
                pushed: false,
                conflicts,
                message: format!("Conflicts with {remote}/{base} are still open. Resolve them, then press Resolve again."),
            });
        }
        git::cmd::run(worktree, &["commit", "--no-edit"]).await?;
    } else {
        // Refuse to merge over uncommitted work. Git would carry it along into the merge commit.
        if !git::cmd::run(worktree, &["status", "--porcelain"]).await?.trim().is_empty() {
            crate::error::bail!("Commit or stash your changes before syncing with {base}.");
        }
        git::cmd::run(worktree, &["fetch", remote, base]).await?;
        let remote_base = format!("{remote}/{base}");
        let merge = git::cmd::raw(worktree, &["merge", "--no-edit", remote_base.as_str()]).await?;
        if !merge.status.success() {
            let conflicts = unmerged_files(worktree).await?;
            if conflicts.is_empty() {
                crate::error::bail!("{}", first_line(&merge.stderr, "git merge failed"));
            }
            return Ok(SyncOutcome {
                pushed: false,
                conflicts,
                message: format!("{remote}/{base} conflicts with this branch."),
            });
        }
    }

    git::cmd::run(worktree, &["push", remote, branch]).await?;
    Ok(SyncOutcome {
        pushed: true,
        conflicts: vec![],
        message: format!("Merged {remote}/{base} and pushed {branch}. Checks will run again."),
    })
}

async fn unmerged_files(worktree: &Path) -> AppResult<Vec<String>> {
    let text = git::cmd::run(worktree, &["diff", "--name-only", "--diff-filter=U"]).await?;
    Ok(text.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_string).collect())
}

/// What a review covers and what the reviewer is told about the run. Each field is optional, so a
/// review that selects nothing is refused.
#[derive(Deserialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct ReviewContext {
    /// Commits on the branch since the base: the content of the PR.
    pub committed: bool,
    /// Edits that are not committed yet.
    pub uncommitted: bool,
    /// The commit list since the base.
    pub commit_log: bool,
    /// The run's goal, to judge the change against.
    pub goal: Option<String>,
    /// What the run's agents were asked and what each returned.
    pub handoffs: Option<String>,
    /// A command that verifies the change. The reviewer runs it and reports the result.
    pub test_command: Option<String>,
    /// Anything specific the reviewer should look for.
    pub focus: Option<String>,
    /// The repository's standing review preferences, sent with every review.
    pub preferences: Option<String>,
}

/// Longest free text sent to the reviewer, so a long run cannot overflow the command line.
const REVIEW_TEXT_CHARS: usize = 8_000;

/// Trimmed, bounded text, or `None` when there is nothing to say.
fn clean(text: &Option<String>) -> Option<String> {
    let trimmed = text.as_deref()?.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(REVIEW_TEXT_CHARS).collect())
}

/// The prompt a review starts with. It names the diffs to read, puts in the context the user chose,
/// and forbids edits, so the reviewer reports without changing the work.
pub fn review_prompt(base: &str, context: &ReviewContext) -> AppResult<String> {
    validate_branch(base)?;
    if !context.committed && !context.uncommitted {
        crate::error::bail!("Choose what to review: committed changes, uncommitted edits, or both.");
    }
    let mut out = format!(
        "Review the changes on this branch against {base}. Do not edit files, commit, or push.\n"
    );
    if let Some(goal) = clean(&context.goal) {
        out.push_str(&format!("\n## Goal\n{goal}\n"));
    }
    if let Some(preferences) = clean(&context.preferences) {
        out.push_str(&format!("\n## Repository preferences\n{preferences}\n"));
    }
    if let Some(handoffs) = clean(&context.handoffs) {
        out.push_str(&format!("\n## How this run got here\n{handoffs}\n"));
    }
    out.push_str("\n## What to read\n");
    if context.committed {
        out.push_str(&format!("- Committed changes: `git diff {base}...HEAD`\n"));
    }
    if context.uncommitted {
        out.push_str("- Uncommitted edits: `git status --short` and `git diff`. Read new files directly.\n");
    }
    if context.commit_log {
        out.push_str(&format!("- Commits: `git log --oneline {base}..HEAD`\n"));
    }
    if let Some(focus) = clean(&context.focus) {
        out.push_str(&format!("\n## Focus\n{focus}\n"));
    }
    if let Some(command) = clean(&context.test_command) {
        out.push_str(&format!("\n## Verify\nRun `{command}` and report the result.\n"));
    }
    out.push_str(
        "\n## Report\nList correctness bugs, risky changes and missing tests, most severe first, each with its file and line. \
         End with a verdict: approve, or changes requested.\n",
    );
    Ok(out)
}

/// The reasoning effort levels each provider's CLI accepts for an action. Mirrors `ACTION_EFFORTS`
/// in `src/lib/preferences.ts`. OpenCode takes the level as a model variant, so it needs a model.
pub fn action_effort_levels(provider: AgentProvider) -> &'static [&'static str] {
    match provider {
        AgentProvider::Claude | AgentProvider::Gemini => &["low", "medium", "high", "xhigh", "max"],
        AgentProvider::Codex => &["minimal", "low", "medium", "high", "xhigh"],
        AgentProvider::Opencode => &["low", "medium", "high", "max"],
    }
}

/// How an action (Create PR, resolve conflicts, review) opens its agent: the arguments of an
/// interactive session that starts on `prompt`, and any environment it needs. The model and effort
/// are the global choice from Settings; an empty or absent value leaves it to the CLI. A model must
/// look like a model id, so it can never be read as another flag, and an effort must be a level the
/// provider accepts.
pub fn action_invocation(
    provider: AgentProvider,
    model: Option<&str>,
    effort: Option<&str>,
    prompt: String,
) -> AppResult<(Vec<String>, Vec<(String, String)>)> {
    let model = model.map(str::trim).unwrap_or("");
    if !model.is_empty() {
        let valid = model.len() <= 128
            && !model.starts_with('-')
            && model.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '/' | '[' | ']' | '@' | '#'));
        if !valid {
            crate::error::bail!("'{model}' is not a valid model name");
        }
    }
    let effort = effort.map(str::trim).unwrap_or("");
    if !effort.is_empty() && !action_effort_levels(provider).contains(&effort) {
        crate::error::bail!("'{effort}' is not a reasoning effort {} accepts", provider_label(provider));
    }
    let mut args = Vec::new();
    let mut env = Vec::new();
    match provider {
        AgentProvider::Claude => {
            compiler::push_model(&mut args, model, "--model");
            if !effort.is_empty() {
                args.extend(["--effort".into(), effort.into()]);
            }
            args.push(prompt);
        }
        AgentProvider::Codex => {
            compiler::push_model(&mut args, model, "-m");
            if !effort.is_empty() {
                args.extend(["-c".into(), format!("model_reasoning_effort=\"{effort}\"")]);
            }
            args.push(prompt);
        }
        AgentProvider::Gemini => {
            compiler::push_model(&mut args, model, "--model");
            compiler::push_agy_effort(&mut args, model, effort);
            args.extend(crate::auth::gemini_key::agy_args());
            env.extend(crate::auth::gemini_key::agy_env());
            args.extend(["-i".into(), prompt]);
        }
        AgentProvider::Opencode => {
            compiler::push_model(&mut args, &compiler::opencode_model(model, effort), "-m");
            args.extend(["--prompt".into(), prompt]);
        }
    }
    Ok((args, env))
}

/// The provider's name as Settings shows it.
pub fn provider_label(provider: AgentProvider) -> &'static str {
    match provider {
        AgentProvider::Claude => "Claude Code",
        AgentProvider::Codex => "Codex",
        AgentProvider::Gemini => "Gemini",
        AgentProvider::Opencode => "OpenCode",
    }
}

/// The first message an agent receives when it opens in a workspace. Only the base branch is
/// interpolated, and it is validated first.
pub fn task_prompt(task: &str, base: &str, preferences: Option<&str>, remote: Option<&str>) -> AppResult<String> {
    validate_branch(base)?;
    let remote = remote.map(str::trim).filter(|r| !r.is_empty()).unwrap_or("origin");
    validate_branch(remote)?;
    match task {
        "review" => {
            let mut prompt = format!(
                "Review the changes on this branch against {remote}/{base}. Run `git diff {remote}/{base}...HEAD` \
                 and read the changed files. List correctness bugs, risky changes and missing tests, most severe \
                 first, with file and line references. Do not edit files."
            );
            if let Some(preferences) = clean_text(preferences) {
                prompt.push_str(&format!("\n\n## Repository preferences\n{preferences}"));
            }
            Ok(prompt)
        }
        "create-pr" => {
            let mut prompt = format!(
                "Open a pull request for this branch into {base}.\n\
                 1. Run `git status` and `git log --oneline {remote}/{base}..HEAD` to see what the branch holds.\n\
                 2. Commit any uncommitted changes, with a message that says what the change does. Leave out files that \
                 should not be committed, such as secrets or build output.\n\
                 3. If the branch has no upstream yet and its name is generic (the base branch, a placeholder such as \
                 `oc/<id>/changes`, or a random workspace name), rename it with `git branch -m` to a short name \
                 that summarizes the changes, like `feat/dark-mode-toggle` or `fix/login-redirect`: a `feat/`, \
                 `fix/`, `refactor/`, `docs/` or `chore/` prefix, lowercase words joined by hyphens, under 40 characters. \
                 Keep the name if it is already descriptive or already pushed.\n\
                 4. Push the branch to `{remote}`, setting its upstream if it has none.\n\
                 5. Read `git diff {remote}/{base}...HEAD` to understand the change, then open the PR with \
                 `gh pr create --base {base} --title <title> --body <description>`. You write both, from the diff: \
                 not from the branch name, the commit subjects or the request that started the work.\n\
                 - Title: one line under 70 characters, in the imperative, saying what the PR does, like \
                 `Add a dark mode toggle to settings`.\n\
                 - Description: one or two sentences on what changed and why, then a short bullet list of the notable \
                 changes. Mention how it was tested if you know. Plain, readable prose; no headings for a small PR.\n\
                 Do not merge the PR. When it is open, print its URL. If something blocks you, stop and say what."
            );
            if let Some(preferences) = clean_text(preferences) {
                prompt.push_str(&format!(
                    "\n\n## Repository PR preferences\nFollow these instructions when you commit and open the PR. \
                     They are guidance for you, not text to paste into the PR.\n\n{preferences}"
                ));
            }
            Ok(prompt)
        }
        "resolve" => Ok(format!(
            "This branch conflicts with {remote}/{base}. Run `git status` to list the conflicted files. Resolve \
             each conflict, keeping the intent of both sides, then `git add` the files and run \
             `git commit --no-edit`. Do not push. Stop and ask if a conflict is unclear."
        )),
        other => crate::error::bail!("'{other}' is not an agent task"),
    }
}

/// Trimmed text, or `None` when there is nothing to say. Used for free text that goes into a prompt.
fn clean_text(text: Option<&str>) -> Option<String> {
    let trimmed = text?.trim();
    (!trimmed.is_empty()).then(|| trimmed.chars().take(REVIEW_TEXT_CHARS).collect())
}

/// Branch names reach git and gh as arguments. Refuse anything that could read as an option or
/// that git would reject outright.
fn validate_branch(name: &str) -> AppResult<()> {
    let forbidden = |c: char| c.is_whitespace() || c.is_control() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\');
    let ok = !name.is_empty() && !name.starts_with('-') && !name.contains("..") && !name.chars().any(forbidden);
    if ok {
        Ok(())
    } else {
        crate::error::bail!("'{name}' is not a valid branch name")
    }
}

fn first_line(stderr: &[u8], fallback: &str) -> String {
    String::from_utf8_lossy(stderr)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| fallback.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MERGED_PR: &str = r#"{"isDraft":false,"mergeStateStatus":"UNKNOWN","mergeable":"UNKNOWN","number":1,"reviewDecision":"","state":"MERGED","statusCheckRollup":[],"url":"https://github.com/o/r/pull/1"}"#;

    #[test]
    fn the_repository_list_names_each_pr_by_its_branch() {
        let json = br#"[
            {"number":4,"url":"https://github.com/o/r/pull/4","state":"OPEN","headRefName":"oc/a/changes","headRefOid":"abc"},
            {"number":2,"url":"https://github.com/o/r/pull/2","state":"MERGED","headRefName":"feature/x","headRefOid":""}
        ]"#;
        let pulls = parse_list(json).unwrap();
        assert_eq!(pulls.len(), 2);
        assert_eq!(pulls[0].branch, "oc/a/changes");
        assert_eq!(pulls[0].state, "OPEN");
        assert_eq!(pulls[0].head_sha.as_deref(), Some("abc"));
        assert_eq!(pulls[1].branch, "feature/x");
        assert_eq!(pulls[1].head_sha, None, "an empty head is no head");
    }

    fn run(status: Option<&str>, conclusion: Option<&str>) -> GhCheck {
        GhCheck { status: status.map(String::from), conclusion: conclusion.map(String::from), state: None }
    }

    fn commit_status(state: &str) -> GhCheck {
        GhCheck { status: None, conclusion: None, state: Some(state.into()) }
    }

    fn open_pr() -> PullRequestStatus {
        PullRequestStatus {
            number: 7,
            url: "https://github.com/o/r/pull/7".into(),
            state: "OPEN".into(),
            is_draft: false,
            mergeable: "MERGEABLE".into(),
            merge_state_status: "CLEAN".into(),
            review_decision: None,
            checks: ChecksState::Passing,
            head_sha: None,
        }
    }

    #[test]
    fn the_commit_at_the_tip_of_the_pr_is_read_and_an_empty_one_is_ignored() {
        let with_sha = br#"{"number":7,"url":"u","state":"MERGED","headRefOid":"abc123"}"#;
        assert_eq!(parse_pull(with_sha).unwrap().head_sha.as_deref(), Some("abc123"));
        let empty = br#"{"number":7,"url":"u","state":"OPEN","headRefOid":""}"#;
        assert_eq!(parse_pull(empty).unwrap().head_sha, None);
        let missing = br#"{"number":7,"url":"u","state":"OPEN"}"#;
        assert_eq!(parse_pull(missing).unwrap().head_sha, None);
    }

    #[test]
    fn parses_a_merged_pr_with_no_checks_and_empty_review_decision() {
        let pr = parse_pull(MERGED_PR.as_bytes()).expect("gh output should parse");
        assert_eq!(pr.state, "MERGED");
        assert_eq!(pr.checks, ChecksState::None);
        assert_eq!(pr.review_decision, None);
        assert_eq!(pr.mergeable, "UNKNOWN");
    }

    #[test]
    fn no_checks_means_none_and_all_green_means_passing() {
        assert_eq!(classify_checks(&[]), ChecksState::None);
        assert_eq!(
            classify_checks(&[run(Some("COMPLETED"), Some("SUCCESS")), run(Some("COMPLETED"), Some("SKIPPED"))]),
            ChecksState::Passing
        );
        assert_eq!(classify_checks(&[commit_status("SUCCESS")]), ChecksState::Passing);
    }

    #[test]
    fn running_checks_are_pending_and_a_failure_outranks_them() {
        assert_eq!(classify_checks(&[run(Some("IN_PROGRESS"), None)]), ChecksState::Pending);
        assert_eq!(classify_checks(&[commit_status("PENDING")]), ChecksState::Pending);
        assert_eq!(
            classify_checks(&[run(Some("IN_PROGRESS"), None), run(Some("COMPLETED"), Some("FAILURE"))]),
            ChecksState::Failing
        );
        assert_eq!(classify_checks(&[commit_status("ERROR")]), ChecksState::Failing);
    }

    #[test]
    fn merge_is_refused_for_conflicts_drafts_running_or_failing_checks() {
        let mut pr = open_pr();
        assert_eq!(merge_blocker(&pr), None);

        pr.mergeable = "CONFLICTING".into();
        pr.merge_state_status = "DIRTY".into();
        assert!(merge_blocker(&pr).unwrap().contains("conflicts"));

        let mut draft = open_pr();
        draft.is_draft = true;
        assert!(merge_blocker(&draft).unwrap().contains("ready for review"));

        let mut running = open_pr();
        running.checks = ChecksState::Pending;
        assert!(merge_blocker(&running).unwrap().contains("still running"));

        let mut failing = open_pr();
        failing.checks = ChecksState::Failing;
        assert!(merge_blocker(&failing).unwrap().contains("failing"));

        let mut merged = open_pr();
        merged.state = "MERGED".into();
        assert!(merge_blocker(&merged).unwrap().contains("already merged"));
    }

    fn review(committed: bool, uncommitted: bool) -> ReviewContext {
        ReviewContext { committed, uncommitted, ..ReviewContext::default() }
    }

    #[test]
    fn a_review_names_the_diffs_and_forbids_edits() {
        let text = review_prompt("origin/main", &review(true, true)).unwrap();
        assert!(text.contains("against origin/main"));
        assert!(text.contains("Do not edit files"));
        assert!(text.contains("git diff origin/main...HEAD"));
        assert!(text.contains("git status --short"));
        assert!(!text.contains("## Goal"), "nothing was asked for, so nothing is added");
    }

    #[test]
    fn only_the_chosen_scope_is_read() {
        let committed_only = review_prompt("origin/main", &review(true, false)).unwrap();
        assert!(committed_only.contains("git diff origin/main...HEAD"));
        assert!(!committed_only.contains("git status --short"));

        let uncommitted_only = review_prompt("origin/main", &review(false, true)).unwrap();
        assert!(!uncommitted_only.contains("...HEAD"));
        assert!(uncommitted_only.contains("git status --short"));
    }

    #[test]
    fn the_chosen_context_is_included_and_blank_text_is_not() {
        let context = ReviewContext {
            committed: true,
            commit_log: true,
            goal: Some("  add dark mode  ".into()),
            handoffs: Some("CEO → Senior Dev: wrote the toggle".into()),
            test_command: Some("npm test".into()),
            focus: Some("   ".into()),
            ..ReviewContext::default()
        };
        let text = review_prompt("origin/main", &context).unwrap();
        assert!(text.contains("## Goal\nadd dark mode\n"));
        assert!(text.contains("## How this run got here"));
        assert!(text.contains("git log --oneline origin/main..HEAD"));
        assert!(text.contains("Run `npm test` and report the result."));
        assert!(!text.contains("## Focus"), "a blank focus adds nothing");
    }

    #[test]
    fn a_review_with_nothing_selected_is_refused_and_long_text_is_bounded() {
        assert!(review_prompt("origin/main", &review(false, false)).is_err());
        assert!(review_prompt("--force", &review(true, false)).is_err());

        let prefs = ReviewContext { committed: true, preferences: Some("Check migrations.".into()), ..ReviewContext::default() };
        assert!(review_prompt("origin/main", &prefs).unwrap().contains("## Repository preferences\nCheck migrations."));
        let long = ReviewContext { committed: true, focus: Some("x".repeat(50_000)), ..ReviewContext::default() };
        let text = review_prompt("origin/main", &long).unwrap();
        assert!(text.len() < 10_000, "free text is capped, got {} bytes", text.len());
    }

    #[test]
    fn a_draft_names_a_single_commit_after_itself_and_lists_several() {
        assert_eq!(draft_from_subjects("aatrox", &["Fix login"]), PullRequestDraft { title: "Fix login".into(), body: String::new() });
        assert_eq!(
            draft_from_subjects("aatrox", &["Add a", "Add b"]),
            PullRequestDraft { title: "aatrox".into(), body: "- Add a\n- Add b".into() }
        );
        assert_eq!(draft_from_subjects("aatrox", &[]), PullRequestDraft { title: "aatrox".into(), body: String::new() });
    }

    #[test]
    fn an_action_model_and_effort_become_flags_and_odd_values_are_refused() {
        let args = |provider, model, effort| action_invocation(provider, model, effort, "PROMPT".into()).map(|(args, _)| args);
        assert_eq!(args(AgentProvider::Claude, None, None).unwrap(), vec!["PROMPT"]);
        assert_eq!(args(AgentProvider::Claude, Some("  "), Some("")).unwrap(), vec!["PROMPT"]);
        assert_eq!(args(AgentProvider::Claude, Some(" claude-sonnet-5-5 "), None).unwrap(), vec!["--model", "claude-sonnet-5-5", "PROMPT"]);
        assert_eq!(
            args(AgentProvider::Claude, Some("opus[1m]"), Some("high")).unwrap(),
            vec!["--model", "opus[1m]", "--effort", "high", "PROMPT"]
        );
        assert!(args(AgentProvider::Claude, Some("--dangerously-skip-permissions"), None).is_err());
        assert!(args(AgentProvider::Claude, Some("opus; rm -rf"), None).is_err());
        assert!(args(AgentProvider::Claude, None, Some("ultra")).is_err());
        assert!(args(AgentProvider::Claude, None, Some("--yolo")).is_err());
    }

    #[test]
    fn every_provider_opens_an_action_with_its_own_flags() {
        let args = |provider, model, effort| action_invocation(provider, model, effort, "PROMPT".into()).unwrap().0;
        assert_eq!(
            args(AgentProvider::Codex, Some("gpt-6"), Some("minimal")),
            vec!["-m", "gpt-6", "-c", "model_reasoning_effort=\"minimal\"", "PROMPT"]
        );
        assert_eq!(
            args(AgentProvider::Gemini, None, Some("xhigh")),
            vec!["--effort", "xhigh", "-i", "PROMPT"]
        );
        // agy refuses --effort for a model that names its own level.
        assert_eq!(
            args(AgentProvider::Gemini, Some("gemini-4-neon-high"), Some("xhigh")),
            vec!["--model", "gemini-4-neon-high", "-i", "PROMPT"]
        );
        assert_eq!(
            args(AgentProvider::Opencode, Some("anthropic/claude-opus-5-5"), Some("max")),
            vec!["-m", "anthropic/claude-opus-5-5#max", "--prompt", "PROMPT"]
        );
        assert_eq!(args(AgentProvider::Opencode, None, Some("max")), vec!["--prompt", "PROMPT"], "a variant needs a model");
        // Each provider only takes its own levels.
        assert!(action_invocation(AgentProvider::Codex, None, Some("max"), "P".into()).is_err());
        assert!(action_invocation(AgentProvider::Claude, None, Some("minimal"), "P".into()).is_err());
    }

    #[test]
    fn agent_tasks_are_known_and_the_base_is_checked() {
        assert!(task_prompt("review", "main", None, None).unwrap().contains("origin/main...HEAD"));
        assert!(task_prompt("resolve", "main", None, None).unwrap().contains("conflicts with origin/main"));
        assert!(task_prompt("deploy", "main", None, None).is_err());
        assert!(task_prompt("review", "main; rm -rf", None, None).is_err());
        let with = task_prompt("review", "main", Some("  Check migrations.  "), None).unwrap();
        assert!(with.ends_with("## Repository preferences\nCheck migrations."), "{with}");
        assert!(!task_prompt("review", "main", Some("   "), None).unwrap().contains("Repository preferences"));
        let pr = task_prompt("create-pr", "main", Some("Create only one PR."), None).unwrap();
        assert!(pr.contains("gh pr create --base main"));
        assert!(pr.contains("git diff origin/main...HEAD") && pr.contains("under 70 characters"));
        assert!(pr.contains("## Repository PR preferences") && pr.ends_with("Create only one PR."));
        assert!(!task_prompt("create-pr", "main", None, None).unwrap().contains("PR preferences"));
        let rename = task_prompt("create-pr", "main", None, None).unwrap();
        assert!(rename.contains("git branch -m") && rename.contains("already pushed"));
        let upstream = task_prompt("create-pr", "main", None, Some("upstream")).unwrap();
        assert!(upstream.contains("upstream/main..HEAD") && upstream.contains("Push the branch to `upstream`"));
        assert!(!upstream.contains("origin"));
        assert!(task_prompt("create-pr", "main", None, Some("-x")).is_err());
    }

    #[test]
    fn branch_names_that_could_read_as_options_or_break_git_are_refused() {
        assert!(validate_branch("dJangg0/ade-orchestration").is_ok());
        assert!(validate_branch("feature_v2.1").is_ok());
        assert!(validate_branch("--force").is_err());
        assert!(validate_branch("a..b").is_err());
        assert!(validate_branch("has space").is_err());
        assert!(validate_branch("").is_err());
    }
}
