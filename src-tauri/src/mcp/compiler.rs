//! Graph-to-MCP compilation: turns a node's outgoing edges into MCP tools, writes the
//! ephemeral instruction file, and builds the per-provider launch command.
//!
//! Everything written here lives under the OS temp directory (never inside the tracked
//! repository) and is removed when the run stops.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::error::AppResult;
use crate::graph::{AccessLevel, AgentProvider, GraphNode, OrchestrationGraph, RelationType, WorktreeMode};
use super::permissions::Grants;

/// MCP server key registered with every provider CLI.
pub const SERVER_KEY: &str = "Condurence";
/// Injected into delegated (headless) agents so they can hand back a structured result.
pub const REPORT_TOOL: &str = "report_task_result";
/// Given to the root orchestrator only: it writes the plan the run follows.
pub const PLAN_TOOL: &str = "plan_tasks";
/// Shared by every tool that can continue a task, so the agents see one explanation of retries.
const TASK_ID_DESCRIPTION: &str = "Optional. Use the same id when you retry the same task, so its retries share one maxRetries budget and stall detection. Use a new id for new work. A task that already passed its gates cannot be retried under its id.";
/// How long a Codex agent waits on one orchestrator tool call. A delegation blocks until the child
/// finishes, which routinely takes longer than Codex's 5 minute default, and Codex then abandons the
/// call while the child keeps running. Stopping the run is the way to end a stuck one sooner.
const CODEX_TOOL_TIMEOUT_SECS: u64 = 4 * 60 * 60;

/// The directory that holds one subdirectory per run.
pub fn run_dirs_root() -> PathBuf {
    std::env::temp_dir().join("Condurence")
}

pub fn run_dir(run_id: &str) -> PathBuf {
    run_dirs_root().join(run_id)
}

pub fn edge_tool_name(relation: RelationType, target: &str) -> String {
    match relation {
        RelationType::DelegatesTo => format!("delegate_to_{target}"),
        RelationType::Verifies => format!("verify_with_{target}"),
        RelationType::EscalatesTo => format!("escalate_to_{target}"),
    }
}

/// MCP tool descriptors visible to one node: one per outgoing edge, plus the report tool
/// for delegated (non-root) instances.
pub fn tool_descriptors(graph: &OrchestrationGraph, node_id: &str, delegated: bool) -> Vec<Value> {
    let mut tools = Vec::new();
    for edge in graph.edges.iter().filter(|edge| edge.source == node_id) {
        let target = graph.nodes.iter().find(|node| node.id == edge.target);
        let target_name = target.map(|node| node.data.name.as_str()).unwrap_or(&edge.target);
        let isolation = match target.map(|node| node.data.worktree_mode) {
            Some(WorktreeMode::Isolated) => {
                " Runs in an isolated worktree branched from your last commit, so commit before delegating."
            }
            _ => " Runs in your shared worktree, so edits are visible live.",
        };
        let relation = edge.data.relation_type;
        let (description, schema) = match relation {
            RelationType::DelegatesTo => (
                format!(
                    "Delegate a scoped task to {target_name} ({}). Blocks until that agent finishes and returns its summary, exit code and diff stat.{isolation}",
                    edge.target
                ),
                json!({
                    "type": "object",
                    "properties": {
                        "task": { "type": "string", "description": "Precise, self-contained task." },
                        "acceptance_criteria": { "type": "string", "description": "How the result will be judged." },
                        "target_files": { "type": "array", "items": { "type": "string" } },
                        "task_id": { "type": "string", "description": TASK_ID_DESCRIPTION }
                    },
                    "required": ["task"]
                }),
            ),
            RelationType::Verifies => (
                format!(
                    "Hand your current changes to {target_name} ({}) for verification. Blocks until the verifier reports pass/fail with evidence.{isolation}",
                    edge.target
                ),
                json!({
                    "type": "object",
                    "properties": {
                        "changes_summary": { "type": "string" },
                        "test_command": { "type": "string" },
                        "task_id": { "type": "string", "description": TASK_ID_DESCRIPTION }
                    },
                    "required": ["changes_summary"]
                }),
            ),
            RelationType::EscalatesTo => (
                format!(
                    "Escalate a blocker or a completed diff to {target_name} ({}). Blocks until a decision is returned.{isolation}",
                    edge.target
                ),
                json!({
                    "type": "object",
                    "properties": {
                        "blocker_description": { "type": "string" },
                        "context": { "type": "string" },
                        "task_id": { "type": "string", "description": TASK_ID_DESCRIPTION }
                    },
                    "required": ["blocker_description"]
                }),
            ),
        };
        tools.push(json!({
            "name": edge_tool_name(relation, &edge.target),
            "description": description,
            "inputSchema": schema,
        }));
    }

    if !delegated {
        tools.push(json!({
            "name": PLAN_TOOL,
            "description": "Set the plan the run follows: the tasks in order, and what each one depends on. Delegate each task by its id once the tasks it depends on are accepted. To add a task mid-run, send only the new task and what it depends on: tasks that have started are kept as they are, even when left out. Tasks that have not started and are left out of the new plan are dropped.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tasks": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string", "description": TASK_ID_DESCRIPTION },
                                "title": { "type": "string" },
                                "depends_on": { "type": "array", "items": { "type": "string" } }
                            },
                            "required": ["id", "title"]
                        }
                    }
                },
                "required": ["tasks"]
            }
        }));
    }

    if delegated {
        tools.push(json!({
            "name": REPORT_TOOL,
            "description": "Call exactly once when your assigned work is finished or blocked. This ends your session. The repository's gates then check your work, and a 'completed' report only stands if they pass.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "status": { "type": "string", "enum": ["completed", "blocked", "failed"] },
                    "summary": { "type": "string", "description": "What changed, and the evidence it works." },
                    "changed_files": { "type": "array", "items": { "type": "string" }, "description": "Files you changed, relative to the repository root." },
                    "commands_run": {
                        "type": "array",
                        "description": "The checks you ran, with their exit codes.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "command": { "type": "string" },
                                "exit_code": { "type": "integer" },
                                "excerpt": { "type": "string", "description": "The last relevant lines of output." }
                            },
                            "required": ["command"]
                        }
                    },
                    "open_questions": { "type": "array", "items": { "type": "string" } },
                    "failure_signature": { "type": "string", "description": "For a blocked or failed report: a short, stable description of the failure, such as the failing test name." }
                },
                "required": ["status", "summary"]
            }
        }));
    }
    tools
}

/// Builds the ephemeral system instructions: role, mandate, skills, scope and tools.
pub fn instructions(graph: &OrchestrationGraph, node: &GraphNode, repo_root: &Path, delegated: bool) -> String {
    let mut out = String::new();
    out.push_str(&format!("# Role: {}\n", node.data.name));
    if !node.data.role.trim().is_empty() {
        out.push_str(&format!("{}\n", node.data.role.trim()));
    }
    out.push('\n');

    if !node.data.system_prompt.trim().is_empty() {
        out.push_str("## Mandate\n");
        out.push_str(node.data.system_prompt.trim());
        out.push_str("\n\n");
    }

    out.push_str("## Scope\n");
    out.push_str("- Your working directory is your assigned git worktree. Stay inside it.\n");
    if node.data.access == AccessLevel::Verify {
        out.push_str(VERIFY_ACCESS_RULE);
    }
    if node.data.context_paths.is_empty() {
        out.push_str("- No restricted context paths: use judgement within the worktree.\n");
    } else {
        out.push_str(&format!(
            "- Focus on these context paths: {}\n",
            node.data.context_paths.join(", ")
        ));
        out.push_str("- Read the rule files among them (AGENTS.md, CLAUDE.md, GEMINI.md) before editing.\n");
    }
    out.push('\n');

    out.push_str(&topology_section(graph, node));

    for skill in &node.data.skills {
        out.push_str(&format!("## Skill: {skill}\n"));
        match resolve_skill(repo_root, skill).or_else(|| builtin_skill(skill).map(str::to_string)) {
            Some(text) => out.push_str(text.trim()),
            None => out.push_str(&format!(
                "(No skill file found at .orchestrator/skills/{skill}.md; apply the name as guidance.)"
            )),
        }
        out.push_str("\n\n");
    }

    let tools = tool_descriptors(graph, &node.id, delegated);
    if !tools.is_empty() {
        out.push_str("## Delegation tools\n");
        for tool in &tools {
            let name = tool["name"].as_str().unwrap_or_default();
            let description = tool["description"].as_str().unwrap_or_default();
            out.push_str(&format!("- `{name}`: {description}\n"));
        }
        out.push('\n');
    }

    if delegated {
        out.push_str("## Completion\n");
        out.push_str("When your task is finished or blocked, call `report_task_result` exactly once with a status and a concise summary. Also list the files you changed and the checks you ran with their exit codes. The repository's gates check your work after you report, and a 'completed' report only stands if they pass. Do not end without calling it.\n");
    } else {
        out.push_str("## Orchestration\n");
        if has_delegate_routes(graph, &node.id) {
            out.push_str(ROOT_DELEGATION_RULES);
            out.push_str(ROOT_DELEGATION_TAIL);
        } else {
            out.push_str("You are the root orchestrator. Decompose the user's goal into scoped tasks and summarize results for the user.\n");
        }
    }
    out
}

/// Told to a verifying agent whatever its provider is: only some CLIs can deny the edit tools, so this is
/// the rule for the others, and the runtime checks the tracked files afterwards for all of them.
const VERIFY_ACCESS_RULE: &str = "- You may run commands freely: install dependencies, typecheck, run unit and end-to-end tests, start a dev server. Do not ask for approval to run them.\n\
- Do not edit, create, move or delete tracked files, and do not run formatters, code generators or `git` commands that change files. Output that is ignored or untracked, such as `node_modules`, build output and test reports, is fine. If a check fails, report it with the command and its output so the developer can fix it. The runtime fails your attempt if a tracked file changed.\n";

/// Added to a delegated agent's instructions when the run is unattended. Whatever it needs from the user goes
/// through the orchestrator, which asked for everything it could before it delegated.
pub const CHILD_UNATTENDED_RULE: &str = "\n## Working unattended\nNo one is watching this session, so a question would never be answered and a permission prompt would stall you. Run what your task needs. If you are missing information you cannot find in the repository, do not wait and do not guess: report status `blocked` with the question in `open_questions`, and the orchestrator will ask the user.\n";

/// Adds the unattended rule to a root's instructions. A root with no team has nobody to hand work to,
/// so it is left alone.
pub fn add_unattended_rule(system: &mut String, graph: &OrchestrationGraph, root: &GraphNode) {
    if has_delegate_routes(graph, &root.id) {
        system.push_str(ROOT_UNATTENDED_RULE);
    }
}

/// The root's mandate when it has a team to delegate to. The goal is sized first, so a one-line job is
/// not wrapped in a plan, an approval and a child agent. Work that needs the team still goes to the team,
/// because a root that does large jobs itself skips their verification.
const ROOT_DELEGATION_RULES: &str = "You are the root orchestrator. Your team is the agents in the Topology above. Size the goal first, and spend no more steps than it needs:\n\
- Trivial: one command, a read, a lookup, an answer, or a small reversible edit inside this repository. Do it yourself now, with no plan, no plan_tasks and no delegation. Ask once, and only if it is destructive or cannot be undone.\n\
- One task of real work: a feature, a fix, tests, an investigation that needs commands. Delegate it once with a delegate_to_* tool. Do not call plan_tasks for it and do not add a separate verify task.\n\
- Several tasks, an ambiguous goal, or large destructive work: first propose a short plan in words, which team member takes each task and in what order, and ask what you need to. Once the user agrees, record it with plan_tasks and delegate each task by its id.\n\
- Installs, global tools, dependencies and anything outside this repository are always delegated: do not run those commands yourself. Never create a task whose only purpose is to change permissions or settings files such as .claude/settings.json, because those are protected. Tell the user what to change instead.\n\
";

/// Added when the run was started with "Plan first": the root starts in its provider's plan mode and
/// waits for approval before it acts, whatever the size of the goal.
pub const ROOT_PLAN_MODE_RULE: &str = "- This run was started with Plan first. You start in plan mode: read what you need, then propose a plan of which team member takes each task and in what order, even for a small goal. Once the user approves it, record it with plan_tasks when it has two or more tasks, then delegate each task by its id.\n";

/// For a provider with no plan mode: the same Plan first flow, asked for in words.
pub const ROOT_PLAN_FIRST_WORDS_RULE: &str = "- This run was started with Plan first. Before you act, even on a small goal, read what you need and propose a plan of which team member takes each task and in what order. Wait for the user to approve it, then record it with plan_tasks when it has two or more tasks and delegate each task by its id.\n";

/// Adds the Plan first rule to a root that has a team: provider plan mode where there is one, words otherwise.
pub fn add_plan_first_rule(system: &mut String, graph: &OrchestrationGraph, root: &GraphNode) {
    if !has_delegate_routes(graph, &root.id) {
        return;
    }
    system.push_str(if starts_in_plan_mode(graph, root) { ROOT_PLAN_MODE_RULE } else { ROOT_PLAN_FIRST_WORDS_RULE });
}

/// Added to the root's instructions when the run is unattended. Delegated agents then run commands
/// without asking, and nobody is there to answer a question once they start, so the root asks first.
pub const ROOT_UNATTENDED_RULE: &str = "- This run is unattended. Once the user approves your plan, your team runs commands (installs, tests, a dev server) with no one to answer a prompt, so settle everything first. Before you delegate, ask the user every question the work needs: credentials, ports, test data, which commands may run, and any choice you would otherwise stop for. After that, delegate the whole plan without asking again. Stop and ask only for a critical flaw: something destructive, irreversible or outside this repository.\n";

const ROOT_DELEGATION_TAIL: &str = "- Plan only what the user asked for. Do not add exports, documentation, previews or other extras they did not request. When the first deliverable is done, summarize it and stop.\n\
- A task that comes back blocked or failed because of the environment (a missing tool, a permission, a missing credential) will not succeed on retry. Do not retry it, rename it, or re-plan it under a new task id. Report what blocked it, say what is already delivered, and ask the user how to proceed.\n\
- If the delegated work is already delivered, finish with your summary instead of starting more tasks.\n\
- If no team member fits a task, tell the user what is missing and ask how to proceed. Do not do the work yourself.\n\
- Summarize each delegated result for the user: what changed, and whether its checks passed.\n";

/// Whether this node has a `delegates_to` route, so there is a team to hand work to.
fn has_delegate_routes(graph: &OrchestrationGraph, node_id: &str) -> bool {
    graph
        .edges
        .iter()
        .any(|edge| edge.source == node_id && edge.data.relation_type == RelationType::DelegatesTo)
}

/// Whether this root can start in plan mode, used when the run is started with Plan first: a root with a team to delegate to, on a provider with a plan mode. It
/// proposes its plan and waits for the user's approval before it acts, so delegation waits on that
/// approval too. A root with no team is a single agent and starts as it always did. Claude uses its
/// `--permission-mode plan`, and Antigravity (`agy`) its `--mode plan`, as its own help lists. Codex
/// and OpenCode have no plan mode, so they are asked for the same flow in their instructions instead.
pub fn starts_in_plan_mode(graph: &OrchestrationGraph, node: &GraphNode) -> bool {
    matches!(node.data.provider, AgentProvider::Claude | AgentProvider::Gemini) && has_delegate_routes(graph, &node.id)
}

/// Every agent in the run and every route between them, so each agent knows the whole team it
/// belongs to. Routes leaving this agent are its callable tools. The rest are context only.
fn topology_section(graph: &OrchestrationGraph, node: &GraphNode) -> String {
    let name_of = |id: &str| {
        graph
            .nodes
            .iter()
            .find(|member| member.id == id)
            .map(|member| member.data.name.clone())
            .unwrap_or_else(|| id.to_string())
    };
    let mut out = String::from("## Topology\nThis run's team. You are marked (you).\n");
    for member in &graph.nodes {
        let model = member.data.model.trim();
        let model = if model.is_empty() { String::new() } else { format!(" {model}") };
        let role = member.data.role.trim();
        let role = if role.is_empty() { "no role mandate" } else { role };
        let you = if member.id == node.id { " (you)" } else { "" };
        out.push_str(&format!(
            "- {} (`{}`, {}{}): {}{}\n",
            member.data.name,
            member.id,
            member.data.provider.binary(),
            model,
            role,
            you
        ));
    }
    if graph.edges.is_empty() {
        out.push_str("Routes: none.\n");
    } else {
        out.push_str("Routes. Routes from you are the tools above. The others are context only.\n");
        for edge in &graph.edges {
            let from_you = if edge.source == node.id { " (your tool)" } else { "" };
            out.push_str(&format!(
                "- {} {} {}{}\n",
                name_of(&edge.source),
                relation_phrase(edge.data.relation_type),
                name_of(&edge.target),
                from_you
            ));
        }
    }
    out.push('\n');
    out
}

fn relation_phrase(relation: RelationType) -> &'static str {
    match relation {
        RelationType::DelegatesTo => "delegates to",
        RelationType::Verifies => "verifies with",
        RelationType::EscalatesTo => "escalates to",
    }
}

/// `<repo>/.orchestrator/skills/<name>.md`, falling back to `~/.condurence/skills/<name>.md`.
pub fn resolve_skill(repo_root: &Path, name: &str) -> Option<String> {
    let safe = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !safe {
        return None;
    }
    let mut candidates = vec![repo_root.join(".orchestrator").join("skills").join(format!("{name}.md"))];
    if let Some(data) = crate::runtime::data_dir() {
        candidates.push(data.join("skills").join(format!("{name}.md")));
    }
    candidates.iter().find_map(|path| std::fs::read_to_string(path).ok())
}

/// Built-in guidance for the starter topology's skills, used when no skill file exists on
/// disk. The files remain the override: anything in `.orchestrator/skills/<name>.md` (or the
/// global fallback) wins over these defaults.
pub fn builtin_skill(name: &str) -> Option<&'static str> {
    match name {
        "spec-planner" => Some(
            "Break the user's goal into small, verifiable tasks before delegating. \
             Each task states what to do, its acceptance criteria, and the files it may touch. \
             Order tasks so dependencies come first, keep each one scoped to a single agent, \
             and record the ordered plan with `plan_tasks` once the user approves it.",
        ),
        "task-router" => Some(
            "Route every piece of work to the team member whose Topology role fits it, using the \
             `delegate_to_*` / `verify_with_*` / `escalate_to_*` tools. Delegate by planned task id \
             once a plan exists, wait for dependencies to be accepted, and summarize each result \
             for the user instead of redoing the work yourself.",
        ),
        "implementer" => Some(
            "Read the task, the context paths and the repository's rule files (AGENTS.md, CLAUDE.md) before editing. \
             Make the smallest change that meets the acceptance criteria, and add or adjust tests for it. \
             Run the relevant checks, commit when they pass, and report the files you changed and the checks you ran with their results.",
        ),
        "frontend-craft" => Some(
            "Build the interface from the project's existing components and design tokens before writing new ones. \
             Keep it accessible (labels, roles, keyboard use, contrast), make the layout work at narrow and wide sizes, \
             and add component tests for the states you touch. Run the typecheck and tests, then commit.",
        ),
        "ui-design" => Some(
            "Design each screen with its empty, loading and error states, not only the filled one. \
             Keep it consistent with the existing look, keep it accessible, and implement it in the project's own components \
             instead of mock-ups. Note any new pattern you introduce so it can be reused.",
        ),
        "qa-verifier" => Some(
            "Check each acceptance criterion one by one and say whether it holds. Run the typecheck, the unit tests and the end-to-end tests. \
             For every failure write a minimal reproduction with the exact command and its output. \
             Never edit tracked files: send each fix back to the developer, then re-check once it is made.",
        ),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Full TUI the user can converse with (the root orchestrator).
    Interactive,
    /// Non-interactive, machine-readable execution for delegated children.
    Headless,
}

pub struct BridgeAddress<'a> {
    pub exe: &'a Path,
    pub port: u16,
    pub run_id: &'a str,
    pub instance_id: &'a str,
    pub token: &'a str,
}

/// Everything needed to launch a provider CLI in a PTY.
#[derive(Clone, Debug, PartialEq)]
pub struct Invocation {
    /// Provider binary name, resolved against the hydrated PATH by the caller.
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// A file the CLI writes its final reply to, when it can. Reading it is more reliable than
    /// scraping the tail of a terminal log.
    pub result_file: Option<PathBuf>,
    /// Files and directories made for this one session. They hold the run's bearer token, so the
    /// router deletes them as soon as the session ends instead of leaving them until the run stops.
    pub cleanup: Vec<PathBuf>,
}

fn bridge_args(bridge: &BridgeAddress) -> Vec<String> {
    vec![
        "--mcp-bridge".into(),
        "--port".into(),
        bridge.port.to_string(),
        "--run-id".into(),
        bridge.run_id.into(),
        "--instance-id".into(),
        bridge.instance_id.into(),
        "--token".into(),
        bridge.token.into(),
    ]
}

/// Compiles the launch command for one provider. Adapters are kept in one place so that
/// flag differences between CLIs stay contained here.
pub fn invocation(
    provider: AgentProvider,
    mode: Mode,
    model: &str,
    effort: &str,
    system: &str,
    prompt: &str,
    bridge: &BridgeAddress,
    run_dir: &Path,
) -> AppResult<Invocation> {
    invocation_with_access(provider, mode, model, effort, system, prompt, bridge, run_dir, AccessLevel::ReadWrite, false, false)
}

/// Edit and shell tools a read-only Claude session is not allowed to use. Shell is included,
/// because a shell command can write as easily as an edit. The gates run the checks instead.
const CLAUDE_READ_ONLY_DENIED: &str = "--disallowedTools=Bash,Edit,Write,NotebookEdit";

/// What a verifying Claude session may not use: the edit tools. Shell stays, so it can install and test.
const CLAUDE_VERIFY_DENIED: &str = "--disallowedTools=Edit,Write,NotebookEdit";

/// [`invocation`] for a node with the given access. A read-only node gets the provider's read-only
/// mode where the CLI has one. Gemini and OpenCode have none that is verified here, so for them
/// the runtime's worktree check is the only enforcement. `plan` starts an interactive Claude session
/// in its plan mode; the other providers have no verified equivalent and ignore it.
#[allow(clippy::too_many_arguments)]
pub fn invocation_with_access(
    provider: AgentProvider,
    mode: Mode,
    model: &str,
    effort: &str,
    system: &str,
    prompt: &str,
    bridge: &BridgeAddress,
    run_dir: &Path,
    access: AccessLevel,
    plan: bool,
    unattended: bool,
) -> AppResult<Invocation> {
    invocation_full(provider, mode, model, effort, system, prompt, bridge, run_dir, access, plan, unattended, &Grants::default())
}

/// [`invocation_with_access`] with what the app pre-approves for the agent (see `permissions::Grants`):
/// the commands a delegated Claude agent may run without asking, and the orchestrator's own tools, which
/// every provider's CLI would otherwise stop to ask about. They are handed over with `--settings`, from a file in the run's own folder, so the
/// repository and its worktrees are never written to. Only a writing agent gets them: a verifying agent
/// already has the shell, and a read-only agent must not.
#[allow(clippy::too_many_arguments)]
pub fn invocation_full(
    provider: AgentProvider,
    mode: Mode,
    model: &str,
    effort: &str,
    system: &str,
    prompt: &str,
    bridge: &BridgeAddress,
    run_dir: &Path,
    access: AccessLevel,
    plan: bool,
    unattended: bool,
    grants: &Grants,
) -> AppResult<Invocation> {
    let allow_rules = grants.commands.as_slice();
    let read_only = access == AccessLevel::ReadOnly;
    // A verifying agent (debugger, QA) runs commands: installs, checks, end-to-end tests. It never waits
    // on a prompt, whatever the run's setting, and it cannot edit files where the CLI lets us deny that.
    let verify = access == AccessLevel::Verify;
    // Unattended runs are for development: a delegated agent that can write may run its own checks
    // (installs, tests, a dev server) without a prompt nobody is there to answer. A read-only agent
    // never gets this, so its shell stays denied, and a verifying one has its own rules above.
    let unattended_writer = unattended && access == AccessLevel::ReadWrite && mode == Mode::Headless;
    std::fs::create_dir_all(run_dir)?;
    // Ephemeral, auditable copy of exactly what the agent was told (HANDOFF §6.3).
    std::fs::write(run_dir.join(format!("{}-instructions.md", bridge.instance_id)), system)?;
    let exe = bridge.exe.to_string_lossy().into_owned();
    let stem = format!("{}.{}", bridge.instance_id, provider.binary());
    let server = json!({ "command": exe, "args": bridge_args(bridge) });

    match provider {
        AgentProvider::Claude => {
            let config = run_dir.join(format!("{stem}-mcp.json"));
            std::fs::write(&config, serde_json::to_string_pretty(&json!({ "mcpServers": { SERVER_KEY: server } }))?)?;
            let mut cleanup = vec![config.clone()];
            let mut args = Vec::new();
            match mode {
                Mode::Interactive => {
                    if !prompt.is_empty() {
                        args.push(prompt.to_string());
                    }
                    // Plan mode: the session reads and proposes, and asks before it edits or runs anything.
                    if plan {
                        args.extend(["--permission-mode".into(), "plan".into()]);
                    }
                }
                Mode::Headless => {
                    args.extend(["-p".into(), prompt.to_string()]);
                    let permission_mode = if unattended_writer { "bypassPermissions" } else { "acceptEdits" };
                    args.extend(
                        ["--output-format", "stream-json", "--verbose", "--permission-mode", permission_mode]
                            .map(String::from),
                    );
                }
            }
            push_model(&mut args, model, "--model");
            if !effort.is_empty() {
                args.extend(["--effort".into(), effort.to_string()]);
            }
            // Headless runs cannot answer permission prompts, and `acceptEdits` does not cover MCP
            // tools, so without this the child's `report_task_result` is silently refused. The
            // user wired these edges themselves, and approval gates are enforced by the router.
            // The `=` form keeps the variadic flag from swallowing the arguments after it.
            if read_only {
                args.push(CLAUDE_READ_ONLY_DENIED.into());
            } else if verify {
                args.push(CLAUDE_VERIFY_DENIED.into());
            }
            // A verifying agent also gets the shell, which is what lets it run its checks unprompted.
            let allowed = if verify { format!("--allowedTools=mcp__{SERVER_KEY},Bash") } else { format!("--allowedTools=mcp__{SERVER_KEY}") };
            args.push(allowed);
            if mode == Mode::Headless && access == AccessLevel::ReadWrite && !allow_rules.is_empty() {
                let settings = run_dir.join(format!("{stem}-settings.json"));
                std::fs::write(&settings, serde_json::to_string_pretty(&super::permissions::claude_settings(allow_rules))?)?;
                args.extend(["--settings".into(), settings.to_string_lossy().into_owned()]);
                cleanup.push(settings);
            }
            args.extend(["--mcp-config".into(), config.to_string_lossy().into_owned()]);
            if !system.is_empty() {
                args.extend(["--append-system-prompt".into(), system.to_string()]);
            }
            Ok(Invocation {
                program: provider.binary().into(),
                args,
                env: vec![],
                result_file: None,
                cleanup,
            })
        }
        AgentProvider::Codex => {
            // Codex takes MCP servers as `-c key=value` overrides, each value parsed as TOML.
            let full = join_prompt(system, prompt);
            let mut args = Vec::new();
            match mode {
                Mode::Interactive => {
                    if !full.is_empty() {
                        args.push(full);
                    }
                }
                Mode::Headless => {
                    let sandbox = if read_only { "read-only" } else { "workspace-write" };
                    args.extend(["exec".into(), full, "-s".into(), sandbox.into()]);
                }
            }
            if read_only && mode == Mode::Interactive {
                args.extend(["-s".into(), "read-only".into()]);
            }
            // The workspace-write sandbox has no network, so an install or a package fetch fails there.
            if (unattended_writer || verify) && mode == Mode::Headless {
                args.extend(["-c".into(), "sandbox_workspace_write.network_access=true".into()]);
            }
            // Codex prints a token counter after its reply, so the end of its terminal log is not
            // the answer. `-o` writes the final message alone to a file the router reads instead.
            let result_file = (mode == Mode::Headless).then(|| run_dir.join(format!("{}-last-message.txt", bridge.instance_id)));
            if let Some(file) = &result_file {
                args.extend(["-o".into(), file.to_string_lossy().into_owned()]);
            }
            push_model(&mut args, model, "-m");
            if !effort.is_empty() {
                args.extend(["-c".into(), format!("model_reasoning_effort={}", toml_string(effort))]);
            }
            let arg_list: Vec<String> = bridge_args(bridge).iter().map(|a| toml_string(a)).collect();
            // Codex asks before every MCP tool call, and headless children run with approval policy
            // `never`, so an unapproved call is refused. Without this, `report_task_result` never
            // lands and the child cannot report back. The user wired these edges, so the
            // orchestrator's tools are pre-approved, as they are for Claude.
            args.extend([
                "-c".into(),
                format!("mcp_servers.{SERVER_KEY}.command={}", toml_string(&exe)),
                "-c".into(),
                format!("mcp_servers.{SERVER_KEY}.args=[{}]", arg_list.join(",")),
                "-c".into(),
                format!("mcp_servers.{SERVER_KEY}.default_tools_approval_mode={}", toml_string("approve")),
                "-c".into(),
                format!("mcp_servers.{SERVER_KEY}.tool_timeout_sec={CODEX_TOOL_TIMEOUT_SECS}"),
            ]);
            Ok(Invocation {
                program: provider.binary().into(),
                args,
                env: vec![],
                result_file,
                cleanup: vec![],
            })
        }
        AgentProvider::Gemini => {
            // This provider runs Google's Antigravity CLI (`agy`). `agy` reads its MCP
            // servers from `~/.gemini/config/mcp_config.json` (there is no
            // `GEMINI_CLI_HOME` equivalent and `--settings` rejects `mcpServers`), so
            // each instance gets an ephemeral HOME whose `.gemini` symlinks the user's
            // credentials and merges in the orchestrator's bridge server. Setting HOME
            // (rather than a narrower env var) is what redirects that lookup, as
            // verified against `agy mcp list`.
            let home = run_dir.join(format!("{stem}-home"));
            let user_gemini = crate::runtime::home_dir().map(|dir| dir.join(".gemini"));
            prepare_agy_home(&home, user_gemini.as_deref(), &server)?;
            let mut agy_cleanup = vec![home.clone()];
            let full = join_prompt(system, prompt);
            let mut args = Vec::new();
            match mode {
                Mode::Interactive => {
                    if !full.is_empty() {
                        args.extend(["-i".into(), full]);
                    }
                    // Plan mode, as `agy --help` lists it: the session proposes and asks before it acts.
                    if plan {
                        args.extend(["--mode".into(), "plan".into()]);
                    }
                }
                Mode::Headless => {
                    args.extend(["-p".into(), full, "--mode".into(), "accept-edits".into()]);
                    // A headless child has no operator to approve tool calls, so its
                    // own `report_task_result` must not wait on a permission prompt.
                    // This mirrors `--auto` (opencode) and the pre-approved MCP tools
                    // for Claude/Codex headless runs.
                    args.push("--dangerously-skip-permissions".into());
                }
            }
            // The orchestrator's own tools are pre-approved, so a Gemini orchestrator does not stop to ask before
            // each delegation. `mcp(<server>/<tool>)` is the form agy itself saves a grant in.
            let mut session_settings = serde_json::Map::new();
            if !grants.orchestrator_tools.is_empty() {
                let allow: Vec<String> = grants.orchestrator_tools.iter().map(|tool| format!("mcp({SERVER_KEY}/{tool})")).collect();
                session_settings.insert("permissions".into(), json!({ "allow": allow }));
            }
            // A Gemini API key saved in Settings puts the session on the Gemini API instead of the
            // Google sign-in. The key itself goes in the environment, never in a file.
            let api_env = crate::auth::gemini_key::agy_env();
            if !api_env.is_empty() {
                if let Value::Object(api) = crate::auth::gemini_key::api_settings() {
                    session_settings.extend(api);
                }
            }
            if !session_settings.is_empty() {
                let settings = run_dir.join(format!("{stem}-settings.json"));
                std::fs::write(&settings, serde_json::to_string_pretty(&Value::Object(session_settings))?)?;
                args.extend(["--settings".into(), settings.to_string_lossy().into_owned()]);
                agy_cleanup.push(settings);
            }
            // agy has no trust flag: workspace trust is asked once, on first launch.
            push_model(&mut args, model, "--model");
            push_agy_effort(&mut args, model, effort);
            let mut env = home_env(&home);
            env.extend(api_env);
            Ok(Invocation {
                program: provider.binary().into(),
                args,
                env,
                result_file: None,
                cleanup: agy_cleanup,
            })
        }
        AgentProvider::Opencode => {
            // OPENCODE_CONFIG is merged on top of the user's own configuration, so their
            // providers and credentials stay in effect.
            let config = run_dir.join(format!("{stem}.json"));
            let server_local = json!({
                "type": "local",
                "command": std::iter::once(exe.clone()).chain(bridge_args(bridge)).collect::<Vec<_>>(),
                "enabled": true
            });
            let mut opencode_config = json!({
                "$schema": "https://opencode.ai/config.json",
                "mcp": { SERVER_KEY: server_local }
            });
            // OpenCode's own permission setting refuses edits for an agent that must not make them. A read-only
            // agent gets no shell either, and a verifying one keeps it. A writer is left as it was.
            if access != AccessLevel::ReadWrite {
                let bash = if read_only { "deny" } else { "allow" };
                opencode_config["permission"] = json!({ "edit": "deny", "bash": bash });
            }
            std::fs::write(&config, serde_json::to_string_pretty(&opencode_config)?)?;
            let full = join_prompt(system, prompt);
            let env = vec![("OPENCODE_CONFIG".into(), config.to_string_lossy().into_owned())];
            let mut args = Vec::new();
            match mode {
                Mode::Interactive => {
                    if !full.is_empty() {
                        args.extend(["--prompt".into(), full]);
                    }
                }
                Mode::Headless => {
                    args.extend(["run".into(), full]);
                }
            }
            push_model(&mut args, &opencode_model(model, effort), "-m");
            if mode == Mode::Headless {
                // --auto: a headless child has no operator to answer permission prompts.
                args.push("--auto".into());
            }
            Ok(Invocation {
                program: provider.binary().into(),
                args,
                env,
                result_file: None,
                cleanup: vec![config],
            })
        }
    }
}

/// The variables that move a child's home directory to `home`. Windows programs find the home
/// directory through `USERPROFILE`, not `HOME`, so both are set there.
fn home_env(home: &Path) -> Vec<(String, String)> {
    let value = home.to_string_lossy().into_owned();
    let mut env = vec![("HOME".to_string(), value.clone())];
    if cfg!(windows) {
        env.push(("USERPROFILE".to_string(), value));
    }
    env
}

/// Builds the ephemeral HOME for one `agy` (Antigravity CLI) instance. `agy` reads MCP
/// servers from `$HOME/.gemini/config/mcp_config.json`, so the ephemeral home's `.gemini`
/// symlinks the user's credentials and merges the orchestrator's bridge server into a
/// per-instance `mcp_config.json`. Credentials are shared via symlinks, never copied, so
/// token refreshes land in the user's real files.
pub fn prepare_agy_home(ephemeral_home: &Path, user_dir: Option<&Path>, server: &Value) -> AppResult<()> {
    let target = ephemeral_home.join(".gemini");
    let target_config = target.join("config");
    std::fs::create_dir_all(&target_config)?;
    if let Some(user_dir) = user_dir {
        if let Ok(entries) = std::fs::read_dir(user_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                // `config/` holds `mcp_config.json` and is merged below, not linked wholesale.
                if name == "config" {
                    continue;
                }
                // `settings.json` carries no MCP servers for `agy`; copy the user's own
                // settings through unchanged when present.
                if name == "settings.json" {
                    if let Ok(text) = std::fs::read_to_string(entry.path()) {
                        let _ = std::fs::write(target.join("settings.json"), text);
                    }
                    continue;
                }
                link_into(&entry.path(), &target.join(&name))?;
            }
        }
        // Merge per-file inside `config/`: keep the user's other entries, replace only
        // `mcp_config.json` with the user's servers plus the orchestrator's bridge.
        let user_config = user_dir.join("config");
        if let Ok(entries) = std::fs::read_dir(&user_config) {
            for entry in entries.flatten() {
                if entry.file_name() == "mcp_config.json" {
                    continue;
                }
                link_into(&entry.path(), &target_config.join(entry.file_name()))?;
            }
        }
        let mut mcp_config = user_config
            .join("mcp_config.json")
            .checked_read_as_json()
            .unwrap_or_else(|| json!({}));
        if !mcp_config.is_object() {
            mcp_config = json!({});
        }
        let mut servers = mcp_config
            .get("mcpServers")
            .cloned()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        servers[SERVER_KEY] = server.clone();
        mcp_config["mcpServers"] = servers;
        std::fs::write(
            target_config.join("mcp_config.json"),
            serde_json::to_string_pretty(&mcp_config)?,
        )?;
    } else {
        std::fs::write(
            target_config.join("mcp_config.json"),
            serde_json::to_string_pretty(&json!({ "mcpServers": { SERVER_KEY: server } }))?,
        )?;
    }
    Ok(())
}

/// Reads a file as JSON when it exists. `None` when the file is missing or not valid JSON.
trait CheckedRead {
    fn checked_read_as_json(&self) -> Option<Value>;
}

impl CheckedRead for Path {
    fn checked_read_as_json(&self) -> Option<Value> {
        std::fs::read_to_string(self).ok().and_then(|text| serde_json::from_str(&text).ok())
    }
}

#[cfg(unix)]
fn link_into(source: &Path, link: &Path) -> AppResult<()> {
    if std::fs::symlink_metadata(link).is_err() {
        std::os::unix::fs::symlink(source, link)?;
    }
    Ok(())
}

/// Windows: a symlink needs Developer Mode or admin rights, so without them a folder becomes a
/// junction and a file a hard link, neither of which needs either. Credentials are still shared
/// rather than copied. If even that fails (a file on another volume), the entry is skipped and the
/// child starts signed out of Gemini, rather than holding a copy of the credentials.
#[cfg(windows)]
fn link_into(source: &Path, link: &Path) -> AppResult<()> {
    if std::fs::symlink_metadata(link).is_ok() {
        return Ok(());
    }
    if source.is_dir() {
        if std::os::windows::fs::symlink_dir(source, link).is_err() {
            let _ = std::process::Command::new("cmd.exe")
                .args(["/d", "/c", "mklink", "/J"])
                .arg(link)
                .arg(source)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    } else if std::os::windows::fs::symlink_file(source, link).is_err() {
        let _ = std::fs::hard_link(source, link);
    }
    Ok(())
}

pub(crate) fn push_model(args: &mut Vec<String>, model: &str, flag: &str) {
    let model = model.trim();
    if !model.is_empty() {
        args.push(flag.into());
        args.push(model.into());
    }
}

/// Reasoning effort for `agy`. Only the levels its `--effort` flag accepts are passed;
/// anything else falls back to the CLI's default rather than failing the launch. A model whose
/// name already ends in a level, such as `gemini-4-hydrogen-low`, refuses `--effort` ("--effort is
/// not supported for model"), so for it the level in the name wins and none is passed.
pub(crate) fn push_agy_effort(args: &mut Vec<String>, model: &str, effort: &str) {
    if agy_model_has_level(model) {
        return;
    }
    if let level @ ("low" | "medium" | "high" | "xhigh" | "max") = effort.trim() {
        args.push("--effort".into());
        args.push(level.into());
    }
}

/// Whether an `agy` model id names its own effort level, as `agy models` lists them.
pub(crate) fn agy_model_has_level(model: &str) -> bool {
    let model = model.trim();
    ["-low", "-medium", "-high", "-xhigh", "-max"].iter().any(|suffix| model.ends_with(suffix))
}

/// OpenCode has no effort flag: reasoning effort is a model variant, written `provider/model#variant`.
/// A variant only applies to a chosen model, so without one the effort is left to OpenCode's default.
/// A model that already names its own variant keeps it.
/// A level the model's provider does not offer falls back to the median of the levels it does, because an
/// unavailable variant stops the run at launch. Providers not listed here pass the level through unchanged.
pub(crate) fn opencode_model(model: &str, effort: &str) -> String {
    let (model, effort) = (model.trim(), effort.trim());
    if model.is_empty() || effort.is_empty() || model.contains('#') {
        return model.to_string();
    }
    let offered: &[&str] = match model.split('/').next().unwrap_or("") {
        "openai" => &["low", "medium", "high"],
        "anthropic" => &["high", "max"],
        _ => &[],
    };
    let effort = if offered.is_empty() || offered.contains(&effort) { effort } else { offered[(offered.len() - 1) / 2] };
    format!("{model}#{effort}")
}

/// Providers without a dedicated system-prompt flag receive instructions inline.
fn join_prompt(system: &str, prompt: &str) -> String {
    match (system.trim().is_empty(), prompt.trim().is_empty()) {
        (true, _) => prompt.to_string(),
        (false, true) => system.to_string(),
        (false, false) => format!("{system}\n\n---\n\n{prompt}"),
    }
}

fn toml_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::default_graph;

    #[test]
    fn a_root_with_a_team_is_told_to_delegate_rather_than_do_the_work() {
        let graph = default_graph();
        let ceo = graph.nodes.iter().find(|n| n.id == "ceo").unwrap();
        let text = instructions(&graph, ceo, Path::new("/repo"), false);
        assert!(text.contains("Size the goal first"), "{text}");
        assert!(text.contains("Do it yourself now, with no plan"), "{text}");
        assert!(text.contains("Delegate it once with a delegate_to_* tool"), "{text}");
        // The case that went wrong: a global install is outside the repo, but still goes to the team.
        assert!(text.contains("Installs, global tools, dependencies and anything outside this repository are always delegated"), "{text}");
        assert!(text.contains("never create a task whose only purpose is to change permissions") || text.contains("Never create a task whose only purpose is to change permissions"), "{text}");
        // Plan mode is a choice made when the run starts, not the default.
        assert!(!text.contains("You start in plan mode"), "{text}");
        assert!(!text.contains("Decompose the user's goal into scoped tasks and summarize"), "{text}");
    }

    #[test]
    fn a_root_without_a_plan_mode_is_asked_to_propose_a_plan_in_words() {
        for provider in [AgentProvider::Codex, AgentProvider::Opencode] {
            let mut graph = default_graph();
            let ceo = graph.nodes.iter_mut().find(|n| n.id == "ceo").unwrap();
            ceo.data.provider = provider;
            let ceo = graph.nodes.iter().find(|n| n.id == "ceo").unwrap();
            assert!(!starts_in_plan_mode(&graph, ceo), "{provider:?}");
            let text = instructions(&graph, ceo, Path::new("/repo"), false);
            assert!(!text.contains("You start in plan mode"), "{provider:?}: {text}");
            assert!(text.contains("propose a short plan in words"), "{provider:?}: {text}");
            let mut planned = text.clone();
            add_plan_first_rule(&mut planned, &graph, ceo);
            assert!(planned.contains("started with Plan first. Before you act"), "{provider:?}: {planned}");
            assert!(!planned.contains("You start in plan mode"), "{provider:?}: {planned}");
            assert!(text.contains("Summarize each delegated result"), "{provider:?}: {text}");
        }
    }

    #[test]
    fn an_antigravity_ceo_starts_in_its_own_plan_mode_and_the_flag_reaches_the_cli() {
        let mut graph = default_graph();
        let ceo = graph.nodes.iter_mut().find(|n| n.id == "ceo").unwrap();
        ceo.data.provider = AgentProvider::Gemini;
        let ceo = graph.nodes.iter().find(|n| n.id == "ceo").unwrap().clone();
        assert!(starts_in_plan_mode(&graph, &ceo));
        let mut text = instructions(&graph, &ceo, Path::new("/repo"), false);
        assert!(!text.contains("You start in plan mode"), "{text}");
        add_plan_first_rule(&mut text, &graph, &ceo);
        assert!(text.contains("You start in plan mode"), "{text}");

        let dir = tempfile::tempdir().unwrap();
        let exe = PathBuf::from("/bin/condurence");
        let bridge = BridgeAddress { exe: &exe, port: 4000, run_id: "run1", instance_id: "ceo.0", token: "t" };
        let planned = invocation_with_access(
            AgentProvider::Gemini, Mode::Interactive, "", "", "SYS", "plan it", &bridge, dir.path(), AccessLevel::ReadWrite, true, false,
        )
        .unwrap();
        assert!(planned.args.windows(2).any(|pair| pair == ["--mode", "plan"]), "{:?}", planned.args);
        let unplanned = invocation_with_access(
            AgentProvider::Gemini, Mode::Interactive, "", "", "SYS", "plan it", &bridge, dir.path(), AccessLevel::ReadWrite, false, false,
        )
        .unwrap();
        assert!(!unplanned.args.contains(&"plan".to_string()), "{:?}", unplanned.args);
        let headless = invocation_with_access(
            AgentProvider::Gemini, Mode::Headless, "", "", "SYS", "do it", &bridge, dir.path(), AccessLevel::ReadWrite, true, false,
        )
        .unwrap();
        assert!(!headless.args.windows(2).any(|pair| pair == ["--mode", "plan"]), "a delegated child is never in plan mode: {:?}", headless.args);
    }

    #[test]
    fn a_root_without_a_team_is_not_told_to_delegate() {
        let mut graph = default_graph();
        graph.edges.clear();
        let ceo = graph.nodes.iter().find(|n| n.id == "ceo").unwrap();
        let text = instructions(&graph, ceo, Path::new("/repo"), false);
        assert!(!text.contains("Size the goal first"), "{text}");
        assert!(text.contains("You are the root orchestrator."), "{text}");
    }

    #[test]
    fn the_ceo_starts_in_claude_plan_mode_and_a_lone_root_or_a_child_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let exe = PathBuf::from("/bin/condurence");
        let bridge = bridge_for(&exe);
        let plan_flag = |args: &[String]| args.windows(2).any(|pair| pair[0] == "--permission-mode" && pair[1] == "plan");

        let graph = default_graph();
        let ceo = graph.nodes.iter().find(|n| n.id == "ceo").unwrap();
        assert!(starts_in_plan_mode(&graph, ceo));
        let planned = invocation_with_access(
            AgentProvider::Claude,
            Mode::Interactive,
            "",
            "",
            "SYS",
            "goal",
            &bridge,
            dir.path(),
            AccessLevel::ReadWrite,
            starts_in_plan_mode(&graph, ceo),
            false,
        )
        .unwrap();
        assert!(plan_flag(&planned.args), "{:?}", planned.args);
        // The goal stays the session's first positional argument, as every interactive launch has it.
        assert_eq!(planned.args[0], "goal", "{:?}", planned.args);

        let senior = graph.nodes.iter().find(|n| n.id == "senior-dev").unwrap();
        assert!(!starts_in_plan_mode(&graph, senior));
        let child = invocation(AgentProvider::Claude, Mode::Headless, "", "", "SYS", "do it", &bridge, dir.path()).unwrap();
        assert!(!plan_flag(&child.args), "{:?}", child.args);

        let mut alone = default_graph();
        alone.edges.clear();
        let lone_root = alone.nodes.iter().find(|n| n.id == "ceo").unwrap();
        assert!(!starts_in_plan_mode(&alone, lone_root));
        let plain = invocation(AgentProvider::Claude, Mode::Interactive, "", "", "SYS", "goal", &bridge, dir.path()).unwrap();
        assert!(!plan_flag(&plain.args), "{:?}", plain.args);
    }

    #[test]
    fn every_agent_is_told_the_whole_team_and_its_place_in_it() {
        let graph = default_graph();
        let node = graph.nodes.iter().find(|n| n.id == "senior-dev").unwrap();
        let text = instructions(&graph, node, Path::new("/repo"), true);
        assert!(text.contains("## Topology"), "{text}");
        // The Debugger is not a tool of Senior Dev, but Senior Dev still has to know it exists.
        assert!(text.contains("Debugger & QA"), "{text}");
        assert!(text.contains("CEO / Architect"), "{text}");
        assert!(text.contains("Senior Developer (`senior-dev`"), "{text}");
        assert!(text.contains("(you)"), "{text}");
        assert!(text.contains("(your tool)"), "{text}");
        assert!(text.contains("verifies with"), "{text}");
    }

    #[test]
    fn edges_compile_to_scoped_tools() {
        let graph = default_graph();
        let ceo = tool_descriptors(&graph, "ceo", false);
        assert_eq!(ceo.len(), 2, "the orchestrator delegates and plans");
        assert_eq!(ceo[0]["name"], "delegate_to_senior-dev");
        assert!(ceo.iter().any(|t| t["name"] == PLAN_TOOL));

        let senior = tool_descriptors(&graph, "senior-dev", true);
        assert_eq!(senior[0]["name"], "verify_with_debugger");
        assert!(senior.iter().any(|t| t["name"] == REPORT_TOOL));

        let debugger = tool_descriptors(&graph, "debugger", false);
        assert_eq!(debugger[0]["name"], "escalate_to_ceo");
        assert!(!debugger.iter().any(|t| t["name"] == REPORT_TOOL));
    }

    #[test]
    fn claude_headless_uses_stream_json_and_mcp_config() {
        let dir = tempfile::tempdir().unwrap();
        let exe = PathBuf::from("/bin/condurence");
        let bridge = BridgeAddress {
            exe: &exe,
            port: 4000,
            run_id: "run1",
            instance_id: "senior-dev.1",
            token: "t",
        };
        let inv = invocation(AgentProvider::Claude, Mode::Headless, "sonnet", "", "SYS", "do it", &bridge, dir.path()).unwrap();
        assert_eq!(inv.program, "claude");
        assert_eq!(inv.args[0], "-p");
        assert!(inv.args.contains(&"stream-json".to_string()));
        assert!(inv.args.contains(&"--mcp-config".to_string()));
        let config = dir.path().join("senior-dev.1.claude-mcp.json");
        let json: Value = serde_json::from_str(&std::fs::read_to_string(config).unwrap()).unwrap();
        assert_eq!(json["mcpServers"][SERVER_KEY]["args"][0], "--mcp-bridge");
    }

    #[test]
    fn effort_is_passed_to_claude_and_codex_and_omitted_when_empty() {
        let dir = tempfile::tempdir().unwrap();
        let bridge = BridgeAddress { exe: Path::new("/bin/oc"), port: 1, run_id: "r", instance_id: "n.1", token: "t" };

        let claude = invocation(AgentProvider::Claude, Mode::Headless, "claude-haiku-5-5", "low", "SYS", "hi", &bridge, dir.path()).unwrap();
        let at = claude.args.iter().position(|a| a == "--effort").expect("--effort present");
        assert_eq!(claude.args[at + 1], "low");
        let model = claude.args.iter().position(|a| a == "--model").unwrap();
        assert_eq!(claude.args[model + 1], "claude-haiku-5-5");

        let codex = invocation(AgentProvider::Codex, Mode::Headless, "", "low", "SYS", "hi", &bridge, dir.path()).unwrap();
        assert!(codex.args.iter().any(|a| a == "model_reasoning_effort=\"low\""), "{:?}", codex.args);

        // The orchestrator's own MCP tools are pre-allowed so headless children can report back.
        let allowed = format!("--allowedTools=mcp__{SERVER_KEY}");
        assert!(claude.args.iter().any(|a| *a == allowed), "{:?}", claude.args);

        let plain = invocation(AgentProvider::Claude, Mode::Headless, "", "", "SYS", "hi", &bridge, dir.path()).unwrap();
        assert!(!plain.args.iter().any(|a| a == "--effort"));
    }

    #[test]
    fn codex_pre_approves_the_orchestrator_tools_in_both_modes() {
        let dir = tempfile::tempdir().unwrap();
        let exe = PathBuf::from("/bin/condurence");
        let bridge = BridgeAddress { exe: &exe, port: 4000, run_id: "r", instance_id: "n.1", token: "t" };
        let wanted = format!("mcp_servers.{SERVER_KEY}.default_tools_approval_mode=\"approve\"");
        for mode in [Mode::Headless, Mode::Interactive] {
            let codex = invocation(AgentProvider::Codex, mode, "", "", "SYS", "hi", &bridge, dir.path()).unwrap();
            assert!(codex.args.iter().any(|a| *a == wanted), "{mode:?}: {:?}", codex.args);
        }
    }

    #[test]
    fn codex_waits_longer_than_its_five_minute_default_for_a_delegation() {
        let dir = tempfile::tempdir().unwrap();
        let exe = PathBuf::from("/bin/condurence");
        let bridge = BridgeAddress { exe: &exe, port: 4000, run_id: "r", instance_id: "n.1", token: "t" };
        let wanted = format!("mcp_servers.{SERVER_KEY}.tool_timeout_sec={CODEX_TOOL_TIMEOUT_SECS}");
        // The root and every intermediate agent can be the one waiting on a child.
        for mode in [Mode::Headless, Mode::Interactive] {
            let codex = invocation(AgentProvider::Codex, mode, "", "", "SYS", "hi", &bridge, dir.path()).unwrap();
            assert!(codex.args.iter().any(|a| *a == wanted), "{mode:?}: {:?}", codex.args);
        }
        assert!(CODEX_TOOL_TIMEOUT_SECS > 300, "must exceed Codex's 300s default");
    }

    #[test]
    fn headless_codex_writes_its_final_reply_to_a_file_the_router_can_read() {
        let dir = tempfile::tempdir().unwrap();
        let exe = PathBuf::from("/bin/condurence");
        let bridge = BridgeAddress { exe: &exe, port: 4000, run_id: "r", instance_id: "n.1", token: "t" };

        let headless = invocation(AgentProvider::Codex, Mode::Headless, "", "", "SYS", "hi", &bridge, dir.path()).unwrap();
        let file = headless.result_file.expect("a headless Codex run reports through a file");
        let at = headless.args.iter().position(|a| a == "-o").expect("-o is passed");
        assert_eq!(headless.args[at + 1], file.to_string_lossy());

        // The root is an interactive TUI whose answer goes to the user, and other CLIs have no such flag.
        let interactive = invocation(AgentProvider::Codex, Mode::Interactive, "", "", "SYS", "hi", &bridge, dir.path()).unwrap();
        assert!(interactive.result_file.is_none() && !interactive.args.contains(&"-o".to_string()));
        let claude = invocation(AgentProvider::Claude, Mode::Headless, "", "", "SYS", "hi", &bridge, dir.path()).unwrap();
        assert!(claude.result_file.is_none());
    }

    #[test]
    fn files_that_hold_the_run_token_are_listed_for_removal_when_the_session_ends() {
        let dir = tempfile::tempdir().unwrap();
        let exe = PathBuf::from("/bin/condurence");
        let bridge = BridgeAddress { exe: &exe, port: 4000, run_id: "r", instance_id: "n.1", token: "secret-token" };
        for provider in [AgentProvider::Claude, AgentProvider::Gemini, AgentProvider::Opencode] {
            let inv = invocation(provider, Mode::Headless, "", "", "SYS", "hi", &bridge, dir.path()).unwrap();
            assert!(!inv.cleanup.is_empty(), "{provider:?} writes token files that must be removed");
            for path in &inv.cleanup {
                assert!(path.exists(), "{provider:?}: {path:?} should exist until the session ends");
                assert!(path.starts_with(dir.path()), "session files stay inside the run directory");
            }
        }
        // Codex carries the server in its arguments and has no token file.
        let codex = invocation(AgentProvider::Codex, Mode::Headless, "", "", "SYS", "hi", &bridge, dir.path()).unwrap();
        assert!(codex.cleanup.is_empty());
    }

    #[test]
    fn opencode_modes_use_documented_flags() {
        let dir = tempfile::tempdir().unwrap();
        let exe = PathBuf::from("/bin/condurence");
        let bridge = BridgeAddress {
            exe: &exe,
            port: 4000,
            run_id: "run1",
            instance_id: "senior-dev.1",
            token: "t",
        };
        let headless = invocation(AgentProvider::Opencode, Mode::Headless, "anthropic/sonnet", "", "SYS", "do it", &bridge, dir.path()).unwrap();
        assert_eq!(headless.args[0], "run");
        assert!(headless.args.contains(&"--auto".to_string()), "headless runs must auto-approve");
        assert!(headless.env.iter().any(|(key, _)| key == "OPENCODE_CONFIG"));

        let interactive = invocation(AgentProvider::Opencode, Mode::Interactive, "", "", "SYS", "goal", &bridge, dir.path()).unwrap();
        assert_eq!(interactive.args[0], "--prompt");
        assert!(!interactive.args.contains(&"--auto".to_string()));
    }

    #[test]
    fn gemini_runs_use_the_antigravity_cli_flags() {
        let dir = tempfile::tempdir().unwrap();
        let exe = PathBuf::from("/bin/condurence");
        let bridge = BridgeAddress {
            exe: &exe,
            port: 4000,
            run_id: "run1",
            instance_id: "senior-dev.1",
            token: "t",
        };
        let headless = invocation(AgentProvider::Gemini, Mode::Headless, "gemini-x", "", "SYS", "do it", &bridge, dir.path()).unwrap();
        assert_eq!(headless.program, "agy");
        assert_eq!(headless.args[0], "-p");
        assert!(headless.args.windows(2).any(|pair| pair == ["--mode", "accept-edits"]), "headless runs auto-accept edits");
        assert!(headless.args.windows(2).any(|pair| pair == ["--model", "gemini-x"]));
        assert!(headless.args.contains(&"--dangerously-skip-permissions".to_string()), "a headless child cannot answer permission prompts");
        assert!(!headless.args.contains(&"--skip-trust".to_string()), "agy has no --skip-trust");
        assert!(headless.env.iter().any(|(key, _)| key == "HOME"), "agy reads MCP from $HOME/.gemini/config/mcp_config.json");
        assert!(!headless.env.iter().any(|(key, _)| key == "GEMINI_CLI_HOME"), "agy has no GEMINI_CLI_HOME equivalent");

        let interactive = invocation(AgentProvider::Gemini, Mode::Interactive, "", "", "SYS", "do it", &bridge, dir.path()).unwrap();
        assert_eq!(interactive.args[0], "-i");
        assert!(!interactive.args.contains(&"--mode".to_string()));
        assert!(!interactive.args.contains(&"--dangerously-skip-permissions".to_string()), "the interactive root keeps its permission prompts");
    }

    #[test]
    fn gemini_effort_passes_only_levels_agy_accepts() {
        let dir = tempfile::tempdir().unwrap();
        let exe = PathBuf::from("/bin/condurence");
        let bridge = BridgeAddress {
            exe: &exe,
            port: 4000,
            run_id: "run1",
            instance_id: "senior-dev.1",
            token: "t",
        };
        let high = invocation(AgentProvider::Gemini, Mode::Headless, "", "high", "SYS", "do it", &bridge, dir.path()).unwrap();
        assert!(high.args.windows(2).any(|pair| pair == ["--effort", "high"]), "{:?}", high.args);
        let ultra = invocation(AgentProvider::Gemini, Mode::Headless, "", "ultra", "SYS", "do it", &bridge, dir.path()).unwrap();
        assert!(!ultra.args.contains(&"--effort".to_string()), "unsupported levels fall back to the CLI default: {:?}", ultra.args);
        // agy refuses --effort for a model that names its own level, so the name's level wins.
        let named = invocation(AgentProvider::Gemini, Mode::Headless, "gemini-4-hydrogen-low", "high", "SYS", "do it", &bridge, dir.path()).unwrap();
        assert!(!named.args.contains(&"--effort".to_string()), "{:?}", named.args);
        assert!(agy_model_has_level("gemini-4-neon-xhigh") && !agy_model_has_level("gemini-4-neon") && !agy_model_has_level(""));
    }

    #[test]
    fn opencode_effort_is_the_model_variant() {
        let dir = tempfile::tempdir().unwrap();
        let exe = PathBuf::from("/bin/condurence");
        let bridge = BridgeAddress { exe: &exe, port: 4000, run_id: "run1", instance_id: "dev.1", token: "t" };
        let model_arg = |model: &str, effort: &str| {
            let inv = invocation(AgentProvider::Opencode, Mode::Headless, model, effort, "SYS", "do it", &bridge, dir.path()).unwrap();
            inv.args.iter().position(|a| a == "-m").map(|at| inv.args[at + 1].clone())
        };
        assert_eq!(model_arg("openai/gpt-5.5", "high").as_deref(), Some("openai/gpt-5.5#high"));
        assert_eq!(model_arg("openai/gpt-5.5", "").as_deref(), Some("openai/gpt-5.5"));
        assert_eq!(model_arg("openai/gpt-5.5#low", "high").as_deref(), Some("openai/gpt-5.5#low"), "an explicit variant wins");
        assert_eq!(model_arg("", "high"), None, "a variant needs a model");
        assert_eq!(model_arg("openai/gpt-5.5", "ultra").as_deref(), Some("openai/gpt-5.5#medium"), "an unoffered level falls back to the median");
        assert_eq!(model_arg("anthropic/sonnet", "low").as_deref(), Some("anthropic/sonnet#high"));
        assert_eq!(model_arg("anthropic/sonnet", "max").as_deref(), Some("anthropic/sonnet#max"));
        assert_eq!(model_arg("other/x", "ultra").as_deref(), Some("other/x#ultra"), "unknown providers pass through");
    }

    #[cfg(unix)]
    #[test]
    fn agy_home_links_credentials_and_merges_mcp_config() {
        let user = tempfile::tempdir().unwrap();
        let user_gemini = user.path().join(".gemini");
        std::fs::create_dir_all(user_gemini.join("config")).unwrap();
        std::fs::write(user_gemini.join("google_accounts.json"), r#"{"active":"me@example.com"}"#).unwrap();
        std::fs::write(
            user_gemini.join("settings.json"),
            r#"{"model":{"name":"gemini-x"}}"#,
        )
        .unwrap();
        std::fs::write(
            user_gemini.join("config").join("mcp_config.json"),
            r#"{"mcpServers":{"other":{"command":"other-tool"}}}"#,
        )
        .unwrap();

        let run = tempfile::tempdir().unwrap();
        let home = run.path().join("n.1-home");
        let server = json!({ "command": "/bin/condurence", "args": ["--mcp-bridge"] });
        prepare_agy_home(&home, Some(&user_gemini), &server).unwrap();

        let target = home.join(".gemini");
        // Credentials are linked, not copied, so token refreshes land in the user's real file.
        let linked = std::fs::symlink_metadata(target.join("google_accounts.json")).unwrap();
        assert!(linked.file_type().is_symlink());
        assert!(std::fs::read_to_string(target.join("google_accounts.json")).unwrap().contains("me@example.com"));

        // The user's own settings pass through untouched: MCP lives in mcp_config.json, not here.
        let settings: Value = serde_json::from_str(&std::fs::read_to_string(target.join("settings.json")).unwrap()).unwrap();
        assert_eq!(settings["model"]["name"], "gemini-x");
        assert!(settings.get("mcpServers").is_none());

        // mcp_config.json is a merged copy: the user's servers survive and the bridge is added.
        let mcp: Value = serde_json::from_str(&std::fs::read_to_string(target.join("config").join("mcp_config.json")).unwrap()).unwrap();
        assert_eq!(mcp["mcpServers"]["other"]["command"], "other-tool");
        assert_eq!(mcp["mcpServers"][SERVER_KEY]["command"], "/bin/condurence");
        assert!(!std::fs::symlink_metadata(target.join("config").join("mcp_config.json")).unwrap().file_type().is_symlink());
    }

    #[test]
    fn starter_skills_have_builtin_guidance_until_their_files_exist() {
        assert!(builtin_skill("spec-planner").unwrap().contains("plan_tasks"));
        assert!(builtin_skill("task-router").unwrap().contains("delegate_to_"));
        assert!(builtin_skill("unknown-skill").is_none());
        // Files on disk still win over the builtins (checked in `instructions`).
        let dir = tempfile::tempdir().unwrap();
        assert!(resolve_skill(dir.path(), "spec-planner").is_none());
    }

    #[test]
    fn topology_names_the_users_selected_model_not_a_hardcoded_one() {
        let mut graph = default_graph();
        for node in graph.nodes.iter_mut().filter(|n| n.id == "ceo") {
            node.data.provider = AgentProvider::Gemini;
            node.data.model = "gemini-4-hydrogen-low".into();
        }
        let ceo = graph.nodes.iter().find(|n| n.id == "ceo").unwrap();
        let text = instructions(&graph, ceo, Path::new("/repo"), false);
        assert!(text.contains("agy gemini-4-hydrogen-low"), "{text}");
        assert!(text.contains("(you)"), "{text}");
        // The orchestrator's tools are provider-independent: the same CEO still plans
        // and delegates once its bridge is attached.
        let tools = tool_descriptors(&graph, "ceo", false);
        assert!(tools.iter().any(|t| t["name"] == PLAN_TOOL), "{tools:?}");
        assert!(tools.iter().any(|t| t["name"] == "delegate_to_senior-dev"), "{tools:?}");
    }

    #[test]
    fn toml_strings_are_escaped() {
        assert_eq!(toml_string(r#"a"b\c"#), r#""a\"b\\c""#);
    }

    fn bridge_for<'a>(exe: &'a Path) -> BridgeAddress<'a> {
        BridgeAddress {
            exe,
            port: 4000,
            run_id: "run1",
            instance_id: "debugger.1",
            token: "t",
        }
    }

    #[test]
    fn unattended_works_whichever_provider_leads_and_whichever_one_a_child_uses() {
        // The root can be any provider, so the question-first rule does not depend on which one it is.
        for provider in [AgentProvider::Claude, AgentProvider::Codex, AgentProvider::Gemini, AgentProvider::Opencode] {
            let mut graph = default_graph();
            let ceo = graph.nodes.iter_mut().find(|n| n.id == "ceo").unwrap();
            ceo.data.provider = provider;
            let ceo = graph.nodes.iter().find(|n| n.id == "ceo").unwrap();
            let mut text = instructions(&graph, ceo, Path::new("/repo"), false);
            add_unattended_rule(&mut text, &graph, ceo);
            assert!(text.contains("This run is unattended"), "{provider:?} as the root: {text}");
        }
        // And every provider's delegated child runs without a prompt nobody can answer.
        let dir = tempfile::tempdir().unwrap();
        let exe = PathBuf::from("/bin/condurence");
        let bridge = bridge_for(&exe);
        let child = |provider| {
            invocation_with_access(provider, Mode::Headless, "", "", "SYS", "go", &bridge, dir.path(), AccessLevel::ReadWrite, false, true)
                .unwrap()
                .args
        };
        assert!(child(AgentProvider::Claude).contains(&"bypassPermissions".to_string()));
        assert!(child(AgentProvider::Codex).contains(&"sandbox_workspace_write.network_access=true".to_string()));
        assert!(child(AgentProvider::Gemini).contains(&"--dangerously-skip-permissions".to_string()));
        assert!(child(AgentProvider::Opencode).contains(&"--auto".to_string()));
    }

    #[test]
    fn a_verifying_agent_runs_commands_without_prompts_and_is_told_it_may_not_edit() {
        let dir = tempfile::tempdir().unwrap();
        let exe = PathBuf::from("/bin/condurence");
        let bridge = bridge_for(&exe);
        let build = |provider, access, unattended| {
            invocation_with_access(provider, Mode::Headless, "", "", "SYS", "go", &bridge, dir.path(), access, false, unattended)
                .unwrap()
                .args
        };
        // Claude: the edit tools are denied and the shell is allowed, with or without the run's Unattended setting.
        for unattended in [false, true] {
            let args = build(AgentProvider::Claude, AccessLevel::Verify, unattended);
            assert!(args.contains(&CLAUDE_VERIFY_DENIED.to_string()), "{args:?}");
            assert!(args.contains(&format!("--allowedTools=mcp__{SERVER_KEY},Bash")), "{args:?}");
            assert!(!args.contains(&"bypassPermissions".to_string()), "no blanket bypass: {args:?}");
        }
        let writer = build(AgentProvider::Claude, AccessLevel::ReadWrite, false);
        assert!(writer.contains(&format!("--allowedTools=mcp__{SERVER_KEY}")), "a writer's shell is unchanged");
        // Codex: the writable sandbox with network, so installs work.
        let codex = build(AgentProvider::Codex, AccessLevel::Verify, false);
        assert!(codex.windows(2).any(|pair| pair == ["-s", "workspace-write"]), "{codex:?}");
        assert!(codex.contains(&"sandbox_workspace_write.network_access=true".to_string()));
        // Every provider is told the rule in its instructions, because only some CLIs can enforce it.
        let mut graph = default_graph();
        let debugger = graph.nodes.iter().find(|n| n.id == "debugger").unwrap().clone();
        for provider in [AgentProvider::Claude, AgentProvider::Codex, AgentProvider::Gemini, AgentProvider::Opencode] {
            let mut node = debugger.clone();
            node.data.provider = provider;
            let text = instructions(&graph, &node, Path::new("/repo"), true);
            assert!(text.contains("You may run commands freely"), "{provider:?}: {text}");
            assert!(text.contains("The runtime fails your attempt if a tracked file changed"), "{provider:?}");
        }
        let developer = graph.nodes.iter_mut().find(|n| n.id == "senior-dev").unwrap();
        assert!(!instructions(&default_graph(), developer, Path::new("/repo"), true).contains("You may run commands freely"));
    }

    #[test]
    fn a_writing_claude_agent_gets_the_projects_rules_from_the_run_folder_and_no_one_else_does() {
        let run_dir = tempfile::tempdir().unwrap();
        let exe = PathBuf::from("/bin/condurence");
        let bridge = bridge_for(&exe);
        let rules = vec!["Bash(pnpm test:*)".to_string(), "Bash(git status:*)".to_string()];
        let grants = Grants { commands: rules.clone(), orchestrator_tools: Vec::new() };
        let build = |provider, mode, access| {
            invocation_full(provider, mode, "", "", "SYS", "go", &bridge, run_dir.path(), access, false, false, &grants).unwrap()
        };
        let settings_arg = |inv: &Invocation| inv.args.iter().position(|a| a == "--settings").map(|at| inv.args[at + 1].clone());

        let writer = build(AgentProvider::Claude, Mode::Headless, AccessLevel::ReadWrite);
        let path = PathBuf::from(settings_arg(&writer).expect("a writer gets the rules"));
        assert!(path.starts_with(run_dir.path()), "the file is in the run's own folder, not the repository: {path:?}");
        let written: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written["permissions"]["allow"], serde_json::json!(rules));
        assert!(writer.cleanup.contains(&path), "the file is removed with the rest of the run's files");

        for (provider, mode, access, why) in [
            (AgentProvider::Claude, Mode::Headless, AccessLevel::ReadOnly, "a read-only agent must not run commands"),
            (AgentProvider::Claude, Mode::Headless, AccessLevel::Verify, "a verifying agent already has the shell"),
            (AgentProvider::Claude, Mode::Interactive, AccessLevel::ReadWrite, "the root is answered by the user"),
            (AgentProvider::Codex, Mode::Headless, AccessLevel::ReadWrite, "the flag is Claude's"),
            (AgentProvider::Gemini, Mode::Headless, AccessLevel::ReadWrite, "the flag is Claude's"),
        ] {
            assert!(settings_arg(&build(provider, mode, access)).is_none(), "{why}");
        }
        // Nothing to allow, nothing written.
        let none = invocation_full(AgentProvider::Claude, Mode::Headless, "", "", "SYS", "go", &bridge, run_dir.path(), AccessLevel::ReadWrite, false, false, &Grants::default()).unwrap();
        assert!(settings_arg(&none).is_none());
    }

    #[test]
    fn a_delegated_agent_in_an_unattended_run_sends_its_questions_to_the_orchestrator() {
        assert!(CHILD_UNATTENDED_RULE.contains("report status `blocked`"));
        assert!(CHILD_UNATTENDED_RULE.contains("open_questions"));
        assert!(CHILD_UNATTENDED_RULE.contains("orchestrator will ask the user"));
    }

    /// Whether the launch built for this provider and access stops edits in the CLI itself, read off the
    /// flags and config the launch really contains, and not off the table it is checked against.
    fn launch_stops_edits(provider: AgentProvider, access: AccessLevel) -> bool {
        use super::super::permissions::Grants;
        let dir = tempfile::tempdir().unwrap();
        let exe = PathBuf::from("/bin/condurence");
        let bridge = bridge_for(&exe);
        let inv = invocation_full(provider, Mode::Headless, "", "", "SYS", "go", &bridge, dir.path(), access, false, false, &Grants::default()).unwrap();
        match provider {
            AgentProvider::Claude => inv.args.iter().any(|a| a.starts_with("--disallowedTools=") && a.contains("Edit")),
            AgentProvider::Codex => inv.args.windows(2).any(|pair| pair == ["-s", "read-only"]),
            // The config file the launch wrote and the CLI reads.
            AgentProvider::Opencode => {
                let path = inv.env.iter().find(|(key, _)| key == "OPENCODE_CONFIG").map(|(_, value)| value.clone()).unwrap();
                let config: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
                config["permission"]["edit"] == "deny"
            }
            // Nothing in the launch says no to an edit, which is why this provider is `CheckedAfterwards`.
            AgentProvider::Gemini => false,
        }
    }

    #[test]
    fn the_table_of_what_each_provider_enforces_matches_what_the_launches_do() {
        use super::super::permissions::{edit_enforcement, Enforcement};
        for provider in [AgentProvider::Claude, AgentProvider::Codex, AgentProvider::Gemini, AgentProvider::Opencode] {
            for access in [AccessLevel::ReadWrite, AccessLevel::ReadOnly, AccessLevel::Verify] {
                let stops = launch_stops_edits(provider, access);
                match edit_enforcement(provider, access) {
                    Enforcement::InCli => assert!(stops, "{provider:?} {access:?} is listed as stopped by the CLI, but the launch does not"),
                    Enforcement::CheckedAfterwards => assert!(!stops, "{provider:?} {access:?} is listed as checked afterwards, but the launch already stops it: say so in the table"),
                    Enforcement::NotApplicable => assert!(!stops, "{provider:?} {access:?} is free to write, so nothing should stop it"),
                }
            }
        }
    }

    #[test]
    fn a_verifying_or_read_only_agent_keeps_the_shell_the_same_way_on_every_provider_that_can_say_so() {
        let dir = tempfile::tempdir().unwrap();
        let exe = PathBuf::from("/bin/condurence");
        let bridge = bridge_for(&exe);
        let opencode = |access| {
            let inv = invocation_with_access(AgentProvider::Opencode, Mode::Headless, "", "", "SYS", "go", &bridge, dir.path(), access, false, false).unwrap();
            let path = inv.env.iter().find(|(key, _)| key == "OPENCODE_CONFIG").map(|(_, value)| value.clone()).unwrap();
            serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(path).unwrap()).unwrap()
        };
        // Verify: no edits, the shell kept. Read-only: neither. A writer's config is as it was.
        assert_eq!(opencode(AccessLevel::Verify)["permission"], serde_json::json!({ "edit": "deny", "bash": "allow" }));
        assert_eq!(opencode(AccessLevel::ReadOnly)["permission"], serde_json::json!({ "edit": "deny", "bash": "deny" }));
        assert!(opencode(AccessLevel::ReadWrite).get("permission").is_none());
    }

    #[test]
    fn the_orchestrator_may_call_its_own_tools_without_asking_whichever_provider_leads() {
        use super::super::permissions::Grants;
        let graph = default_graph();
        let tools: Vec<String> = tool_descriptors(&graph, "ceo", false).iter().filter_map(|t| t["name"].as_str().map(String::from)).collect();
        assert!(tools.contains(&"delegate_to_senior-dev".to_string()) && tools.contains(&PLAN_TOOL.to_string()), "{tools:?}");
        let grants = Grants { commands: Vec::new(), orchestrator_tools: tools.clone() };
        let dir = tempfile::tempdir().unwrap();
        let exe = PathBuf::from("/bin/condurence");
        let bridge = bridge_for(&exe);
        let lead = |provider| {
            invocation_full(provider, Mode::Interactive, "", "", "SYS", "goal", &bridge, dir.path(), AccessLevel::ReadWrite, false, false, &grants).unwrap()
        };

        // Claude pre-approves the whole server, and Codex approves its tools.
        assert!(lead(AgentProvider::Claude).args.contains(&format!("--allowedTools=mcp__{SERVER_KEY}")));
        let codex = lead(AgentProvider::Codex).args;
        assert!(codex.iter().any(|a| a.contains("default_tools_approval_mode") && a.contains("approve")), "{codex:?}");

        // Antigravity grants each tool in the form it saves a grant in, from the run's own folder.
        let gemini = lead(AgentProvider::Gemini);
        let at = gemini.args.iter().position(|a| a == "--settings").expect("a Gemini orchestrator gets its grants");
        let path = PathBuf::from(&gemini.args[at + 1]);
        assert!(path.starts_with(dir.path()), "{path:?}");
        let written: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let allow: Vec<&str> = written["permissions"]["allow"].as_array().unwrap().iter().filter_map(|v| v.as_str()).collect();
        assert!(allow.contains(&"mcp(Condurence/delegate_to_senior-dev)"), "{allow:?}");
        assert!(allow.contains(&"mcp(Condurence/plan_tasks)"), "{allow:?}");
        assert_eq!(allow.len(), tools.len(), "exactly the tools this agent has");
        assert!(gemini.cleanup.contains(&path), "removed with the run's other files");
        // No tools, no file, no flag.
        let none = invocation_with_access(AgentProvider::Gemini, Mode::Interactive, "", "", "SYS", "goal", &bridge, dir.path(), AccessLevel::ReadWrite, false, false).unwrap();
        assert!(!none.args.contains(&"--settings".to_string()));
    }

    #[test]
    fn every_route_tool_accepts_a_task_id() {
        let graph = default_graph();
        for node in &graph.nodes {
            for tool in tool_descriptors(&graph, &node.id, false) {
                let name = tool["name"].as_str().unwrap();
                if name.starts_with("delegate_to_") || name.starts_with("verify_with_") || name.starts_with("escalate_to_") {
                    assert!(tool["inputSchema"]["properties"]["task_id"].is_object(), "{name} has no task_id");
                }
            }
        }
    }

    #[test]
    fn an_unattended_root_with_a_team_is_told_to_ask_everything_before_it_delegates() {
        let graph = default_graph();
        let ceo = graph.nodes.iter().find(|n| n.id == "ceo").unwrap();
        let mut text = instructions(&graph, ceo, Path::new("/repo"), false);
        add_unattended_rule(&mut text, &graph, ceo);
        assert!(text.contains("This run is unattended"), "{text}");
        assert!(text.contains("ask the user every question"), "{text}");

        let alone = OrchestrationGraph { edges: vec![], ..default_graph() };
        let mut text = instructions(&alone, ceo, Path::new("/repo"), false);
        add_unattended_rule(&mut text, &alone, ceo);
        assert!(!text.contains("This run is unattended"), "{text}");
    }

    #[test]
    fn an_unattended_writer_runs_without_permission_prompts_and_a_reader_never_does() {
        let dir = tempfile::tempdir().unwrap();
        let exe = PathBuf::from("/bin/condurence");
        let bridge = bridge_for(&exe);
        let build = |provider, mode, access, unattended| {
            invocation_with_access(provider, mode, "", "", "SYS", "go", &bridge, dir.path(), access, false, unattended).unwrap().args
        };
        let mode_of = |args: &[String]| {
            let at = args.iter().position(|a| a == "--permission-mode").expect("a permission mode");
            args[at + 1].clone()
        };
        let claude = |access, unattended| build(AgentProvider::Claude, Mode::Headless, access, unattended);
        assert_eq!(mode_of(&claude(AccessLevel::ReadWrite, false)), "acceptEdits");
        assert_eq!(mode_of(&claude(AccessLevel::ReadWrite, true)), "bypassPermissions");
        let reader = claude(AccessLevel::ReadOnly, true);
        assert_eq!(mode_of(&reader), "acceptEdits", "a read-only agent is never unlocked");
        assert!(reader.contains(&CLAUDE_READ_ONLY_DENIED.to_string()));
        // The root is interactive: the user answers its prompts, so it is left as it is.
        assert!(!build(AgentProvider::Claude, Mode::Interactive, AccessLevel::ReadWrite, true).contains(&"bypassPermissions".to_string()));

        let network = "sandbox_workspace_write.network_access=true".to_string();
        assert!(build(AgentProvider::Codex, Mode::Headless, AccessLevel::ReadWrite, true).contains(&network));
        assert!(!build(AgentProvider::Codex, Mode::Headless, AccessLevel::ReadWrite, false).contains(&network));
        assert!(!build(AgentProvider::Codex, Mode::Headless, AccessLevel::ReadOnly, true).contains(&network));
    }

    #[test]
    fn read_only_claude_cannot_use_edit_or_shell_tools() {
        let dir = tempfile::tempdir().unwrap();
        let exe = PathBuf::from("/bin/condurence");
        let bridge = bridge_for(&exe);
        let read_only = invocation_with_access(
            AgentProvider::Claude,
            Mode::Headless,
            "",
            "",
            "SYS",
            "review",
            &bridge,
            dir.path(),
            AccessLevel::ReadOnly,
            false,
            false,
        )
        .unwrap();
        assert!(read_only.args.contains(&CLAUDE_READ_ONLY_DENIED.to_string()));
        // The orchestrator's own tools stay available: a read-only reviewer still reports.
        assert!(read_only.args.contains(&format!("--allowedTools=mcp__{SERVER_KEY}")));

        let writable = invocation(AgentProvider::Claude, Mode::Headless, "", "", "SYS", "build", &bridge, dir.path()).unwrap();
        assert!(!writable.args.iter().any(|a| a.starts_with("--disallowedTools")));
    }

    #[test]
    fn read_only_codex_runs_in_the_read_only_sandbox() {
        let dir = tempfile::tempdir().unwrap();
        let exe = PathBuf::from("/bin/condurence");
        let bridge = bridge_for(&exe);
        let sandbox_of = |args: &[String]| {
            let at = args.iter().position(|a| a == "-s").expect("a sandbox flag");
            args[at + 1].clone()
        };
        let headless = invocation_with_access(
            AgentProvider::Codex,
            Mode::Headless,
            "",
            "",
            "SYS",
            "review",
            &bridge,
            dir.path(),
            AccessLevel::ReadOnly,
            false,
            false,
        )
        .unwrap();
        assert_eq!(sandbox_of(&headless.args), "read-only");

        let interactive = invocation_with_access(
            AgentProvider::Codex,
            Mode::Interactive,
            "",
            "",
            "SYS",
            "plan",
            &bridge,
            dir.path(),
            AccessLevel::ReadOnly,
            false,
            false,
        )
        .unwrap();
        assert_eq!(sandbox_of(&interactive.args), "read-only");

        let writable = invocation(AgentProvider::Codex, Mode::Headless, "", "", "SYS", "build", &bridge, dir.path()).unwrap();
        assert_eq!(sandbox_of(&writable.args), "workspace-write");
    }

    #[test]
    fn access_defaults_to_read_write_in_json() {
        let node: crate::graph::AgentNodeData = serde_json::from_value(json!({
            "name": "Dev",
            "worktreeMode": "isolated"
        }))
        .unwrap();
        assert_eq!(node.access, AccessLevel::ReadWrite);
        let reviewer: crate::graph::AgentNodeData = serde_json::from_value(json!({
            "name": "QA",
            "access": "read-only"
        }))
        .unwrap();
        assert_eq!(reviewer.access, AccessLevel::ReadOnly);
    }
}
