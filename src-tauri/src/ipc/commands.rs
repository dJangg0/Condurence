//! `#[tauri::command]` handlers. Each one validates its input and delegates to the
//! runtime. Names and payloads follow HANDOFF §6.4.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tauri::State;

use crate::auth::{self, ProviderAuth};
use crate::env::resolver;
use crate::error::{AppError, AppResult};
use crate::git::{self, diff_engine::FileDiff, worktree::{self, MergeResult, WorktreeInfo}};
use crate::github::{self, GitHubAccount, RepoConnection, RepoSummary};
use crate::graph::{self, AgentProvider, OrchestrationGraph};
use crate::models::{self, ModelOption};
use crate::pty::SpawnSpec;
use crate::pulls;
use crate::usage::{self, ProviderUsage};
use crate::runtime::{now_ms, state_db::{RepoRecord, RunEvent, RunRecord, StateDb}, CoreRuntime, RepoMetadata};
use crate::settings::{self, RepoGitSettings};
use crate::workspaces;

type Runtime<'a> = State<'a, Arc<CoreRuntime>>;

const DEFAULT_COLS: u16 = 120;
const DEFAULT_ROWS: u16 = 32;

// ---------------------------------------------------------------- repositories

#[tauri::command]
pub async fn open_repository(runtime: Runtime<'_>, path: String) -> AppResult<RepoMetadata> {
    runtime.open_repository(&path).await
}

#[tauri::command]
pub fn list_recent_repositories(runtime: Runtime<'_>) -> AppResult<Vec<RepoRecord>> {
    runtime.recent_repositories()
}

#[tauri::command]
pub fn list_archived_repositories(runtime: Runtime<'_>) -> AppResult<Vec<RepoRecord>> {
    runtime.archived_repositories()
}

/// Hides a repository from Recent, or restores it. Never touches files on disk.
#[tauri::command]
pub fn archive_repository(runtime: Runtime<'_>, path: String, archived: bool) -> AppResult<()> {
    runtime.db.set_repo_archived(&path, archived)
}

/// Removes a repository from the app's lists. Never touches files on disk.
#[tauri::command]
pub fn forget_repository(runtime: Runtime<'_>, path: String) -> AppResult<()> {
    runtime.db.forget_repo(&path)
}

#[tauri::command]
pub async fn load_graph(repo_path: String) -> AppResult<OrchestrationGraph> {
    let root = git::workspace_root(Path::new(&repo_path)).await?;
    graph::load(&root)
}

/// The built-in roles, the app's own and this workspace's pinned ones, for the role dropdown.
#[tauri::command]
pub async fn list_roles(repo_path: String) -> AppResult<crate::roles::RoleList> {
    let root = git::workspace_root(Path::new(&repo_path)).await?;
    Ok(crate::roles::list(&root))
}

/// Saves a new role in the app's own roles folder, so it is in every workspace.
#[tauri::command]
pub async fn save_role(repo_path: String, role: crate::roles::Role) -> AppResult<crate::roles::RoleInfo> {
    let root = git::workspace_root(Path::new(&repo_path)).await?;
    crate::roles::save_new(&root, role)
}

/// Writes the context files the built-in roles lean on (AGENTS.md, docs/roles, skills, folders) where they
/// are missing, never overwriting. Returns the paths it created.
#[tauri::command]
pub async fn scaffold_role_context(repo_path: String, role_ids: Option<Vec<String>>) -> AppResult<Vec<String>> {
    let root = git::workspace_root(Path::new(&repo_path)).await?;
    crate::roles::scaffold_role_context(&root, &role_ids.unwrap_or_default())
}

#[tauri::command]
pub async fn save_graph(repo_path: String, graph: OrchestrationGraph) -> AppResult<()> {
    let root = git::workspace_root(Path::new(&repo_path)).await?;
    graph::save(&root, &graph)
}

// ---------------------------------------------------------------- worktrees

/// The repository's workspaces. The helper workspaces a run makes for its agents belong to the
/// workspace the run was started from, so they are left out.
#[tauri::command]
pub async fn list_worktrees(repo_path: String) -> AppResult<Vec<WorktreeInfo>> {
    workspaces::visible_worktrees(Path::new(&repo_path)).await
}

#[tauri::command]
pub async fn create_worktree(
    runtime: Runtime<'_>,
    repo_path: String,
    branch_name: String,
    folder_name: String,
    start_point: Option<String>,
) -> AppResult<WorktreeInfo> {
    worktree::create_worktree(
        &runtime.locks,
        Path::new(&repo_path),
        &branch_name,
        &folder_name,
        start_point.as_deref(),
    )
    .await
}

/// What archiving a workspace would discard and keep, for its confirmation. Changes nothing.
#[tauri::command]
pub async fn archive_preview(
    runtime: Runtime<'_>,
    repo_path: String,
    worktree_path: String,
    branch: Option<String>,
) -> AppResult<workspaces::ArchivePreview> {
    let settings = repo_settings(&runtime.db, &repo_path)?;
    workspaces::archive_preview(gh_binary().as_deref(), Path::new(&worktree_path), branch.as_deref(), &settings.remote).await
}

/// Archives a workspace on the user's request: removes its folder and, when the repository's
/// settings say so and nothing is lost, its branch. Uncommitted changes need `discard_changes`.
#[tauri::command]
pub async fn archive_workspace(
    runtime: Runtime<'_>,
    repo_path: String,
    branch: Option<String>,
    folder_name: String,
    discard_changes: bool,
) -> AppResult<workspaces::ArchiveOutcome> {
    let settings = repo_settings(&runtime.db, &repo_path)?;
    workspaces::archive_workspace(
        &runtime.locks,
        gh_binary().as_deref(),
        Path::new(&repo_path),
        branch.as_deref(),
        &folder_name,
        &settings.remote,
        settings.delete_branch_on_archive,
        discard_changes,
    )
    .await
}

#[tauri::command]
pub async fn merge_worktree(
    runtime: Runtime<'_>,
    repo_path: String,
    branch_name: String,
    target_branch: String,
    squash: bool,
) -> AppResult<MergeResult> {
    worktree::merge_worktree(&runtime.locks, Path::new(&repo_path), &branch_name, &target_branch, squash).await
}

/// What a branch would put in a PR: its commits since the base. Uncommitted edits are not included.
#[tauri::command]
pub async fn get_branch_diff(worktree_path: String, base: String) -> AppResult<Vec<FileDiff>> {
    if !settings::valid_name(&base) {
        crate::error::bail!("'{base}' is not a valid base");
    }
    git::diff_engine::branch_diff(Path::new(&worktree_path), &base).await
}

#[tauri::command]
pub async fn get_git_diff(worktree_path: String) -> AppResult<Vec<FileDiff>> {
    git::diff_engine::worktree_diff(&PathBuf::from(worktree_path)).await
}

/// Every file of a workspace that git lists, for the All files tab.
#[tauri::command]
pub async fn list_worktree_files(worktree_path: String) -> AppResult<git::files::FileListing> {
    git::files::list_files(Path::new(&worktree_path)).await
}

/// The text of one listed file. Ignored files, paths outside the workspace and links that lead out
/// of it are refused.
#[tauri::command]
pub async fn read_worktree_file(worktree_path: String, path: String) -> AppResult<git::files::FileContent> {
    git::files::read_file(Path::new(&worktree_path), &path).await
}

/// Saves a file of a workspace: any file the All files tab lists, or a `.env` file. Paths outside the
/// workspace and `.git` are refused.
#[tauri::command]
pub async fn write_worktree_file(worktree_path: String, path: String, content: String, expected_modified: Option<u64>) -> AppResult<u64> {
    git::files::write_file(Path::new(&worktree_path), &path, content, expected_modified).await
}

/// Starts the debounced watcher for a worktree and returns its workspace id.
#[tauri::command]
pub fn watch_workspace(runtime: Runtime<'_>, worktree_path: String) -> AppResult<String> {
    runtime
        .watchers
        .watch(runtime.events.clone(), PathBuf::from(worktree_path))
}

#[tauri::command]
pub fn unwatch_workspace(runtime: Runtime<'_>, worktree_path: String) {
    runtime.watchers.unwatch(Path::new(&worktree_path));
}

// ---------------------------------------------------------------- github

/// The `gh` binary. `CONDURENCE_GH_BIN` pins an explicit build, as it does for provider CLIs.
fn gh_binary() -> Option<PathBuf> {
    resolver::resolve_provider("gh")
}

/// Working directory for `gh` calls that are not tied to a repository.
fn home_or_root() -> PathBuf {
    crate::runtime::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

#[tauri::command]
pub async fn github_account_status() -> AppResult<GitHubAccount> {
    github::account_status(gh_binary().as_deref(), &home_or_root()).await
}

#[tauri::command]
pub async fn github_repo_connection(repo_path: String) -> AppResult<RepoConnection> {
    let root = git::repo_root(Path::new(&repo_path)).await?;
    github::repo_connection(gh_binary().as_deref(), &root).await
}

#[tauri::command]
pub async fn github_list_repositories() -> AppResult<Vec<RepoSummary>> {
    github::list_repositories(gh_binary().as_deref(), &home_or_root()).await
}

#[tauri::command]
pub async fn github_connect_repository(repo_path: String, name_with_owner: String) -> AppResult<RepoConnection> {
    let root = git::repo_root(Path::new(&repo_path)).await?;
    github::connect_repository(gh_binary().as_deref(), &root, &name_with_owner).await
}

/// Clones a repository from the signed-in account into `~/Condurence/repos` and returns its path.
/// A copy already cloned into the folder the app used before its rename is opened as it is.
#[tauri::command]
pub async fn github_clone_repository(name_with_owner: String) -> AppResult<String> {
    let home = crate::runtime::home_dir().ok_or_else(|| AppError::msg("cannot locate the home directory"))?;
    if let Some(existing) = github::existing_clone(&github::legacy_clone_root(&home), &name_with_owner).await {
        return Ok(existing.to_string_lossy().into_owned());
    }
    let root = github::default_clone_root(&home);
    let path = github::clone_repository(gh_binary().as_deref(), &root, &name_with_owner).await?;
    Ok(path.to_string_lossy().into_owned())
}

/// Runs `gh auth login` in a PTY. The frontend shows it in the normal terminal pane and
/// re-checks the account when the process exits.
#[tauri::command]
pub fn github_start_sign_in(runtime: Runtime<'_>, session_id: String) -> AppResult<()> {
    let gh = gh_binary().ok_or_else(|| AppError::msg(github::GH_MISSING))?;
    let cwd = home_or_root();
    runtime.db.record_pty_session(&session_id, None, None, &cwd, "gh auth login", now_ms())?;
    runtime.pty.spawn(SpawnSpec {
        session_id,
        cwd,
        program: gh.to_string_lossy().into_owned(),
        args: github::sign_in_args(),
        env: vec![],
        cols: DEFAULT_COLS,
        rows: DEFAULT_ROWS,
    })?;
    Ok(())
}

// ---------------------------------------------------------------- pull requests

#[tauri::command]
pub async fn pull_request_status(
    worktree_path: String,
    branch: String,
    remote: String,
) -> AppResult<Option<pulls::PullRequestStatus>> {
    pulls::status(gh_binary().as_deref(), Path::new(&worktree_path), &branch, &remote).await
}

/// Every PR in the repository with the branch it came from. The sidebar reads this once per repository
/// to show each workspace's merge state.
#[tauri::command]
pub async fn list_pull_requests(runtime: Runtime<'_>, repo_path: String) -> AppResult<Vec<pulls::BranchPull>> {
    let remote = repo_settings(&runtime.db, &repo_path)?.remote;
    pulls::list(gh_binary().as_deref(), Path::new(&repo_path), &remote).await
}

#[tauri::command]
pub async fn create_pull_request(
    worktree_path: String,
    branch: String,
    base: String,
    remote: String,
    title: Option<String>,
    body: Option<String>,
) -> AppResult<pulls::PullRequestStatus> {
    pulls::create(
        gh_binary().as_deref(),
        Path::new(&worktree_path),
        &branch,
        &base,
        &remote,
        title.as_deref(),
        body.as_deref(),
    )
    .await
}

/// The title and description a new PR of this branch starts from.
#[tauri::command]
pub async fn get_pull_request_draft(
    worktree_path: String,
    branch: String,
    base: String,
    remote: String,
) -> AppResult<pulls::PullRequestDraft> {
    pulls::draft(Path::new(&worktree_path), &branch, &base, &remote).await
}

#[tauri::command]
pub async fn merge_pull_request(worktree_path: String, branch: String, remote: String) -> AppResult<pulls::PullRequestStatus> {
    pulls::merge(gh_binary().as_deref(), Path::new(&worktree_path), &branch, &remote).await
}

#[tauri::command]
pub async fn sync_with_base(
    worktree_path: String,
    branch: String,
    base: String,
    remote: String,
) -> AppResult<pulls::SyncOutcome> {
    pulls::sync_with_base(Path::new(&worktree_path), &branch, &base, &remote).await
}

/// Opens the action's agent in the workspace on a `review`, `resolve` or `create-pr` prompt. The
/// agent, model and reasoning effort are the global choice from Settings → Actions (an absent agent
/// is Claude, and an empty model or effort leaves it to the CLI). The prompt is built in the backend
/// from a fixed template, so the frontend never supplies agent instructions.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn start_agent_task(
    runtime: Runtime<'_>,
    session_id: String,
    worktree_path: String,
    task: String,
    base: String,
    preferences: Option<String>,
    remote: Option<String>,
    agent: Option<String>,
    model: Option<String>,
    effort: Option<String>,
) -> AppResult<()> {
    let provider = parse_provider(agent.as_deref().unwrap_or("claude"))?;
    let prompt = pulls::task_prompt(&task, &base, preferences.as_deref(), remote.as_deref())?;
    spawn_action(runtime, session_id, &worktree_path, provider, model.as_deref(), effort.as_deref(), prompt)
}

/// Starts a review in a worktree with the context the user chose, run by the reviewer set in
/// Settings → Actions. The agent runs in a terminal that stays open, so the reviewer's findings are
/// read where they appear.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn start_review(
    runtime: Runtime<'_>,
    session_id: String,
    worktree_path: String,
    base: String,
    agent: String,
    context: pulls::ReviewContext,
    model: Option<String>,
    effort: Option<String>,
) -> AppResult<()> {
    let provider = parse_provider(&agent)?;
    let prompt = pulls::review_prompt(&base, &context)?;
    spawn_action(runtime, session_id, &worktree_path, provider, model.as_deref(), effort.as_deref(), prompt)
}

/// Opens `provider` interactively in the worktree on `prompt`, with the action's model and effort.
fn spawn_action(
    runtime: Runtime<'_>,
    session_id: String,
    worktree_path: &str,
    provider: AgentProvider,
    model: Option<&str>,
    effort: Option<&str>,
    prompt: String,
) -> AppResult<()> {
    let program = resolver::resolve_provider(provider.binary())
        .ok_or_else(|| AppError::msg(format!("'{}' was not found on your PATH", provider.binary())))?;
    let cwd = PathBuf::from(worktree_path);
    if !cwd.is_dir() {
        crate::error::bail!("'{worktree_path}' is not a directory");
    }
    let (args, env) = pulls::action_invocation(provider, model, effort, prompt)?;
    runtime.db.record_pty_session(&session_id, None, None, &cwd, provider.binary(), now_ms())?;
    runtime.pty.spawn(SpawnSpec {
        session_id,
        cwd,
        program: program.to_string_lossy().into_owned(),
        args,
        env,
        cols: DEFAULT_COLS,
        rows: DEFAULT_ROWS,
    })?;
    Ok(())
}

// ---------------------------------------------------------------- provider sign-in

/// Sign-in state for the Claude, Codex, Gemini (`agy`) and OpenCode CLIs.
#[tauri::command]
pub async fn provider_auth_status() -> AppResult<Vec<ProviderAuth>> {
    let binaries = auth::SIGN_IN_PROVIDERS.map(|provider| resolver::resolve_provider(provider.binary()));
    // The first status read may wait on the credential store, so it runs off the async workers.
    tokio::task::spawn_blocking(auth::gemini_key::is_saved).await.ok();
    Ok(auth::all_statuses(binaries).await)
}

/// Saves a Gemini API key to the OS credential store. From then on every `agy` run, terminal and
/// model list uses the Gemini API with it, instead of the Google account sign-in.
#[tauri::command]
pub async fn gemini_save_api_key(key: String) -> AppResult<()> {
    tokio::task::spawn_blocking(move || auth::gemini_key::set(&key))
        .await
        .map_err(|error| AppError::msg(format!("saving the key failed: {error}")))?
}

/// Removes the saved Gemini API key, so `agy` goes back to the Google account sign-in.
#[tauri::command]
pub async fn gemini_remove_api_key() -> AppResult<()> {
    tokio::task::spawn_blocking(auth::gemini_key::clear)
        .await
        .map_err(|error| AppError::msg(format!("removing the key failed: {error}")))?
}

/// Runs the provider CLI's own login flow in a PTY, shown in the normal terminal pane.
#[tauri::command]
pub fn provider_start_sign_in(runtime: Runtime<'_>, session_id: String, provider: String) -> AppResult<()> {
    let parsed = parse_provider(&provider)?;
    let args = auth::sign_in_args(parsed)
        .ok_or_else(|| AppError::msg(format!("signing in to '{provider}' is not supported here")))?;
    let binary = resolver::resolve_provider(parsed.binary())
        .ok_or_else(|| AppError::msg(format!("'{}' was not found on your PATH", parsed.binary())))?;
    let cwd = home_or_root();
    let command = format!("{} {}", parsed.binary(), args.join(" ")).trim_end().to_string();
    runtime.db.record_pty_session(&session_id, None, None, &cwd, &command, now_ms())?;
    runtime.pty.spawn(SpawnSpec {
        session_id,
        cwd,
        program: binary.to_string_lossy().into_owned(),
        args,
        env: vec![],
        cols: DEFAULT_COLS,
        rows: DEFAULT_ROWS,
    })?;
    Ok(())
}

/// Models to offer in the topology inspector for a provider.
#[tauri::command]
pub async fn list_provider_models(provider: String) -> AppResult<Vec<ModelOption>> {
    let parsed = parse_provider(&provider)?;
    let binary = resolver::resolve_provider(parsed.binary());
    Ok(models::list_models(parsed, binary.as_deref(), &home_or_root()).await)
}

// ---------------------------------------------------------------- terminals

/// Spawns an interactive terminal. `provider` is `"shell"` for the user's login shell or
/// an agent provider name (`claude`, `codex`, `opencode`, `gemini`) for its TUI.
#[tauri::command]
pub fn spawn_agent_pty(
    runtime: Runtime<'_>,
    session_id: String,
    cwd: String,
    provider: String,
    cols: Option<u16>,
    rows: Option<u16>,
) -> AppResult<()> {
    let cwd_path = PathBuf::from(&cwd);
    if !cwd_path.is_dir() {
        crate::error::bail!("'{cwd}' is not a directory");
    }
    let (program, args) = if provider == "shell" {
        resolver::interactive_shell()
    } else {
        let parsed = parse_provider(&provider)?;
        let binary = resolver::resolve_provider(parsed.binary()).ok_or_else(|| {
            AppError::msg(format!("'{}' was not found on your PATH", parsed.binary()))
        })?;
        let args = if parsed == AgentProvider::Gemini { auth::gemini_key::agy_args() } else { vec![] };
        (binary.to_string_lossy().into_owned(), args)
    };
    let env = if provider == "gemini" { auth::gemini_key::agy_env() } else { vec![] };

    runtime.db.record_pty_session(&session_id, None, None, &cwd_path, &program, now_ms())?;
    runtime.pty.spawn(SpawnSpec {
        session_id,
        cwd: cwd_path,
        program,
        args,
        env,
        cols: cols.unwrap_or(DEFAULT_COLS),
        rows: rows.unwrap_or(DEFAULT_ROWS),
    })?;
    Ok(())
}

#[tauri::command]
pub fn write_agent_pty(runtime: Runtime<'_>, session_id: String, data: String) -> AppResult<()> {
    runtime.pty.get(&session_id)?.write(data.as_bytes())
}

#[tauri::command]
pub fn resize_agent_pty(runtime: Runtime<'_>, session_id: String, cols: u16, rows: u16) -> AppResult<()> {
    runtime.pty.get(&session_id)?.resize(cols, rows)
}

#[tauri::command]
pub async fn kill_agent_pty(runtime: Runtime<'_>, session_id: String) -> AppResult<()> {
    let pty = runtime.pty.clone();
    tokio::task::spawn_blocking(move || pty.terminate(&session_id))
        .await
        .map_err(|e| AppError::msg(e.to_string()))
}

#[tauri::command]
pub fn get_pty_history(runtime: Runtime<'_>, session_id: String) -> AppResult<String> {
    Ok(runtime.pty.get(&session_id)?.history())
}

// ---------------------------------------------------------------- orchestration

#[tauri::command]
pub async fn start_orchestration_run(
    runtime: Runtime<'_>,
    repo_path: String,
    root_node_id: String,
    user_goal: String,
    unattended: Option<bool>,
    plan_first: Option<bool>,
) -> AppResult<String> {
    // The run works in this workspace, not in the main checkout, so it never touches another workspace.
    let root = git::workspace_root(Path::new(&repo_path)).await?;
    let topology = graph::load(&root)?;
    runtime
        .router
        .start_run_planned(root, topology, root_node_id, user_goal, unattended.unwrap_or(false), plan_first.unwrap_or(false))
        .await
}

#[tauri::command]
pub async fn stop_orchestration_run(runtime: Runtime<'_>, run_id: String) -> AppResult<()> {
    runtime.router.stop_run(&run_id).await
}

/// Continues a run that was interrupted or stopped, as a new run with the earlier one's plan and task
/// budgets. Returns the new run's id.
#[tauri::command]
pub async fn resume_orchestration_run(runtime: Runtime<'_>, run_id: String, unattended: Option<bool>) -> AppResult<String> {
    let earlier = runtime
        .db
        .run(&run_id)?
        .ok_or_else(|| AppError::msg(format!("run '{run_id}' does not exist")))?;
    let root = git::workspace_root(Path::new(&earlier.repo_path)).await?;
    let topology = graph::load(&root)?;
    runtime.router.resume_run(&run_id, root, topology, unattended.unwrap_or(false)).await
}

#[tauri::command]
pub fn resolve_approval_gate(runtime: Runtime<'_>, run_id: String, edge_id: String, approved: bool) -> AppResult<()> {
    runtime.router.resolve_approval(&run_id, &edge_id, approved)
}

#[tauri::command]
pub fn list_run_events(runtime: Runtime<'_>, run_id: String, limit: Option<i64>) -> AppResult<Vec<RunEvent>> {
    runtime.db.list_events(&run_id, limit.unwrap_or(500))
}

/// The Git settings of a repository, or the defaults until they are first saved.
fn repo_settings(db: &StateDb, repo_path: &str) -> AppResult<RepoGitSettings> {
    Ok(settings::parse(db.repo_settings_json(repo_path)?.as_deref()))
}

/// Creates a workspace the Conductor way: a champion-named branch from the repository's base.
#[tauri::command]
pub async fn create_workspace(runtime: Runtime<'_>, repo_path: String) -> AppResult<WorktreeInfo> {
    let settings = repo_settings(&runtime.db, &repo_path)?;
    let seed = uuid::Uuid::new_v4().as_u128() as u64;
    workspaces::create_workspace(&runtime.locks, Path::new(&repo_path), &settings, seed).await
}

#[tauri::command]
pub async fn get_repo_git_settings(runtime: Runtime<'_>, repo_path: String) -> AppResult<RepoGitSettings> {
    // Settings belong to the repository. A workspace path reads its repository's settings.
    let key = match git::repo_root(Path::new(&repo_path)).await {
        Ok(root) if repo_settings_exist(&runtime.db, &root.to_string_lossy()) => root.to_string_lossy().into_owned(),
        _ => repo_path,
    };
    repo_settings(&runtime.db, &key)
}

fn repo_settings_exist(db: &StateDb, repo_path: &str) -> bool {
    db.repo_settings_json(repo_path).ok().flatten().is_some()
}

#[tauri::command]
pub fn save_repo_git_settings(runtime: Runtime<'_>, repo_path: String, settings: RepoGitSettings) -> AppResult<()> {
    settings.validate()?;
    let json = serde_json::to_string(&settings)?;
    runtime.db.put_repo_settings_json(&repo_path, &json)
}

#[tauri::command]
pub async fn list_remotes(repo_path: String) -> AppResult<Vec<String>> {
    git::remotes::list_remotes(Path::new(&repo_path)).await
}

#[tauri::command]
pub async fn list_remote_branches(repo_path: String, remote: String) -> AppResult<Vec<String>> {
    if !settings::valid_name(&remote) {
        crate::error::bail!("'{remote}' is not a valid remote name");
    }
    git::remotes::list_remote_branches(Path::new(&repo_path), &remote).await
}

/// Runs started from a repository, newest first. Backs the run history.
#[tauri::command]
pub fn list_runs(runtime: Runtime<'_>, repo_path: String, limit: Option<i64>) -> AppResult<Vec<RunRecord>> {
    runtime.db.list_runs(&repo_path, limit.unwrap_or(20))
}

/// The workspaces a run changed, with their branches. The helper workspaces its isolated agents
/// worked in are left out: their work lands in the workspace the run started from, which is the one
/// to review and open a PR from. The repository root is included and flagged `isMain`, so the caller
/// can leave it out of PR actions.
#[tauri::command]
pub async fn run_worktrees(runtime: Runtime<'_>, run_id: String) -> AppResult<Vec<WorktreeInfo>> {
    let Some(inputs) = runtime.db.run_usage_inputs(&run_id)? else {
        return Ok(Vec::new());
    };
    let root = crate::git::repo_root(Path::new(&inputs.repo_path)).await?;
    let all = worktree::list_worktrees(&root).await?;
    let all = all.into_iter().filter(|info| !workspaces::is_run_worktree(&root, Path::new(&info.path))).collect();
    Ok(select_run_worktrees(all, &inputs.cwds))
}

/// Keeps the worktrees whose path is one of the run's working directories, in git's order.
pub fn select_run_worktrees(all: Vec<WorktreeInfo>, cwds: &[String]) -> Vec<WorktreeInfo> {
    let wanted: std::collections::BTreeSet<PathBuf> = cwds.iter().map(|cwd| canonical_path(cwd)).collect();
    all.into_iter().filter(|info| wanted.contains(&canonical_path(&info.path))).collect()
}

fn canonical_path(path: &str) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path))
}

/// Moves a workspace that sits on the base branch onto a new branch, so its work can be a PR.
/// Its commits and uncommitted edits come along. On the user's explicit request only.
#[tauri::command]
pub async fn start_branch(worktree_path: String, branch: String) -> AppResult<()> {
    pulls::start_branch(Path::new(&worktree_path), &branch).await
}

/// Commits a worktree's changes with `message`, on the user's explicit request. Returns the new
/// commit, or `None` when there was nothing to commit.
#[tauri::command]
pub async fn commit_worktree_changes(worktree_path: String, message: String) -> AppResult<Option<String>> {
    pulls::commit_changes(Path::new(&worktree_path), &message).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn worktree(path: &str, branch: Option<&str>, is_main: bool) -> WorktreeInfo {
        WorktreeInfo {
            path: path.into(),
            branch: branch.map(str::to_string),
            head: "abc".into(),
            is_main,
            locked: false,
        }
    }

    #[test]
    fn a_run_sees_only_its_own_worktrees_including_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        let child = dir.path().join("repo/.worktrees/a-greeter-1");
        let other = dir.path().join("other");
        for path in [&root, &child, &other] {
            std::fs::create_dir_all(path).unwrap();
        }
        let all = vec![
            worktree(root.to_str().unwrap(), Some("main"), true),
            worktree(child.to_str().unwrap(), Some("oc/a/greeter-1"), false),
            worktree(other.to_str().unwrap(), Some("feature"), false),
        ];
        // The run recorded the root (as a session's cwd) and the child, but not the other worktree.
        let cwds = vec![root.to_string_lossy().into_owned(), child.to_string_lossy().into_owned()];
        let picked = select_run_worktrees(all, &cwds);
        assert_eq!(picked.iter().map(|w| w.branch.as_deref()).collect::<Vec<_>>(), [Some("main"), Some("oc/a/greeter-1")]);
        assert!(picked[0].is_main);
    }
}

/// Token usage each provider's CLI recorded for one run. Unknown runs report no rows.
#[tauri::command]
pub async fn run_usage(runtime: Runtime<'_>, run_id: String) -> AppResult<Vec<ProviderUsage>> {
    let Some(inputs) = runtime.db.run_usage_inputs(&run_id)? else {
        return Ok(Vec::new());
    };
    let home = crate::runtime::home_dir().ok_or_else(|| AppError::msg("cannot locate the home directory"))?;
    let reader = runtime.usage.clone();
    let now = now_ms();
    // Reading session logs touches many files, so keep it off the async runtime's threads.
    tokio::task::spawn_blocking(move || usage::measure_run(&reader, &home, &inputs, now))
        .await
        .map_err(|error| AppError::msg(format!("usage scan failed: {error}")))
}

/// Token usage per provider across every session on this Mac that started in the last
/// `usage::SUMMARY_DAYS` days. Backs the token usage section of the profile pane.
#[tauri::command]
pub async fn provider_usage_summary(runtime: Runtime<'_>) -> AppResult<Vec<ProviderUsage>> {
    let home = crate::runtime::home_dir().ok_or_else(|| AppError::msg("cannot locate the home directory"))?;
    let reader = runtime.usage.clone();
    let now = now_ms();
    tokio::task::spawn_blocking(move || usage::summarize(&reader, &home, usage::SUMMARY_DAYS, now))
        .await
        .map_err(|error| AppError::msg(format!("usage scan failed: {error}")))
}

fn parse_provider(name: &str) -> AppResult<AgentProvider> {
    match name {
        "claude" => Ok(AgentProvider::Claude),
        "codex" => Ok(AgentProvider::Codex),
        "opencode" => Ok(AgentProvider::Opencode),
        "gemini" => Ok(AgentProvider::Gemini),
        other => crate::error::bail!("unknown provider '{other}'"),
    }
}
