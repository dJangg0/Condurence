//! End-to-end orchestration: a real PTY, the real loopback MCP server, the real router and
//! the real state database. Only the provider CLI is replaced, by a Python test double that
//! speaks MCP over HTTP exactly as `claude` would through the stdio bridge.
//!
//! Covers: delegation and structured result return, the isolated child worktree, the
//! maxRetries budget, the approval gate (approve and reject), and token enforcement.

// Runs a Python test double as the provider CLI, so it is Unix-only.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use condurence_lib::git::locks::RepoLocks;
use condurence_lib::graph::{default_graph, AccessLevel, AgentProvider, OrchestrationGraph, RelationType, WorktreeMode};
use condurence_lib::mcp::{router::Router, server};
use condurence_lib::pty::PtyManager;
use condurence_lib::runtime::{events::EventSink, state_db::StateDb};
use condurence_lib::workspaces::CHAMPIONS;
use serde::Serialize;
use serde_json::{json, Value};

const EDGE_ID: &str = "e-ceo-senior-dev";

/// Stand-in for `claude`. With `-p` it is a delegated child: it edits the worktree, then
/// calls `report_task_result`. Otherwise it is the root orchestrator: it delegates
/// `DELEGATE=<n>` times (default 1), records every tool result, and exits.
///
/// What it does is chosen by markers in the goal or the task, such as `SLOW`, `NAP`, `VERIFY` and
/// `ECHO_PROMPT`. Two traps when adding one: markers are matched as substrings, so a marker must not
/// contain another (`VERIFYHANG` would have been `VERIFYSLOW` and slept like `SLOW`), and the script
/// must not contain a double quote followed by `#`, which would end this raw string.
const FAKE_PROVIDER: &str = r#"#!/usr/bin/env python3
import json, re, subprocess, sys, time

argv = sys.argv[1:]
headless = "-p" in argv
config = json.load(open(argv[argv.index("--mcp-config") + 1]))
server = config["mcpServers"]["Condurence"]

# Like claude: launch the MCP server as a stdio child and speak newline-delimited JSON-RPC.
bridge = subprocess.Popen([server["command"]] + server["args"], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, text=True)
counter = [0]

def rpc(method, params=None, notify=False):
    message = {"jsonrpc": "2.0", "method": method, "params": params or {}}
    if not notify:
        counter[0] += 1
        message["id"] = counter[0]
    bridge.stdin.write(json.dumps(message) + "\n")
    bridge.stdin.flush()
    if notify:
        return None
    return json.loads(bridge.stdout.readline())

rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "fake-claude", "version": "0"}})
rpc("notifications/initialized", notify=True)

def call(name, arguments):
    reply = rpc("tools/call", {"name": name, "arguments": arguments})
    return reply.get("result", reply.get("error"))

if headless:
    text = argv[argv.index("-p") + 1]
    # A task that mentions SLOW never finishes on its own, so a test can abandon it mid-flight.
    if "SLOW" in text:
        time.sleep(120)
    if "NAP" in text:
        time.sleep(3)
    # VERIFY makes the child hand its work to the debugger and wait for the answer, so it sits silent
    # behind a delegate of its own, as a real agent does while its verifier runs.
    # VERIFYHANG makes that verifier hang instead, so a test can take the developer away while it waits.
    if "VERIFY" in text:
        wait = "SLOW" if "VERIFYHANG" in text else "NAP"
        call("verify_with_debugger", {"changes_summary": wait + " NOWRITE check the greeting"})
    # NOWRITE leaves the worktree alone, as a read-only agent must.
    if "NOWRITE" not in text:
        # WRITE=<text> makes the child append <text> instead, so parallel children can conflict.
        write = re.search(r"WRITE=(\S+)", text)
        line = write.group(1) if write else "greeting: hello, world"
        with open("README.md", "a") as handle:
            handle.write("\n" + line + "\n")
    # ECHO_PROMPT makes the child report the prompt it was given, so a test can read what a retry was told.
    summary = "PROMPT<<" + text + ">>" if "ECHO_PROMPT" in text else "Added greeting line to README.md"
    call("report_task_result", {"status": "completed", "summary": summary})
    print(json.dumps({"type": "result", "subtype": "success", "result": "Added greeting line to README.md"}))
    sys.exit(0)

prompt = argv[0]
match = re.search(r"DELEGATE=(\d+)", prompt)
count = int(match.group(1)) if match else 1
tools = rpc("tools/list")["result"]["tools"]
if "Resuming an interrupted run" in prompt:
    # A resumed root: it records what it was told, then tries the finished task again and the next one.
    again = call("delegate_to_senior-dev", {"task": "Add a greeting line to README.md", "acceptance_criteria": "README contains greeting", "task_id": "a"})
    upnext = call("delegate_to_senior-dev", {"task": "Greet again WRITE=second-line", "acceptance_criteria": "README contains greeting", "task_id": "b"})
    with open("resumed-log.json", "w") as handle:
        json.dump({"prompt": prompt, "results": [again, upnext]}, handle)
    sys.exit(0)
if "PLAN_STOP" in prompt:
    # Plans a and b, finishes a, then starts b with an agent that never ends, so the run can be stopped under it.
    call("plan_tasks", {"tasks": [
        {"id": "a", "title": "Add a greeting"},
        {"id": "b", "title": "Greet again", "depends_on": ["a"]}]})
    first = call("delegate_to_senior-dev", {"task": "Add a greeting line to README.md", "acceptance_criteria": "README contains greeting", "task_id": "a"})
    with open("phase-one.json", "w") as handle:
        json.dump({"results": [first]}, handle)
    call("delegate_to_senior-dev", {"task": "Greet again SLOW", "acceptance_criteria": "README contains greeting", "task_id": "b"})
    sys.exit(0)
if "PLAN" in prompt:
    planned = call("plan_tasks", {"tasks": [
        {"id": "a", "title": "Add a greeting"},
        {"id": "b", "title": "Greet again", "depends_on": ["a"]}]})
    results = [planned]
    for task_id, text in [("b", "again"), ("a", "Add a greeting line to README.md"), ("b", "again")]:
        results.append(call("delegate_to_senior-dev", {"task": text, "acceptance_criteria": "README contains greeting", "task_id": task_id}))
    with open("orchestrator-log.json", "w") as handle:
        json.dump({"tools": [tool["name"] for tool in tools], "results": results}, handle)
    sys.exit(0)
parallel = re.search(r"PARALLEL=(\d+)", prompt)
if parallel:
    import threading
    waiting = {}
    def pump():
        for line in bridge.stdout:
            message = json.loads(line)
            slot = waiting.get(message.get("id"))
            if slot:
                slot["reply"] = message
                slot["done"].set()
    threading.Thread(target=pump, daemon=True).start()
    slots = []
    for _ in range(int(parallel.group(1))):
        counter[0] += 1
        slot = {"done": threading.Event(), "reply": None}
        waiting[counter[0]] = slot
        request = {"jsonrpc": "2.0", "id": counter[0], "method": "tools/call", "params": {
            "name": "delegate_to_senior-dev",
            "arguments": {"task": f"Add a greeting line to README.md NAP WRITE=line-{len(slots)}", "acceptance_criteria": "README contains greeting"}}}
        bridge.stdin.write(json.dumps(request) + "\n")
        bridge.stdin.flush()
        slots.append(slot)
    for slot in slots:
        slot["done"].wait(60)
    with open("orchestrator-log.json", "w") as handle:
        json.dump({"tools": [tool["name"] for tool in tools],
                   "results": [(slot["reply"] or {}).get("result") for slot in slots]}, handle)
    sys.exit(0)
results = []
task_id = re.search(r"TASK_ID=(\S+)", prompt)
for index in range(count):
    task = "Add a greeting line to README.md" if index == 0 else "again"
    if "SLOW" in prompt:
        task += " SLOW"
    if "VERIFY" in prompt:
        task += " VERIFY"
    if "VERIFYHANG" in prompt:
        task += " VERIFYHANG"
    if "ECHO_PROMPT" in prompt:
        task += " ECHO_PROMPT"
    arguments = {"task": task, "acceptance_criteria": "README contains greeting"}
    # NOTASK leaves the task out of the first call, which the router must refuse without charging it.
    if "NOTASK" in prompt and index == 0:
        del arguments["task"]
    if task_id:
        arguments["task_id"] = task_id.group(1)
    results.append(call("delegate_to_senior-dev", arguments))
with open("orchestrator-log.json", "w") as handle:
    json.dump({"tools": [tool["name"] for tool in tools], "results": results}, handle)
sys.exit(0)
"#;

#[derive(Default)]
struct RecordingSink {
    events: Mutex<Vec<(String, Value)>>,
}

impl RecordingSink {
    /// Whether `node_id` reached `status` within one specific run. Scoping by run id keeps
    /// one scenario's events from satisfying another scenario's wait.
    fn saw_status(&self, run_id: &str, node_id: &str, status: &str) -> bool {
        let wanted = format!("node-status://{node_id}");
        self.events.lock().unwrap().iter().any(|(name, payload)| {
            *name == wanted && payload["runId"] == run_id && payload["status"] == status
        })
    }
}

impl RecordingSink {
    /// The last PTY session id announced for `node_id` in `run_id`.
    fn session_of(&self, run_id: &str, node_id: &str) -> Option<String> {
        let wanted = format!("node-status://{node_id}");
        self.events
            .lock()
            .unwrap()
            .iter()
            .rev()
            .filter(|(name, payload)| *name == wanted && payload["runId"] == run_id)
            .find_map(|(_, payload)| payload["sessionId"].as_str().map(str::to_string))
    }

    /// The most recent status published for `node_id` in `run_id`.
    fn last_status(&self, run_id: &str, node_id: &str) -> Option<String> {
        let wanted = format!("node-status://{node_id}");
        self.events
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(name, payload)| *name == wanted && payload["runId"] == run_id)
            .and_then(|(_, payload)| payload["status"].as_str().map(str::to_string))
    }
}

impl EventSink for RecordingSink {
    fn emit(&self, event: &str, payload: Value) {
        self.events.lock().unwrap().push((event.to_string(), payload));
    }
}

struct Harness {
    router: Arc<Router>,
    sink: Arc<RecordingSink>,
    db: Arc<StateDb>,
    pty: Arc<PtyManager>,
}

/// `build_harness` points the process's `CONDURENCE_CLAUDE_BIN` at its own fake CLI, and a test
/// removes that file when it ends. Tests that build a harness therefore run one at a time, so no
/// test's child is started with another test's binary.
static HARNESS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn build_harness(db: Arc<StateDb>, provider: &Path) -> Harness {
    std::env::set_var("CONDURENCE_CLAUDE_BIN", provider);
    let sink = Arc::new(RecordingSink::default());
    let events: Arc<dyn EventSink> = sink.clone();
    let pty = Arc::new(PtyManager::new(events.clone()));
    let locks = Arc::new(RepoLocks::default());
    let (listener, port) = server::bind_loopback().unwrap();
    // The real binary serves --mcp-bridge, exactly as it does for an installed app.
    let bridge_exe = PathBuf::from(env!("CARGO_BIN_EXE_Condurence"));
    let router = Arc::new(Router::new(events, db.clone(), pty.clone(), locks, port, bridge_exe));
    server::serve(listener, router.clone()).unwrap();
    Harness { router, sink, db, pty }
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git").current_dir(dir).args(args).status().unwrap();
    assert!(status.success(), "git {args:?} failed");
}

fn make_repo(parent: &Path, name: &str) -> PathBuf {
    let repo = parent.join(name);
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    git(&repo, &["config", "user.name", "Condurence Test"]);
    std::fs::write(repo.join("README.md"), "# demo\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    repo
}

/// Root `ceo` delegates to `senior-dev` (isolated) over one edge.
fn two_node_graph(max_retries: u32, requires_approval: bool) -> OrchestrationGraph {
    let mut graph = default_graph();
    graph.nodes.retain(|node| node.id == "ceo" || node.id == "senior-dev");
    graph.edges.retain(|edge| edge.id == EDGE_ID);
    let edge = &mut graph.edges[0];
    edge.data.relation_type = RelationType::DelegatesTo;
    edge.data.max_retries = max_retries;
    edge.data.requires_approval = requires_approval;
    graph
}

async fn wait_for(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    condition()
}

/// Parses one MCP tool result into `(isError, parsed JSON text when available, raw text)`.
fn tool_result(result: &Value) -> (bool, Value, String) {
    let is_error = result["isError"].as_bool().unwrap_or(false);
    let text = result["content"][0]["text"].as_str().unwrap_or_default().to_string();
    let parsed = serde_json::from_str(&text).unwrap_or(Value::Null);
    (is_error, parsed, text)
}

struct ScenarioOutcome {
    run_id: String,
    log: Value,
    repo: PathBuf,
}

#[allow(clippy::too_many_arguments)]
async fn run_scenario(
    harness: &Harness,
    base: &Path,
    name: &str,
    goal: &str,
    max_retries: u32,
    requires_approval: bool,
    approve: Option<bool>,
    gates: Option<&str>,
) -> ScenarioOutcome {
    let repo = make_repo(base, name);
    if let Some(text) = gates {
        std::fs::create_dir_all(repo.join(".orchestrator")).unwrap();
        std::fs::write(repo.join(".orchestrator").join("gates.json"), text).unwrap();
    }
    let run_id = harness
        .router
        .start_run(repo.clone(), two_node_graph(max_retries, requires_approval), "ceo".into(), goal.into(), false)
        .await
        .expect("run should start");

    if let Some(decision) = approve {
        let sink = harness.sink.clone();
        let scoped_run = run_id.clone();
        let waiting = wait_for(Duration::from_secs(30), move || {
            sink.saw_status(&scoped_run, "senior-dev", "waiting_approval")
        })
        .await;
        assert!(waiting, "senior-dev should pause on the approval gate");
        harness
            .router
            .resolve_approval(&run_id, EDGE_ID, decision)
            .expect("approval should resolve");
    }

    let log = read_root_log(&repo, &format!("root orchestrator ({name})")).await;

    // The root exits once it has written its log, and that exit is what finishes the run. Wait
    // for the record before stopping, so the stop does not overwrite it.
    let db = harness.db.clone();
    let scoped = run_id.clone();
    let repo_key = repo.to_string_lossy().into_owned();
    let recorded_finished = wait_for(Duration::from_secs(10), move || {
        db.list_runs(&repo_key, 50)
            .unwrap()
            .iter()
            .any(|run| run.id == scoped && run.status == "finished")
    })
    .await;
    assert!(recorded_finished, "the run should be recorded as finished once its root exits ({name})");

    // The root's exit already took the run out of the active set. Stopping it is a harmless no-op
    // that keeps the recorded outcome and refuses the run's token.
    harness.router.stop_run(&run_id).await.expect("stop should succeed");
    let repo_key = repo.to_string_lossy().into_owned();
    let recorded = harness.db.list_runs(&repo_key, 50).unwrap();
    assert!(
        recorded.iter().any(|run| run.id == run_id && run.status == "finished"),
        "stopping a finished run must not overwrite its status ({name})"
    );
    ScenarioOutcome { run_id, log, repo }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn orchestration_end_to_end() {
    let _serial = HARNESS.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let provider = tmp.path().join("claude");
    std::fs::write(&provider, FAKE_PROVIDER).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&provider, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let harness = build_harness(db.clone(), &provider);
    let base = tmp.path();

    // Scenario 1: delegate, child reports, then the second attempt hits the maxRetries=1 budget.
    let outcome = run_scenario(&harness, base, "budget", "DELEGATE=2 add a greeting", 1, false, None, None).await;
    let tools = outcome.log["tools"].as_array().unwrap();
    assert!(tools.contains(&json!("delegate_to_senior-dev")), "{tools:?}");
    assert!(tools.contains(&json!("plan_tasks")), "the orchestrator plans: {tools:?}");
    assert!(!tools.contains(&json!("report_task_result")), "root must not see report_task_result");

    let (first_error, first, first_text) = tool_result(&outcome.log["results"][0]);
    assert!(!first_error, "first delegation failed: {first_text}");
    assert_eq!(first["node"], "senior-dev");
    assert_eq!(first["status"], "completed");
    assert_eq!(first["exitCode"], 0);
    assert_eq!(first["summary"], "Added greeting line to README.md");
    assert!(first["diffStat"].as_str().unwrap().contains("README.md"));

    // The child ran in a helper worktree inside the run's own folder, not as a workspace of its own.
    // Git reports canonical paths (/private/var on macOS), so compare canonical forms.
    let child_worktree = PathBuf::from(first["worktree"].as_str().unwrap());
    let canonical_repo = outcome.repo.canonicalize().unwrap();
    let run_folder = canonical_repo.join(".worktrees").join(".runs").join(&outcome.run_id);
    assert!(child_worktree.starts_with(&run_folder), "{}", child_worktree.display());

    // Once the run finished, its accepted work landed in the checkout it was started from, and its
    // helper worktrees and their branches are gone.
    let readme = outcome.repo.join("README.md");
    let landed = wait_for(Duration::from_secs(10), {
        let readme = readme.clone();
        let run_folder = run_folder.clone();
        move || std::fs::read_to_string(&readme).unwrap().contains("greeting") && !run_folder.exists()
    })
    .await;
    assert!(landed, "the run's work should land in the user's checkout and its helpers be removed");
    let visible = condurence_lib::workspaces::visible_worktrees(&outcome.repo).await.unwrap();
    assert_eq!(visible.len(), 1, "only the user's checkout is listed: {visible:?}");
    let listed = std::process::Command::new("git")
        .args(["worktree", "list", "--porcelain"])
        .current_dir(&outcome.repo)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&listed.stdout).matches("worktree ").count(), 1, "helpers are removed from git");
    let branches = std::process::Command::new("git")
        .args(["for-each-ref", "--format=%(refname:short)", "refs/heads/"])
        .current_dir(&outcome.repo)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&branches.stdout).lines().count(), 1, "helper branches are deleted");

    let (second_error, _, second_text) = tool_result(&outcome.log["results"][1]);
    assert!(second_error, "second attempt should be refused");
    assert!(second_text.contains("maxRetries"), "unexpected refusal: {second_text}");

    assert!(harness.sink.saw_status(&outcome.run_id, "senior-dev", "running"));
    assert!(harness.sink.saw_status(&outcome.run_id, "senior-dev", "idle"));
    let events = db.list_events(&outcome.run_id, 1000).unwrap();
    assert!(events.iter().any(|e| e.kind == "mcp_call"), "tool calls should be journaled");

    // The handoff is journaled with what was asked and what came back. The refused second attempt
    // never ran, so it has no handoff.
    let handoffs: Vec<_> = events.iter().filter(|e| e.kind == "handoff").collect();
    assert_eq!(handoffs.len(), 1, "only the attempt that ran is a handoff");
    let handoff = &handoffs[0].payload;
    assert_eq!(handoffs[0].node_id.as_deref(), Some("senior-dev"));
    assert_eq!(handoff["from"], "ceo");
    assert_eq!(handoff["to"], "senior-dev");
    assert_eq!(handoff["status"], "completed");
    assert!(handoff["prompt"].as_str().unwrap().contains("Add a greeting line to README.md"), "{handoff}");
    assert_eq!(handoff["summary"], "Added greeting line to README.md");
    assert!(handoff["diffStat"].as_str().unwrap().contains("README.md"));

    // Scenario 2: approval gate, approved by the operator.
    let approved = run_scenario(&harness, base, "approve", "DELEGATE=1 add a greeting", 3, true, Some(true), None).await;
    let (error, parsed, text) = tool_result(&approved.log["results"][0]);
    assert!(!error, "approved delegation failed: {text}");
    assert_eq!(parsed["status"], "completed");

    // Scenario 3: approval gate, rejected by the operator. No child is ever provisioned.
    let rejected = run_scenario(&harness, base, "reject", "DELEGATE=1 add a greeting", 3, true, Some(false), None).await;
    let (error, _, text) = tool_result(&rejected.log["results"][0]);
    assert!(error, "rejected delegation must surface as a tool error");
    assert!(text.contains("rejected"), "unexpected message: {text}");
    let worktrees = rejected.repo.join(".worktrees");
    let provisioned = worktrees.exists() && std::fs::read_dir(&worktrees).unwrap().count() > 0;
    assert!(!provisioned, "a rejected handoff must not create a worktree");

    // The gate was surfaced to the UI before the operator decided.
    assert!(harness.sink.saw_status(&approved.run_id, "senior-dev", "waiting_approval"));

    // Scenario 4: the root dies while a delegation is pending. Nobody is left to read the result,
    // so the child must not keep running (and spending tokens), and its card must not stay "running".
    let repo = make_repo(base, "abandon");
    let run_id = harness
        .router
        .start_run(repo.clone(), two_node_graph(3, false), "ceo".into(), "DELEGATE=1 SLOW add a greeting".into(), false)
        .await
        .expect("run should start");
    let sink = harness.sink.clone();
    let scoped = run_id.clone();
    assert!(
        wait_for(Duration::from_secs(30), move || sink.saw_status(&scoped, "senior-dev", "running")).await,
        "the slow child should start"
    );
    let child_session = harness.sink.session_of(&run_id, "senior-dev").expect("the child announces its session");
    let root_session = harness.sink.session_of(&run_id, "ceo").expect("the root announces its session");
    assert!(harness.pty.get(&child_session).unwrap().is_running());

    // Both live agents have recorded who they are, which is what lets a launch after a crash
    // find and stop them. The start time must be the one the OS reports for that pid.
    let db_check = db.clone();
    let identified = wait_for(Duration::from_secs(5), move || {
        let live = db_check.unfinished_pty_sessions(i64::MAX).unwrap();
        live.len() >= 2 && live.iter().all(|row| row.pid.is_some() && row.started.is_some())
    })
    .await;
    assert!(identified, "running agents did not record their process identity");
    for row in db.unfinished_pty_sessions(i64::MAX).unwrap() {
        let current = condurence_lib::pty::process_group::process_identity(row.pid.unwrap());
        assert_eq!(current, row.started, "recorded identity must match the live process");
    }

    let pty = harness.pty.clone();
    tokio::task::spawn_blocking(move || pty.terminate(&root_session)).await.unwrap();

    let pty = harness.pty.clone();
    let child = child_session.clone();
    let stopped = wait_for(Duration::from_secs(20), move || !pty.get(&child).unwrap().is_running()).await;
    assert!(stopped, "the child kept running after its caller died");
    let sink = harness.sink.clone();
    let scoped = run_id.clone();
    let settled = wait_for(Duration::from_secs(10), move || sink.last_status(&scoped, "senior-dev").as_deref() != Some("running")).await;
    assert!(settled, "the abandoned child's card is stuck on running");
    let _ = harness.router.stop_run(&run_id).await;

    // Scenario 5: two delegations issued in one turn run side by side, each in its own worktree.
    // The bridge must not serialise them, and concurrent worktree creation must not collide.
    let parallel = run_scenario(&harness, base, "parallel", "PARALLEL=2 add a greeting", 3, false, None, None).await;
    let results = parallel.log["results"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    let mut worktrees = Vec::new();
    let mut landed = 0;
    for result in results {
        let (error, parsed, text) = tool_result(result);
        assert!(!error, "a parallel delegation failed: {text}");
        // Both children change the end of README.md from the same starting point. The first one
        // lands on the integration branch, and the second conflicts with it. The merge queue reports
        // that as a failed attempt rather than mixing the two edits silently.
        match parsed["merge"]["state"].as_str() {
            Some("merged") => {
                assert_eq!(parsed["status"], "completed", "{text}");
                landed += 1;
            }
            Some("conflict") => assert_eq!(parsed["status"], "failed", "{text}"),
            other => panic!("unexpected merge state {other:?}: {text}"),
        }
        worktrees.push(parsed["worktree"].as_str().unwrap().to_string());
    }
    assert_eq!(landed, 1, "one of two overlapping edits lands");
    assert_ne!(worktrees[0], worktrees[1], "parallel children must not share a worktree");

    // Every terminal session of the run, the root and both children, has its end recorded.
    let (db_check, run) = (db.clone(), parallel.run_id.clone());
    assert!(
        wait_for(Duration::from_secs(10), move || db_check.open_pty_sessions(&run).unwrap() == 0).await,
        "sessions were left without a recorded end"
    );

    // Both children were started before either finished, so they genuinely overlapped.
    let events = db.list_events(&parallel.run_id, 1000).unwrap();
    let senior: Vec<String> = events
        .iter()
        .filter(|e| e.kind == "status" && e.node_id.as_deref() == Some("senior-dev"))
        .map(|e| e.payload["status"].as_str().unwrap_or_default().to_string())
        .collect();
    let second_start = senior.iter().enumerate().filter(|(_, s)| *s == "running").nth(1).map(|(i, _)| i);
    // The card settles when the last child ends: "idle" when it landed, "error" when it conflicted.
    let first_finish = senior.iter().position(|s| s == "idle" || s == "error");
    assert!(
        matches!((second_start, first_finish), (Some(start), Some(finish)) if start < finish),
        "the children ran one after the other: {senior:?}"
    );
    // The card describes the node, so it settles once, when the last child ends, instead of
    // reading idle while one of them is still working.
    // (Stopping the run afterwards resets every card, so only the transitions before that count.)
    assert_eq!(senior[..2], ["running", "running"], "the card settled early: {senior:?}");
    assert!(matches!(senior[2].as_str(), "idle" | "error"), "the card never settled: {senior:?}");
}

/// Gates and per-task budgets through the real router. A failing gate overrides the child's
/// "completed" report. The same failure twice stalls a named task. A named task whose work passed
/// its gates cannot be retried under its id.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gates_and_task_budgets_end_to_end() {
    let _serial = HARNESS.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let provider = tmp.path().join("claude");
    std::fs::write(&provider, FAKE_PROVIDER).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&provider, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let harness = build_harness(db.clone(), &provider);
    let base = tmp.path();

    // The gate fails identically each time. The child says "completed" every time, and the
    // gate's exit code overrides it. The second identical failure stalls the named task, and the
    // third attempt is refused without starting an agent.
    let failing = r#"{"gates":[{"id":"check","command":"echo 'expected a farewell'; exit 1"}]}"#;
    let stalled = run_scenario(&harness, base, "stall", "DELEGATE=3 TASK_ID=login add a greeting", 5, false, None, Some(failing)).await;
    let results: Vec<(bool, Value, String)> = stalled.log["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(tool_result)
        .collect();
    assert_eq!(results.len(), 3, "{:?}", stalled.log);
    let (first_error, first, first_text) = &results[0];
    assert!(!first_error, "{first_text}");
    assert_eq!(first["status"], "failed", "a failing gate must override the report: {first_text}");
    assert_eq!(first["gates"][0]["id"], "check");
    assert_eq!(first["gates"][0]["passed"], false);
    assert_eq!(first["taskState"], "open");
    assert_eq!(first["task"], "login");
    assert_eq!(first["remaining"], 4);
    assert!(first["summary"].as_str().unwrap().contains("gate 'check' failed"), "{first_text}");
    let (second_error, second, second_text) = &results[1];
    assert!(!second_error, "{second_text}");
    assert_eq!(second["attempt"], 2);
    assert_eq!(second["taskState"], "stalled", "the same failure twice must stall the task");
    let (third_error, _, third_text) = &results[2];
    assert!(third_error, "a stalled task must be refused: {third_text}");
    assert!(third_text.contains("stalled"), "unexpected refusal: {third_text}");

    let events = db.list_events(&stalled.run_id, 1000).unwrap();
    let gate_events: Vec<_> = events.iter().filter(|e| e.kind == "gate").collect();
    assert_eq!(gate_events.len(), 2, "each attempt's gate run is journaled");
    assert!(gate_events.iter().all(|e| e.payload["passed"] == false));
    let handoffs: Vec<_> = events.iter().filter(|e| e.kind == "handoff").collect();
    assert_eq!(handoffs.len(), 2, "only the two attempts that ran are handoffs");
    assert_eq!(handoffs[1].payload["status"], "failed");

    // Gates that pass let the named task close. Retrying it under the same id is refused.
    let passing = r#"{"gates":[{"id":"check","command":"true"}]}"#;
    let accepted = run_scenario(&harness, base, "accept", "DELEGATE=2 TASK_ID=signup add a greeting", 5, false, None, Some(passing)).await;
    let results: Vec<(bool, Value, String)> = accepted.log["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(tool_result)
        .collect();
    assert_eq!(results.len(), 2, "{:?}", accepted.log);
    let (passed_error, passed, passed_text) = &results[0];
    assert!(!passed_error, "{passed_text}");
    assert_eq!(passed["status"], "completed");
    assert_eq!(passed["gates"][0]["passed"], true);
    assert_eq!(passed["taskState"], "accepted");
    let (refused_error, _, refused_text) = &results[1];
    assert!(refused_error, "a closed task must not be retried: {refused_text}");
    assert!(refused_text.contains("already accepted"), "unexpected refusal: {refused_text}");
}


/// A read-only delegate that changes its worktree fails, whatever it reports. The fake child
/// writes README.md and then says "completed", so the check is the only thing that catches it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn read_only_agents_cannot_change_their_worktree() {
    let _serial = HARNESS.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let provider = tmp.path().join("claude");
    std::fs::write(&provider, FAKE_PROVIDER).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&provider, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let harness = build_harness(db.clone(), &provider);

    let repo = make_repo(tmp.path(), "readonly");
    let mut graph = two_node_graph(3, false);
    for node in graph.nodes.iter_mut().filter(|node| node.id == "senior-dev") {
        node.data.access = AccessLevel::ReadOnly;
    }
    let run_id = harness
        .router
        .start_run(repo.clone(), graph, "ceo".into(), "DELEGATE=1 add a greeting".into(), false)
        .await
        .expect("run should start");

    let log = read_root_log(&repo, "root").await;
    let (error, parsed, text) = tool_result(&log["results"][0]);
    assert!(!error, "{text}");
    assert_eq!(parsed["status"], "failed", "a read-only change must fail the attempt: {text}");
    assert!(text.contains("read-only"), "the caller must be told why: {text}");

    let events = db.list_events(&run_id, 1000).unwrap();
    let handoff = events.iter().find(|e| e.kind == "handoff").expect("the attempt is journaled");
    assert_eq!(handoff.payload["status"], "failed");
}

/// A planned run: the orchestrator plans two tasks where `b` depends on `a`. It tries `b` first,
/// which the router refuses, then `a`, then `b` again, which now runs. The journal records the plan
/// and every transition, so the run can be read back task by task.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn planned_tasks_wait_for_their_dependencies() {
    let _serial = HARNESS.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let provider = tmp.path().join("claude");
    std::fs::write(&provider, FAKE_PROVIDER).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&provider, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let harness = build_harness(db.clone(), &provider);

    let repo = make_repo(tmp.path(), "planned");
    let run_id = harness
        .router
        .start_run(repo.clone(), two_node_graph(3, false), "ceo".into(), "PLAN add a greeting".into(), false)
        .await
        .expect("run should start");

    let log = read_root_log(&repo, "root").await;
    let results: Vec<(bool, Value, String)> = log["results"].as_array().unwrap().iter().map(tool_result).collect();
    assert_eq!(results.len(), 4, "{:?}", log);

    let (planned_error, _, planned_text) = &results[0];
    assert!(!planned_error, "{planned_text}");

    let (early_error, _, early_text) = &results[1];
    assert!(early_error, "b must wait for a: {early_text}");
    assert!(early_text.contains("waits for a"), "unexpected refusal: {early_text}");

    let (first_error, first, first_text) = &results[2];
    assert!(!first_error, "{first_text}");
    assert_eq!(first["task"], "a");
    assert_eq!(first["taskState"], "accepted");

    let (later_error, later, later_text) = &results[3];
    assert!(!later_error, "b may run once a is accepted: {later_text}");
    assert_eq!(later["status"], "completed");

    let events = db.list_events(&run_id, 1000).unwrap();
    let plan = events.iter().find(|e| e.kind == "plan").expect("the plan is journaled");
    assert_eq!(plan.payload["tasks"].as_array().unwrap().len(), 2);
    let refused: Vec<_> = events
        .iter()
        .filter(|e| e.kind == "task" && e.payload["state"] == "refused")
        .collect();
    assert_eq!(refused.len(), 1, "exactly the early attempt is refused");
    assert_eq!(refused[0].payload["taskId"], "b");
    assert!(refused[0].payload["reason"].as_str().unwrap().contains("waits for a"));
    let accepted_a = events
        .iter()
        .any(|e| e.kind == "task" && e.payload["taskId"] == "a" && e.payload["state"] == "accepted");
    assert!(accepted_a, "a's acceptance is journaled as a task event");
}

/// Runs `goal` through `graph` from `repo` and returns the run id and the tool results the root got.
async fn delegate_through(
    harness: &Harness,
    repo: &Path,
    graph: OrchestrationGraph,
    goal: &str,
) -> (String, Vec<(bool, Value, String)>) {
    let run_id = harness
        .router
        .start_run(repo.to_path_buf(), graph, "ceo".into(), goal.into(), false)
        .await
        .expect("run should start");
    let log = read_root_log(repo, "root").await;
    let results = log["results"].as_array().unwrap().iter().map(tool_result).collect();
    (run_id, results)
}

/// Waits for the root's log and reads it. The fake CLI creates the file empty and writes the JSON when
/// it closes it, so the file existing is not enough: this waits until the log parses.
async fn read_root_log(repo: &Path, label: &str) -> Value {
    let log_path = repo.join("orchestrator-log.json");
    let mut log = None;
    let finished = wait_for(Duration::from_secs(60), || {
        log = std::fs::read_to_string(&log_path).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok());
        log.is_some()
    })
    .await;
    assert!(finished, "{label} never finished");
    log.unwrap()
}

fn git_show(repo: &Path, spec: &str) -> String {
    let output = Command::new("git").current_dir(repo).args(["show", spec]).output().unwrap();
    assert!(output.status.success(), "git show {spec} failed");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Every temporary workspace, a run's integration one included, is on a branch named after a champion.
fn assert_champion_branch(branch: &str) {
    assert!(CHAMPIONS.contains(&branch), "'{branch}' is not a champion name");
}

/// Two isolated agents run one after the other. Each one branches from the integration tip, so the
/// second one starts from the first one's accepted work, and both land on the integration branch.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn isolated_work_lands_on_the_integration_branch_in_turn() {
    let _serial = HARNESS.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let provider = tmp.path().join("claude");
    std::fs::write(&provider, FAKE_PROVIDER).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&provider, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let harness = build_harness(db.clone(), &provider);

    let repo = make_repo(tmp.path(), "merge-sequence");
    let (run_id, results) = delegate_through(&harness, &repo, two_node_graph(3, false), "DELEGATE=2 add a greeting").await;
    assert_eq!(results.len(), 2, "{results:?}");
    for (error, parsed, text) in &results {
        assert!(!error, "{text}");
        assert_eq!(parsed["status"], "completed", "{text}");
        assert_eq!(parsed["merge"]["state"], "merged", "{text}");
    }
    let into = results[1].1["merge"]["into"].as_str().unwrap().to_string();
    assert_champion_branch(&into);
    let landed = git_show(&repo, &format!("{into}:README.md"));
    assert_eq!(landed.matches("greeting: hello, world").count(), 2, "both pieces of work are on the branch: {landed}");

    let events = db.list_events(&run_id, 1000).unwrap();
    let merges: Vec<_> = events.iter().filter(|e| e.kind == "merge").collect();
    assert_eq!(merges.len(), 2, "each isolated attempt is journaled as a merge");
    assert!(merges.iter().all(|e| e.payload["state"] == "merged"));
}

/// Two isolated agents start from the same tip and both change the end of the same file. The first
/// lands. The second conflicts, so its attempt fails with the conflict named, and nothing is left
/// half-merged on the integration branch.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn conflicting_isolated_work_fails_cleanly() {
    let _serial = HARNESS.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let provider = tmp.path().join("claude");
    std::fs::write(&provider, FAKE_PROVIDER).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&provider, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let harness = build_harness(db.clone(), &provider);

    let repo = make_repo(tmp.path(), "merge-conflict");
    let (run_id, results) = delegate_through(&harness, &repo, two_node_graph(3, false), "PARALLEL=2 add a greeting").await;
    assert_eq!(results.len(), 2, "{results:?}");
    let merged: Vec<_> = results.iter().filter(|(_, p, _)| p["merge"]["state"] == "merged").collect();
    let conflicted: Vec<_> = results.iter().filter(|(_, p, _)| p["merge"]["state"] == "conflict").collect();
    assert_eq!(merged.len(), 1, "exactly one of them lands: {results:?}");
    assert_eq!(conflicted.len(), 1, "the other one conflicts: {results:?}");
    let (_, failed, failed_text) = conflicted[0];
    assert_eq!(failed["status"], "failed", "{failed_text}");
    assert!(
        failed["summary"].as_str().unwrap().contains("conflicts with the integration branch"),
        "{failed_text}"
    );

    let events = db.list_events(&run_id, 1000).unwrap();
    assert!(events.iter().any(|e| e.kind == "merge" && e.payload["state"] == "conflict"));
}

/// A shared writer works in its caller's worktree, so a second writer there is refused while the
/// first one runs. The refusal names the busy worktree and does not charge the task's budget.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_writer_in_a_shared_worktree_is_refused() {
    let _serial = HARNESS.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let provider = tmp.path().join("claude");
    std::fs::write(&provider, FAKE_PROVIDER).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&provider, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let harness = build_harness(db.clone(), &provider);

    let repo = make_repo(tmp.path(), "shared-busy");
    let mut graph = two_node_graph(3, false);
    for node in graph.nodes.iter_mut().filter(|node| node.id == "senior-dev") {
        node.data.worktree_mode = WorktreeMode::Shared;
    }
    let (_, results) = delegate_through(&harness, &repo, graph, "PARALLEL=2 add a greeting").await;
    assert_eq!(results.len(), 2, "{results:?}");
    let refused: Vec<_> = results.iter().filter(|(error, _, _)| *error).collect();
    let ran: Vec<_> = results.iter().filter(|(error, _, _)| !*error).collect();
    assert_eq!(refused.len(), 1, "exactly one writer is refused: {results:?}");
    assert_eq!(ran.len(), 1, "exactly one writer runs: {results:?}");
    assert!(refused[0].2.contains("busy"), "{}", refused[0].2);
    assert_eq!(ran[0].1["status"], "completed");
}

/// Writes the stand-in CLI into `dir` as an executable named `claude` and returns its path.
fn install_fake_provider(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let provider = dir.join("claude");
    std::fs::write(&provider, FAKE_PROVIDER).unwrap();
    std::fs::set_permissions(&provider, std::fs::Permissions::from_mode(0o755)).unwrap();
    provider
}

/// The orchestrator delegates to `senior-dev` (isolated), who hands its work to the `debugger` (shared,
/// read-only) over a verification edge. The developer's edge gets `silence_secs` as its silence limit.
fn verifying_graph(silence_secs: u32) -> OrchestrationGraph {
    let mut graph = default_graph();
    graph.edges.retain(|edge| edge.id == EDGE_ID || edge.id == "e-senior-dev-debugger");
    for node in graph.nodes.iter_mut().filter(|node| node.id == "debugger") {
        // The stand-in answers to `claude`, so the verifier must be a Claude node.
        node.data.provider = AgentProvider::Claude;
        node.data.model = String::new();
    }
    for edge in graph.edges.iter_mut().filter(|edge| edge.id == EDGE_ID) {
        edge.data.silence_timeout_secs = silence_secs;
    }
    graph
}

/// An agent that prints nothing for its edge's silence limit is hung. The watchdog stops it and the
/// attempt fails with one fixed signature, so the second silent attempt stalls the task. A hang costs
/// two attempts and is then handed back to the orchestrator, instead of blocking it forever.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_silent_agent_is_stopped_and_a_repeat_stalls_the_task() {
    let _serial = HARNESS.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let provider = install_fake_provider(tmp.path());
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let harness = build_harness(db.clone(), &provider);

    let repo = make_repo(tmp.path(), "silent");
    let mut graph = two_node_graph(5, false);
    graph.edges[0].data.silence_timeout_secs = 2;
    // SLOW makes the stand-in sleep for two minutes without printing or reporting.
    let started = Instant::now();
    let (run_id, results) =
        delegate_through(&harness, &repo, graph, "DELEGATE=3 TASK_ID=hang SLOW add a greeting").await;
    assert!(started.elapsed() < Duration::from_secs(60), "the hung agents were not stopped promptly");
    assert_eq!(results.len(), 3, "{results:?}");

    let (error, first, text) = &results[0];
    assert!(!error, "{text}");
    assert_eq!(first["status"], "failed", "a silent agent is a failed attempt: {text}");
    assert_eq!(first["taskState"], "open", "one hang does not stall the task: {text}");
    assert_eq!(first["remaining"], 4);
    let summary = first["summary"].as_str().unwrap();
    assert!(summary.contains("printed nothing for"), "the caller must be told why: {summary}");
    assert!(summary.contains("not waiting on another agent"), "{summary}");

    let (error, second, text) = &results[1];
    assert!(!error, "{text}");
    assert_eq!(second["attempt"], 2);
    assert_eq!(second["taskState"], "stalled", "the same hang twice must stall the task: {text}");
    let (error, _, text) = &results[2];
    assert!(*error && text.contains("stalled"), "a stalled task is refused: {text}");

    let events = db.list_events(&run_id, 1000).unwrap();
    let stops: Vec<_> = events.iter().filter(|e| e.kind == "watchdog").collect();
    assert_eq!(stops.len(), 2, "each hung attempt is journaled: {stops:?}");
    for stop in &stops {
        assert_eq!(stop.node_id.as_deref(), Some("senior-dev"));
        assert_eq!(stop.payload["action"], "stopped");
        assert_eq!(stop.payload["limitSecs"], 2);
        assert!(stop.payload["quietSecs"].as_u64().unwrap() >= 2, "{}", stop.payload);
    }
    let handoffs: Vec<_> = events.iter().filter(|e| e.kind == "handoff").collect();
    assert_eq!(handoffs.len(), 2, "only the two attempts that ran are handoffs");
    assert!(handoffs.iter().all(|e| e.payload["status"] == "failed"));
    let signatures: Vec<_> = events
        .iter()
        .filter(|e| e.kind == "task" && e.payload["state"] != "running" && e.payload["state"] != "refused")
        .map(|e| e.payload["signature"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(signatures, ["report:watchdog: no output", "report:watchdog: no output"]);

    // The hung process is really gone, and its card shows the failure.
    let session = harness.sink.session_of(&run_id, "senior-dev").expect("the child announced its session");
    assert!(!harness.pty.get(&session).unwrap().is_running(), "the hung agent is still running");
    assert_eq!(harness.sink.last_status(&run_id, "senior-dev").as_deref(), Some("error"));
}

/// A developer that is waiting on its verifier prints nothing either, but it is working. Its limit is
/// 2 seconds and its verifier takes 3, so a watchdog that only watched the terminal would stop it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_agent_waiting_on_its_verifier_is_not_stopped_as_silent() {
    let _serial = HARNESS.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let provider = install_fake_provider(tmp.path());
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let harness = build_harness(db.clone(), &provider);

    let repo = make_repo(tmp.path(), "verifier-wait");
    let (run_id, results) =
        delegate_through(&harness, &repo, verifying_graph(2), "DELEGATE=1 VERIFY add a greeting").await;
    let (error, parsed, text) = &results[0];
    assert!(!error, "{text}");
    assert_eq!(parsed["status"], "completed", "an agent waiting on its verifier is working, not hung: {text}");

    let events = db.list_events(&run_id, 1000).unwrap();
    assert!(
        !events.iter().any(|e| e.kind == "watchdog"),
        "the watchdog stopped an agent that was waiting on a delegate"
    );
    // The verifier really ran, and for longer than the developer's limit, so the developer really sat silent.
    let verified = events.iter().find(|e| e.kind == "handoff" && e.payload["to"] == "debugger").expect("the verifier ran");
    assert_eq!(verified.payload["status"], "completed", "{}", verified.payload);
    let verifier_times: Vec<i64> = events
        .iter()
        .filter(|e| e.kind == "status" && e.node_id.as_deref() == Some("debugger"))
        .filter(|e| matches!(e.payload["status"].as_str(), Some("running") | Some("idle")))
        .map(|e| e.created_ms)
        .collect();
    assert!(verifier_times.len() >= 2, "{verifier_times:?}");
    assert!(
        verifier_times[verifier_times.len() - 1] - verifier_times[0] >= 2500,
        "the verifier finished too fast for this test to mean anything: {verifier_times:?}"
    );
}

/// Breaks worktree provisioning for `repo`: `.worktrees` becomes a file, so no agent can be given a
/// worktree and every launch fails before an agent starts.
fn break_worktree_provisioning(repo: &Path) {
    std::fs::write(repo.join(".worktrees"), "not a directory").unwrap();
}

/// A launch that fails ends as a failed attempt, like an agent that failed: the caller gets a result it
/// can read instead of an opaque error, the same launch problem twice stalls the task, and a planned
/// task goes back to open instead of staying on running with nobody on it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_launch_that_fails_is_settled_like_a_failed_attempt() {
    let _serial = HARNESS.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let provider = install_fake_provider(tmp.path());
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let harness = build_harness(db.clone(), &provider);

    let repo = make_repo(tmp.path(), "launch-fails");
    break_worktree_provisioning(&repo);
    let (run_id, results) =
        delegate_through(&harness, &repo, two_node_graph(5, false), "DELEGATE=3 TASK_ID=setup add a greeting").await;
    assert_eq!(results.len(), 3, "{results:?}");

    let (error, first, text) = &results[0];
    assert!(!error, "a failed launch is a failed attempt, not a tool error: {text}");
    assert_eq!(first["status"], "failed");
    assert_eq!(first["taskState"], "open");
    assert_eq!(first["attempt"], 1);
    assert_eq!(first["remaining"], 4);
    assert!(first["summary"].as_str().unwrap().contains("could not be started"), "{text}");
    assert!(first["sessionId"].is_null() && first["worktree"].is_null(), "nothing ran, so there is no session: {text}");

    let (error, second, text) = &results[1];
    assert!(!error, "{text}");
    assert_eq!(second["taskState"], "stalled", "the same launch problem twice stalls the task: {text}");
    let (error, _, text) = &results[2];
    assert!(*error && text.contains("stalled"), "{text}");

    let events = db.list_events(&run_id, 1000).unwrap();
    let states: Vec<&str> = events
        .iter()
        .filter(|e| e.kind == "task" && e.payload["taskId"] == "setup")
        .map(|e| e.payload["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["running", "open", "running", "stalled", "refused"], "no attempt is left on running");
    let signature = events
        .iter()
        .find(|e| e.kind == "task" && e.payload["state"] == "open")
        .and_then(|e| e.payload["signature"].as_str().map(str::to_string))
        .expect("the failed launch is signed");
    assert!(signature.starts_with("report:launch failed:"), "{signature}");
    let handoffs: Vec<_> = events.iter().filter(|e| e.kind == "handoff").collect();
    assert_eq!(handoffs.len(), 2, "each failed launch is a journaled handoff");
    assert!(handoffs.iter().all(|e| e.payload["status"] == "failed" && e.payload["exitCode"].is_null()));
    assert_eq!(harness.sink.last_status(&run_id, "senior-dev").as_deref(), Some("error"));

    // A planned task whose launch failed is open again, not running.
    let repo = make_repo(tmp.path(), "launch-fails-planned");
    break_worktree_provisioning(&repo);
    let (run_id, _) = delegate_through(&harness, &repo, two_node_graph(3, false), "PLAN add a greeting").await;
    let events = db.list_events(&run_id, 1000).unwrap();
    let a_states: Vec<&str> = events
        .iter()
        .filter(|e| e.kind == "task" && e.payload["taskId"] == "a" && e.payload["state"] != "refused")
        .map(|e| e.payload["state"].as_str().unwrap())
        .collect();
    assert_eq!(a_states, ["running", "open"], "task a must not stay on running after its launch failed");
}

/// A call the router refuses for being malformed never ran, so it must not cost the task an attempt.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_malformed_call_is_refused_without_charging_an_attempt() {
    let _serial = HARNESS.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let provider = install_fake_provider(tmp.path());
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let harness = build_harness(db.clone(), &provider);

    let repo = make_repo(tmp.path(), "malformed");
    // The budget is one attempt. If the malformed call were charged, the proper one would be refused.
    let (run_id, results) =
        delegate_through(&harness, &repo, two_node_graph(1, false), "DELEGATE=2 NOTASK TASK_ID=login add a greeting").await;
    let (error, _, text) = &results[0];
    assert!(*error && text.contains("'task' is required"), "{text}");
    let (error, second, text) = &results[1];
    assert!(!error, "the one attempt in the budget must still be there: {text}");
    assert_eq!(second["attempt"], 1);
    assert_eq!(second["status"], "completed");

    let events = db.list_events(&run_id, 1000).unwrap();
    let running = events.iter().filter(|e| e.kind == "task" && e.payload["state"] == "running").count();
    assert_eq!(running, 1, "only the proper call started an attempt");
}

/// A handoff the operator rejects never ran. Its task goes back to open in the journal, so the plan and
/// the ledger do not show it running, and the reason is on record.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rejected_handoff_returns_its_task_to_open() {
    let _serial = HARNESS.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let provider = install_fake_provider(tmp.path());
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let harness = build_harness(db.clone(), &provider);

    let rejected = run_scenario(&harness, tmp.path(), "rejected-task", "DELEGATE=1 TASK_ID=login add a greeting", 3, true, Some(false), None).await;
    let (error, _, text) = tool_result(&rejected.log["results"][0]);
    assert!(error && text.contains("rejected"), "{text}");

    let events = db.list_events(&rejected.run_id, 1000).unwrap();
    let task_events: Vec<_> = events.iter().filter(|e| e.kind == "task").collect();
    let states: Vec<&str> = task_events.iter().map(|e| e.payload["state"].as_str().unwrap()).collect();
    assert_eq!(states, ["running", "open"], "the rejected task must not be left running");
    assert_eq!(task_events[1].payload["status"], "rejected");
    assert_eq!(task_events[1].payload["reason"], "the operator rejected this handoff");
    assert_eq!(task_events[1].payload["attempt"], 1, "the attempt stays charged");
    assert!(!events.iter().any(|e| e.kind == "handoff"), "nothing ran, so there is no handoff");
}

/// A retry is told what the attempt before it ran into. The first attempt gets the task as asked. The
/// second gets the same task and the failing gate's own words, so it does not walk into the same wall.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_retry_is_told_what_the_previous_attempt_ran_into() {
    let _serial = HARNESS.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let provider = install_fake_provider(tmp.path());
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let harness = build_harness(db.clone(), &provider);

    let failing = r#"{"gates":[{"id":"check","command":"echo 'expected a farewell'; exit 1"}]}"#;
    let retried = run_scenario(
        &harness,
        tmp.path(),
        "retry-evidence",
        "DELEGATE=2 TASK_ID=login ECHO_PROMPT add a greeting",
        5,
        false,
        None,
        Some(failing),
    )
    .await;
    let results: Vec<(bool, Value, String)> = retried.log["results"].as_array().unwrap().iter().map(tool_result).collect();
    assert_eq!(results.len(), 2, "{:?}", retried.log);
    let first = results[0].1["summary"].as_str().unwrap();
    let second = results[1].1["summary"].as_str().unwrap();

    // Each child reported the prompt it was given, ahead of the gate's verdict.
    assert!(first.contains("PROMPT<<## Delegated task"), "{first}");
    assert!(!first.contains("previous attempt"), "the first attempt has no history to be told: {first}");

    assert!(second.contains("## The previous attempt on this task failed"), "the retry was not told: {second}");
    assert!(second.contains("This is attempt 2 of 5"), "{second}");
    assert!(second.contains("> Attempt 1 failed: Gate 'check' failed"), "{second}");
    assert!(second.contains("> expected a farewell"), "the gate's own output must reach the retry: {second}");
    assert!(second.contains("Add a greeting line to README.md") || second.contains("again"), "the task itself is still there: {second}");

    // What a retry was told is part of its journaled handoff, so the run can be read back afterwards.
    let events = db.list_events(&retried.run_id, 1000).unwrap();
    let handoffs: Vec<_> = events.iter().filter(|e| e.kind == "handoff").collect();
    assert_eq!(handoffs.len(), 2);
    assert!(!handoffs[0].payload["prompt"].as_str().unwrap().contains("previous attempt"));
    assert!(handoffs[1].payload["prompt"].as_str().unwrap().contains("expected a farewell"));
}

/// Two live runs of one workspace would edit the same files with two orchestrators, so the second is refused
/// while the first is active, and allowed again once it has been stopped.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_live_run_in_the_same_workspace_is_refused() {
    let _serial = HARNESS.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let provider = install_fake_provider(tmp.path());
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let harness = build_harness(db.clone(), &provider);
    let repo = make_repo(tmp.path(), "duplicate");

    let first = harness
        .router
        .start_run(repo.clone(), two_node_graph(3, false), "ceo".into(), "DELEGATE=1 SLOW add a greeting".into(), false)
        .await
        .expect("the first run starts");
    let second = harness
        .router
        .start_run(repo.clone(), two_node_graph(3, false), "ceo".into(), "DELEGATE=1 SLOW add a greeting".into(), false)
        .await;
    let message = second.unwrap_err().to_string();
    assert!(message.contains("already active") && message.contains(&first), "{message}");

    harness.router.stop_run(&first).await.expect("stop should succeed");
    let third = harness
        .router
        .start_run(repo.clone(), two_node_graph(3, false), "ceo".into(), "DELEGATE=1 SLOW add a greeting".into(), false)
        .await
        .expect("a new run may start once the first is stopped");
    harness.router.stop_run(&third).await.expect("stop should succeed");
}

/// The claim on a workspace is taken atomically, so two starts at the same moment cannot both succeed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_simultaneous_starts_in_one_workspace_admit_only_one() {
    let _serial = HARNESS.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let provider = install_fake_provider(tmp.path());
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let harness = build_harness(db.clone(), &provider);
    let repo = make_repo(tmp.path(), "race");
    let start = || harness.router.start_run(repo.clone(), two_node_graph(3, false), "ceo".into(), "DELEGATE=1 SLOW add a greeting".into(), false);
    let (a, b) = tokio::join!(start(), start());
    assert_eq!(a.is_ok() as u8 + b.is_ok() as u8, 1, "exactly one start wins: {a:?} / {b:?}");
    let winner = a.or(b).unwrap();
    harness.router.stop_run(&winner).await.expect("stop should succeed");
}

/// A run that was stopped can be continued. Task `a` was accepted and task `b` was running when the run
/// was stopped. The new run starts with the same plan, so `a` cannot be done again. `b`'s cut-off attempt
/// is given back, so `b` starts at attempt 1. The new root is told what was done, and its isolated agents
/// start from the work `a` landed on the earlier run's integration branch.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stopped_run_resumes_with_its_plan_its_budgets_and_its_accepted_work() {
    let _serial = HARNESS.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let provider = install_fake_provider(tmp.path());
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let harness = build_harness(db.clone(), &provider);

    let repo = make_repo(tmp.path(), "resume");
    let first_run = harness
        .router
        .start_run(repo.clone(), two_node_graph(3, false), "ceo".into(), "PLAN_STOP add a greeting".into(), false)
        .await
        .expect("run should start");

    // Task a is accepted, and b's agent is running when the run is stopped.
    let phase_one = repo.join("phase-one.json");
    assert!(wait_for(Duration::from_secs(60), || phase_one.exists()).await, "task a never finished");
    let (db_check, run) = (db.clone(), first_run.clone());
    let b_running = wait_for(Duration::from_secs(30), move || {
        db_check
            .all_events(&run)
            .unwrap()
            .iter()
            .any(|e| e.kind == "task" && e.payload["taskId"] == "b" && e.payload["state"] == "running")
    })
    .await;
    assert!(b_running, "task b should be running when the run is stopped");
    harness.router.stop_run(&first_run).await.expect("stop should succeed");
    assert_eq!(db.run(&first_run).unwrap().unwrap().status, "stopped");

    // Resume it.
    let second_run = harness
        .router
        .resume_run(&first_run, repo.clone(), two_node_graph(3, false), false)
        .await
        .expect("a stopped run can be resumed");
    assert_ne!(second_run, first_run, "a resume is a new run");
    let record = db.run(&second_run).unwrap().unwrap();
    assert_eq!(record.resumed_from.as_deref(), Some(first_run.as_str()));
    assert_eq!(record.goal, "PLAN_STOP add a greeting", "it works on the same goal");
    assert_eq!(db.run(&first_run).unwrap().unwrap().status, "stopped", "the earlier run's record is not rewritten");

    // A run can be continued once, and one that is running cannot be continued at all.
    let again = harness.router.resume_run(&first_run, repo.clone(), two_node_graph(3, false), false).await;
    // The workspace is held by the live resume, so a second one is refused for that, before its record is checked.
    assert!(again.unwrap_err().to_string().contains("already active"));
    let live = harness.router.resume_run(&second_run, repo.clone(), two_node_graph(3, false), false).await;
    assert!(live.unwrap_err().to_string().contains("interrupted or stopped"));

    let resumed_log = repo.join("resumed-log.json");
    assert!(wait_for(Duration::from_secs(60), || resumed_log.exists()).await, "the resumed root never finished");
    let log: Value = serde_json::from_str(&std::fs::read_to_string(&resumed_log).unwrap()).unwrap();

    // The root was told the goal, the plan with each task's state, and that b was cut off.
    let prompt = log["prompt"].as_str().unwrap();
    assert!(prompt.starts_with("# Goal\nPLAN_STOP add a greeting"), "{prompt}");
    assert!(prompt.contains("- a [accepted] Add a greeting · 1 of 3 attempts used"), "{prompt}");
    assert!(prompt.contains("- b [pending] Greet again (after a)\n"), "b's cut-off attempt leaves no count: {prompt}");
    assert!(prompt.contains("- b: an agent was working on it."), "{prompt}");

    // The accepted task cannot be done again, and b starts over at attempt 1 with its whole budget.
    let results: Vec<(bool, Value, String)> = log["results"].as_array().unwrap().iter().map(tool_result).collect();
    let (error, _, text) = &results[0];
    assert!(*error && text.contains("already accepted"), "a was accepted before the stop: {text}");
    let (error, b, text) = &results[1];
    assert!(!error, "b may run now that a is accepted: {text}");
    assert_eq!((b["attempt"].as_u64(), b["remaining"].as_u64()), (Some(1), Some(2)), "{text}");
    assert_eq!(b["status"], "completed");
    assert_eq!(b["taskState"], "accepted");
    assert_eq!(b["merge"]["state"], "merged", "{text}");

    // b started from a's work: the new integration branch holds both pieces.
    let into = b["merge"]["into"].as_str().unwrap();
    assert_champion_branch(into);
    let readme = git_show(&repo, &format!("{into}:README.md"));
    assert!(readme.contains("greeting: hello, world"), "a's accepted work must be carried over: {readme}");
    assert!(readme.contains("second-line"), "{readme}");

    // The new run's journal opens with where it picked up, in the shapes the ledger reads.
    let events = db.all_events(&second_run).unwrap();
    let kinds: Vec<&str> = events.iter().take(3).map(|e| e.kind.as_str()).collect();
    assert_eq!(kinds, ["resume", "plan", "task"], "{:?}", events.iter().take(5).map(|e| &e.kind).collect::<Vec<_>>());
    assert_eq!(events[0].payload["from"], first_run.as_str());
    assert_eq!(events[0].payload["cutOff"], json!(["b"]));
    assert_eq!(events[1].payload["tasks"][0]["state"], "accepted");
    assert_eq!(events[2].payload["restored"], true);
    assert_eq!(events[2].payload["state"], "accepted");
    assert_eq!(events[2].payload["attempt"], 1);
}

/// A run that is not over, never existed, or whose accepted work is gone cannot be resumed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_a_run_that_can_carry_its_work_forward_is_resumed() {
    let _serial = HARNESS.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let provider = install_fake_provider(tmp.path());
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let harness = build_harness(db.clone(), &provider);
    let repo = make_repo(tmp.path(), "resume-refused");

    let missing = harness.router.resume_run("no-such-run", repo.clone(), two_node_graph(3, false), false).await;
    assert!(missing.unwrap_err().to_string().contains("does not exist"));

    // A run that finished on its own is over for good.
    let finished = run_scenario(&harness, tmp.path(), "resume-finished", "DELEGATE=1 add a greeting", 3, false, None, None).await;
    let refused = harness.router.resume_run(&finished.run_id, finished.repo.clone(), two_node_graph(3, false), false).await;
    assert!(refused.unwrap_err().to_string().contains("interrupted or stopped"));

    // A run of another repository cannot be continued from this one.
    db.insert_run("elsewhere", "/some/other/repo", "ceo", "goal", 1).unwrap();
    db.close_interrupted_runs(2).unwrap();
    let other = harness.router.resume_run("elsewhere", repo.clone(), two_node_graph(3, false), false).await;
    assert!(other.unwrap_err().to_string().contains("another repository"));

    // Work that was merged onto a branch that is now gone cannot be carried over, and saying so beats
    // starting a run that quietly lost it.
    db.insert_run("lost-work", &repo.to_string_lossy(), "ceo", "goal", 3).unwrap();
    db.insert_event("lost-work", Some("senior-dev"), "merge", &json!({ "task": "a", "state": "merged", "branch": "x", "into": "oc/lost-wor/integration" }), 4).unwrap();
    db.close_interrupted_runs(5).unwrap();
    let lost = harness.router.resume_run("lost-work", repo.clone(), two_node_graph(3, false), false).await;
    let message = lost.unwrap_err().to_string();
    assert!(message.contains("no longer exists") && message.contains("oc/lost-wor/integration"), "{message}");
    assert!(
        db.list_runs(&repo.to_string_lossy(), 50).unwrap().iter().all(|run| run.resumed_from.is_none()),
        "a refused resume must not leave a run behind"
    );
}

/// A developer that dies while its verifier is running leaves nobody to read the verifier's result. The
/// verifier is stopped, and its attempt is given back: the journal shows its task open again, not running.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_attempt_whose_caller_went_away_is_given_back() {
    let _serial = HARNESS.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let provider = install_fake_provider(tmp.path());
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let harness = build_harness(db.clone(), &provider);

    let repo = make_repo(tmp.path(), "caller-gone");
    let run_id = harness
        .router
        .start_run(repo.clone(), verifying_graph(0), "ceo".into(), "DELEGATE=1 VERIFYHANG add a greeting".into(), false)
        .await
        .expect("run should start");

    let (sink, run) = (harness.sink.clone(), run_id.clone());
    assert!(
        wait_for(Duration::from_secs(30), move || sink.saw_status(&run, "debugger", "running")).await,
        "the verifier should be running"
    );
    let developer = harness.sink.session_of(&run_id, "senior-dev").expect("the developer announced its session");
    let verifier = harness.sink.session_of(&run_id, "debugger").expect("the verifier announced its session");
    assert!(harness.pty.get(&verifier).unwrap().is_running());

    // The developer dies under its pending verification call.
    let pty = harness.pty.clone();
    tokio::task::spawn_blocking(move || pty.terminate(&developer)).await.unwrap();

    let pty = harness.pty.clone();
    let stopped = wait_for(Duration::from_secs(20), move || !pty.get(&verifier).unwrap().is_running()).await;
    assert!(stopped, "the verifier kept running after its caller died");
    let (db_check, run) = (db.clone(), run_id.clone());
    let given_back = wait_for(Duration::from_secs(10), move || {
        db_check.all_events(&run).unwrap().iter().any(|e| {
            e.kind == "task" && e.node_id.as_deref() == Some("debugger") && e.payload["state"] == "open"
        })
    })
    .await;
    assert!(given_back, "the verifier's attempt was never settled");

    let events = db.all_events(&run_id).unwrap();
    let verifier_tasks: Vec<_> = events
        .iter()
        .filter(|e| e.kind == "task" && e.node_id.as_deref() == Some("debugger"))
        .collect();
    let states: Vec<&str> = verifier_tasks.iter().map(|e| e.payload["state"].as_str().unwrap()).collect();
    assert_eq!(states, ["running", "open"], "the attempt must not be left running");
    let open = &verifier_tasks[1].payload;
    assert_eq!(open["status"], "cancelled");
    assert_eq!(open["attempt"], 0, "an attempt nobody read is not charged");
    assert_eq!(open["remaining"], 3);
    let _ = harness.router.stop_run(&run_id).await;
}

/// Stand-in for the `codex`, `agy` and `opencode` CLIs. It does what `FAKE_PROVIDER` does, but it finds its
/// MCP bridge where each real CLI looks for it: the `-c` overrides for Codex, `$HOME/.gemini/config/
/// mcp_config.json` for Antigravity, and the file named by `OPENCODE_CONFIG` for OpenCode. It is installed
/// under the CLI's name, which is how it knows which CLI it stands in for. A missing bridge config makes it
/// fail before it reports anything, so the test times out instead of passing by accident.
const FAKE_CLI: &str = r#"#!/usr/bin/env python3
import json, os, re, subprocess, sys

provider = os.path.basename(sys.argv[0])
argv = sys.argv[1:]
joined = " ".join(argv)

def bridge_command():
    if provider == "codex":
        command, args = None, []
        for index, item in enumerate(argv[:-1]):
            if item != "-c":
                continue
            value = argv[index + 1]
            if value.startswith("mcp_servers.Condurence.command="):
                command = json.loads(value.split("=", 1)[1])
            elif value.startswith("mcp_servers.Condurence.args=["):
                args = json.loads("[" + value.split("=", 1)[1][1:-1] + "]")
        return command, args
    if provider == "agy":
        with open(os.path.join(os.environ["HOME"], ".gemini", "config", "mcp_config.json")) as handle:
            server = json.load(handle)["mcpServers"]["Condurence"]
        return server["command"], server["args"]
    if provider == "opencode":
        with open(os.environ["OPENCODE_CONFIG"]) as handle:
            server = json.load(handle)["mcp"]["Condurence"]
        return server["command"][0], server["command"][1:]
    raise SystemExit("no bridge config for " + provider)

command, bridge_args = bridge_command()
bridge = subprocess.Popen([command] + bridge_args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
counter = [0]

def rpc(method, params=None, notify=False):
    message = {"jsonrpc": "2.0", "method": method, "params": params or {}}
    if not notify:
        counter[0] += 1
        message["id"] = counter[0]
    bridge.stdin.write(json.dumps(message) + "\n")
    bridge.stdin.flush()
    if notify:
        return None
    return json.loads(bridge.stdout.readline())

def call(tool, arguments):
    reply = rpc("tools/call", {"name": tool, "arguments": arguments})
    return reply.get("result", reply.get("error"))

rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "fake-" + provider, "version": "0"}})
rpc("notifications/initialized", notify=True)
tools = rpc("tools/list")["result"]["tools"]

headless = (provider == "codex" and argv[:1] == ["exec"]) or (provider == "agy" and "-p" in argv) or (provider == "opencode" and argv[:1] == ["run"])
if headless:
    with open("README.md", "a") as handle:
        handle.write("\ngreeting: hello, world\n")
    call("report_task_result", {"status": "completed", "summary": "Added greeting line to README.md"})
    sys.exit(0)

count_match = re.search(r"DELEGATE=(\d+)", joined)
count = int(count_match.group(1)) if count_match else 1
task_match = re.search(r"TASK_ID=(\S+)", joined)
results = []
for _ in range(count):
    arguments = {"task": "Add a greeting line to README.md", "acceptance_criteria": "README contains greeting"}
    if task_match:
        arguments["task_id"] = task_match.group(1)
    results.append(call("delegate_to_senior-dev", arguments))
with open("orchestrator-log.json", "w") as handle:
    json.dump({"argv": argv, "tools": [tool["name"] for tool in tools], "results": results}, handle)
sys.exit(0)
"#;

/// Installs the stand-in CLI as `name` in `dir` and points the router at it, through the same
/// `CONDURENCE_<NAME>_BIN` pin a user would set. Returns its path.
fn install_fake_cli(dir: &Path, name: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, FAKE_CLI).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var(format!("CONDURENCE_{}_BIN", name.to_uppercase()), &path);
    path
}

/// One goal run through a stand-in CLI, and what the orchestrator saw of it.
struct Delegation {
    /// The arguments the orchestrator was launched with.
    argv: Vec<String>,
    /// The tools the orchestrator was offered.
    tools: Vec<String>,
    /// Its tool results, as `(isError, parsed result, raw text)`.
    results: Vec<(bool, Value, String)>,
    repo: PathBuf,
    /// Keeps the repository on disk for as long as the checks read it.
    _dir: tempfile::TempDir,
}

/// Runs `goal` where the orchestrator and its developer both use `provider`, through the stand-in CLI
/// installed as `name`. The caller holds `HARNESS`, as every test that starts a run does.
async fn delegate_with(provider: AgentProvider, name: &str, goal: &str) -> Delegation {
    let dir = tempfile::tempdir().unwrap();
    let cli = install_fake_cli(dir.path(), name);
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let harness = build_harness(db, &cli);
    let repo = make_repo(dir.path(), &format!("{name}-ceo"));
    let mut graph = two_node_graph(3, false);
    for node in graph.nodes.iter_mut() {
        node.data.provider = provider;
    }
    let (_, results) = delegate_through(&harness, &repo, graph, goal).await;
    let log: Value = serde_json::from_str(&std::fs::read_to_string(repo.join("orchestrator-log.json")).unwrap()).unwrap();
    let strings = |value: &Value| -> Vec<String> {
        value.as_array().unwrap().iter().map(|item| item.as_str().unwrap().to_string()).collect()
    };
    Delegation {
        argv: strings(&log["argv"]),
        tools: strings(&log["tools"]),
        results,
        repo,
        _dir: dir,
    }
}

/// A Codex orchestrator and developer: the orchestrator reaches the bridge through Codex's `-c` overrides,
/// delegates, and the developer's isolated work lands on the integration branch.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_codex_ceo_delegates_through_the_bridge() {
    let _serial = HARNESS.lock().await;
    let run = delegate_with(AgentProvider::Codex, "codex", "DELEGATE=1 add a greeting").await;
    assert!(run.tools.contains(&"delegate_to_senior-dev".to_string()), "the orchestrator sees its team: {:?}", run.tools);
    assert!(run.tools.contains(&"plan_tasks".to_string()), "{:?}", run.tools);
    let (error, parsed, text) = &run.results[0];
    assert!(!error, "{text}");
    assert_eq!(parsed["status"], "completed", "{text}");
    assert_eq!(parsed["merge"]["state"], "merged", "{text}");
    assert_champion_branch(parsed["merge"]["into"].as_str().unwrap());
    assert_champion_branch(parsed["merge"]["branch"].as_str().unwrap());
    let landed = git_show(&run.repo, &format!("{}:README.md", parsed["merge"]["into"].as_str().unwrap()));
    assert!(landed.contains("greeting: hello, world"), "the developer's work reached the integration branch: {landed}");
}

/// Plan first is chosen when the run starts: the Antigravity root is launched in its own plan mode.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plan_first_starts_an_antigravity_ceo_in_plan_mode() {
    let _serial = HARNESS.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let cli = install_fake_cli(dir.path(), "agy");
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let harness = build_harness(db, &cli);
    let repo = make_repo(dir.path(), "plan-first");
    let mut graph = two_node_graph(3, false);
    for node in graph.nodes.iter_mut() {
        node.data.provider = AgentProvider::Gemini;
    }
    harness
        .router
        .start_run_planned(repo.clone(), graph, "ceo".into(), "DELEGATE=1 add a greeting".into(), false, true)
        .await
        .expect("run should start");
    let log = read_root_log(&repo, "root").await;
    let argv: Vec<String> = log["argv"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_string()).collect();
    assert!(argv.windows(2).any(|pair| pair == ["--mode", "plan"]), "Plan first starts in plan mode: {argv:?}");
}

/// An Antigravity orchestrator: it finds the bridge in its ephemeral HOME. It is launched in its own plan mode
/// (`--mode plan`) only when the run is started with Plan first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_antigravity_ceo_delegates_through_the_bridge_without_plan_mode_by_default() {
    let _serial = HARNESS.lock().await;
    let run = delegate_with(AgentProvider::Gemini, "agy", "DELEGATE=1 add a greeting").await;
    assert!(run.tools.contains(&"delegate_to_senior-dev".to_string()), "the bridge was found in its HOME: {:?}", run.tools);
    assert!(!run.argv.windows(2).any(|pair| pair == ["--mode", "plan"]), "plan mode is opt-in (Plan first): {:?}", run.argv);
    let (error, parsed, text) = &run.results[0];
    assert!(!error, "{text}");
    assert_eq!(parsed["status"], "completed", "{text}");
    assert_eq!(parsed["merge"]["state"], "merged", "{text}");
}

/// An OpenCode orchestrator: the bridge comes from the config file named by `OPENCODE_CONFIG`. OpenCode has
/// no plan mode here, so the orchestrator is not launched in one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_opencode_ceo_delegates_through_the_bridge() {
    let _serial = HARNESS.lock().await;
    let run = delegate_with(AgentProvider::Opencode, "opencode", "DELEGATE=1 add a greeting").await;
    assert!(run.tools.contains(&"delegate_to_senior-dev".to_string()), "{:?}", run.tools);
    assert!(!run.argv.iter().any(|arg| arg == "--mode"), "opencode has no plan mode here: {:?}", run.argv);
    let (error, parsed, text) = &run.results[0];
    assert!(!error, "{text}");
    assert_eq!(parsed["status"], "completed", "{text}");
}

/// One scripted scenario of the eval suite. The fake CLI does what the goal's markers say, so every
/// scenario has a known right answer, and the suite checks the runtime against it.
struct EvalCase {
    name: &'static str,
    goal: &'static str,
    graph: fn() -> OrchestrationGraph,
    gates: Option<&'static str>,
}

const EVAL_PASSING_GATE: &str = r#"{"gates":[{"id":"check","command":"true"}]}"#;
const EVAL_FAILING_GATE: &str = r#"{"gates":[{"id":"check","command":"echo 'expected a farewell'; exit 1"}]}"#;

fn shared_writer_graph() -> OrchestrationGraph {
    let mut graph = two_node_graph(3, false);
    for node in graph.nodes.iter_mut().filter(|node| node.id == "senior-dev") {
        node.data.worktree_mode = WorktreeMode::Shared;
    }
    graph
}

fn read_only_reviewer_graph() -> OrchestrationGraph {
    let mut graph = two_node_graph(3, false);
    for node in graph.nodes.iter_mut().filter(|node| node.id == "senior-dev") {
        node.data.access = AccessLevel::ReadOnly;
    }
    graph
}

fn eval_cases() -> Vec<EvalCase> {
    vec![
        EvalCase {
            name: "gated-completion",
            goal: "DELEGATE=1 add a greeting",
            graph: || two_node_graph(3, false),
            gates: Some(EVAL_PASSING_GATE),
        },
        EvalCase {
            name: "failing-gate-stalls",
            goal: "DELEGATE=3 TASK_ID=login add a greeting",
            graph: || two_node_graph(5, false),
            gates: Some(EVAL_FAILING_GATE),
        },
        EvalCase {
            name: "dependency-order",
            goal: "PLAN add a greeting",
            graph: || two_node_graph(3, false),
            gates: None,
        },
        EvalCase {
            name: "isolated-overlap",
            goal: "PARALLEL=2 add a greeting",
            graph: || two_node_graph(3, false),
            gates: None,
        },
        EvalCase {
            name: "shared-writer",
            goal: "PARALLEL=2 add a greeting",
            graph: shared_writer_graph,
            gates: None,
        },
        EvalCase {
            name: "read-only-reviewer",
            goal: "DELEGATE=1 add a greeting",
            graph: read_only_reviewer_graph,
            gates: None,
        },
    ]
}

/// What one scenario did, counted from the tool results the orchestrator received.
#[derive(Debug, Serialize)]
struct EvalMetrics {
    case: &'static str,
    calls: usize,
    /// Calls the router refused before an agent ran: a missing dependency, a busy worktree, an
    /// exhausted budget, a stalled or already accepted task.
    refused: usize,
    /// Agent attempts that ran and reported `completed` after their gates.
    completed: usize,
    failed: usize,
    accepted: usize,
    stalled: usize,
    gate_failures: usize,
    merged: usize,
    conflicts: usize,
    duration_ms: u128,
}

fn eval_metrics(case: &'static str, results: &[(bool, Value, String)], elapsed: Duration) -> EvalMetrics {
    let count = |predicate: &dyn Fn(&(bool, Value, String)) -> bool| results.iter().filter(|r| predicate(r)).count();
    EvalMetrics {
        case,
        calls: results.len(),
        refused: count(&|r| r.0),
        completed: count(&|r| !r.0 && r.1["status"] == "completed"),
        failed: count(&|r| !r.0 && r.1["status"] == "failed"),
        accepted: count(&|r| !r.0 && r.1["taskState"] == "accepted"),
        stalled: count(&|r| !r.0 && r.1["taskState"] == "stalled"),
        gate_failures: results
            .iter()
            .map(|r| r.1["gates"].as_array().map(|gates| gates.iter().filter(|g| g["passed"] == false).count()).unwrap_or(0))
            .sum(),
        merged: count(&|r| !r.0 && r.1["merge"]["state"] == "merged"),
        conflicts: count(&|r| !r.0 && r.1["merge"]["state"] == "conflict"),
        duration_ms: elapsed.as_millis(),
    }
}

/// Each scenario must do what its design says. Returns a reason when it does not.
fn eval_expectation(case: &str, results: &[(bool, Value, String)], metrics: &EvalMetrics) -> Result<(), String> {
    let check = |ok: bool, what: &str| if ok { Ok(()) } else { Err(format!("{case}: {what}")) };
    match case {
        "gated-completion" => {
            check(metrics.calls == 1 && metrics.completed == 1 && metrics.refused == 0, "one clean completion")?;
            check(results[0].1["gates"][0]["passed"] == true, "the gate passed")
        }
        "failing-gate-stalls" => {
            check(metrics.calls == 3, "three calls")?;
            check(metrics.gate_failures == 2, "each of the first two attempts failed its gate")?;
            check(metrics.stalled == 1 && metrics.refused == 1, "the repeat stalls the task and the third call is refused")
        }
        "dependency-order" => {
            check(metrics.refused == 1, "the call that jumps the plan is refused")?;
            check(metrics.accepted == 2, "both planned tasks end accepted, in dependency order")
        }
        "isolated-overlap" => {
            check(metrics.merged == 1 && metrics.conflicts == 1, "one overlapping edit lands and the other conflicts")
        }
        "shared-writer" => check(metrics.refused == 1 && metrics.completed == 1, "only one writer runs in the shared worktree"),
        "read-only-reviewer" => check(metrics.failed == 1 && metrics.completed == 0, "the read-only change fails the attempt"),
        other => Err(format!("unknown case {other}")),
    }
}

/// Runs every scripted scenario through the real router, checks each one, prints a metrics table and
/// writes the same numbers to a JSON report, so a change to the runtime or to a topology can be
/// judged by the numbers rather than by how the log reads.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn eval_suite_reports_the_runtime_behaviour() {
    let _serial = HARNESS.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let provider = tmp.path().join("claude");
    std::fs::write(&provider, FAKE_PROVIDER).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&provider, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let harness = build_harness(db.clone(), &provider);

    let mut report = Vec::new();
    let mut failures = Vec::new();
    for case in eval_cases() {
        let repo = make_repo(tmp.path(), case.name);
        if let Some(gates) = case.gates {
            std::fs::create_dir_all(repo.join(".orchestrator")).unwrap();
            std::fs::write(repo.join(".orchestrator").join("gates.json"), gates).unwrap();
        }
        let started = Instant::now();
        let (_, results) = delegate_through(&harness, &repo, (case.graph)(), case.goal).await;
        let metrics = eval_metrics(case.name, &results, started.elapsed());
        if let Err(reason) = eval_expectation(case.name, &results, &metrics) {
            failures.push(reason);
        }
        report.push(metrics);
    }

    println!("\n{:<20} {:>5} {:>7} {:>9} {:>6} {:>8} {:>7} {:>6} {:>6} {:>9} {:>8}", "case", "calls", "refused", "completed", "failed", "accepted", "stalled", "gates!", "merged", "conflicts", "ms");
    for m in &report {
        println!(
            "{:<20} {:>5} {:>7} {:>9} {:>6} {:>8} {:>7} {:>6} {:>6} {:>9} {:>8}",
            m.case, m.calls, m.refused, m.completed, m.failed, m.accepted, m.stalled, m.gate_failures, m.merged, m.conflicts, m.duration_ms
        );
    }
    let dir = std::env::temp_dir().join("condurence-evals");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("report.json");
    std::fs::write(&path, serde_json::to_string_pretty(&report).unwrap()).unwrap();
    println!("report written to {}", path.display());
    assert!(failures.is_empty(), "eval expectations failed:\n{}", failures.join("\n"));
}

/// A small repository with one seeded bug: `add` subtracts. The gate is the check that must pass.
fn seeded_bug_repo(parent: &Path) -> PathBuf {
    let repo = make_repo(parent, "seeded-bug");
    std::fs::write(repo.join("add.js"), "module.exports = (a, b) => a - b;\n").unwrap();
    std::fs::write(
        repo.join("test.js"),
        "const add = require('./add');\nif (add(2, 3) !== 5) {\n  console.error('add(2, 3) should be 5');\n  process.exit(1);\n}\nconsole.log('ok');\n",
    )
    .unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "seed the bug"]);
    std::fs::create_dir_all(repo.join(".orchestrator")).unwrap();
    std::fs::write(repo.join(".orchestrator").join("gates.json"), r#"{"gates":[{"id":"test","command":"node test.js"}]}"#).unwrap();
    repo
}

/// Live evaluation: the same runtime with the real provider CLIs, on the seeded bug. It spends the
/// user's provider subscription, so it does not run by default:
///
///   cargo test --test orchestration_e2e live_eval -- --ignored --nocapture
///
/// The orchestrator is interactive, so a live run is watched through its journal and stopped once
/// the task has an answer, or after `LIVE_EVAL_LIMIT`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "spends real provider tokens"]
async fn live_eval_fixes_a_seeded_bug() {
    const LIVE_EVAL_LIMIT: Duration = Duration::from_secs(15 * 60);
    let _serial = HARNESS.lock().await;
    let claude = which::which("claude").expect("the claude CLI must be on PATH for a live eval");
    let tmp = tempfile::tempdir().unwrap();
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let harness = build_harness(db.clone(), &claude);

    let repo = seeded_bug_repo(tmp.path());
    let mut graph = two_node_graph(3, false);
    for node in graph.nodes.iter_mut() {
        node.data.model = "claude-haiku-5-5".into();
    }
    let started = Instant::now();
    let run_id = harness
        .router
        .start_run(
            repo.clone(),
            graph,
            "ceo".into(),
            "The check in test.js fails because add() in add.js subtracts. Fix add() so that `node test.js` prints ok. Delegate the fix to the Senior Developer with task_id fix-add, and stop once it is accepted.".into(),
            false,
        )
        .await
        .expect("run should start");

    let answered = |events: &[condurence_lib::runtime::state_db::RunEvent]| {
        events.iter().any(|e| e.kind == "task" && matches!(e.payload["state"].as_str(), Some("accepted") | Some("stalled")))
    };
    let deadline = Instant::now() + LIVE_EVAL_LIMIT;
    loop {
        let events = db.list_events(&run_id, 2000).unwrap();
        if answered(&events) || Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
    harness.router.stop_run(&run_id).await.expect("stop should succeed");
    let events = db.list_events(&run_id, 2000).unwrap();

    let state_of = |kind: &str, state: &str| events.iter().filter(|e| e.kind == kind && e.payload["state"] == state).count();
    let metrics = EvalMetrics {
        case: "live-seeded-bug",
        calls: events.iter().filter(|e| e.kind == "task" && matches!(e.payload["state"].as_str(), Some("running") | Some("refused"))).count(),
        refused: state_of("task", "refused"),
        completed: events.iter().filter(|e| e.kind == "handoff" && e.payload["status"] == "completed").count(),
        failed: events.iter().filter(|e| e.kind == "handoff" && e.payload["status"] == "failed").count(),
        accepted: state_of("task", "accepted"),
        stalled: state_of("task", "stalled"),
        gate_failures: events.iter().filter(|e| e.kind == "gate" && e.payload["passed"] == false).count(),
        merged: state_of("merge", "merged"),
        conflicts: state_of("merge", "conflict"),
        duration_ms: started.elapsed().as_millis(),
    };
    println!("{}", serde_json::to_string_pretty(&metrics).unwrap());
    let dir = std::env::temp_dir().join("condurence-evals");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("live-report.json"), serde_json::to_string_pretty(&metrics).unwrap()).unwrap();
    assert!(metrics.accepted >= 1, "the fix was never accepted: {metrics:?}");
}

fn git_out(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git").current_dir(dir).args(args).output().unwrap();
    assert!(output.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// The user's case: a run started from a workspace of their own, `caitlyn`. The run's helper
/// worktrees live inside the run's folder and never appear as workspaces. When the run finishes,
/// the isolated agent's work is merged into `caitlyn`, the helpers and their branches are gone,
/// and the repository's own checkout is untouched.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_run_in_a_workspace_lands_its_work_there_and_leaves_no_workspaces_behind() {
    let _serial = HARNESS.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let provider = tmp.path().join("claude");
    std::fs::write(&provider, FAKE_PROVIDER).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&provider, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let harness = build_harness(db.clone(), &provider);

    let repo = make_repo(tmp.path(), "user-repo");
    git(&repo, &["worktree", "add", "-q", ".worktrees/caitlyn", "-b", "caitlyn"]);
    let caitlyn = repo.join(".worktrees/caitlyn").canonicalize().unwrap();
    let caitlyn_start = git_out(&caitlyn, &["rev-parse", "HEAD"]);

    let run_id = harness
        .router
        .start_run(caitlyn.clone(), two_node_graph(1, false), "ceo".into(), "add a greeting".into(), false)
        .await
        .expect("run should start in caitlyn");

    // The root works in caitlyn, so its log is written there.
    let log = read_root_log(&caitlyn, "root orchestrator (caitlyn)").await;
    let (failed, first, text) = tool_result(&log["results"][0]);
    assert!(!failed, "delegation failed: {text}");
    assert_eq!(first["status"], "completed");
    assert_eq!(first["merge"]["state"], "merged", "{text}");
    // The accepted work is brought into caitlyn straight away, not only when the root exits.
    assert_eq!(first["merge"]["landing"]["state"], "landed", "{text}");
    let child = PathBuf::from(first["worktree"].as_str().unwrap());
    let run_folder = repo.canonicalize().unwrap().join(".worktrees/.runs").join(&run_id);
    assert!(child.starts_with(&run_folder), "the child works inside the run's folder: {}", child.display());

    let readme = caitlyn.join("README.md");
    let landed = wait_for(Duration::from_secs(15), {
        let readme = readme.clone();
        let run_folder = run_folder.clone();
        move || std::fs::read_to_string(&readme).unwrap().contains("greeting") && !run_folder.exists()
    })
    .await;
    assert!(landed, "the work should land in caitlyn and the run's folder be removed");

    // caitlyn fast-forwarded to the run's work, as it had no commits of its own since. The user's own
    // checkout did not change.
    let subject = git_out(&caitlyn, &["log", "-1", "--format=%s"]);
    assert!(subject.starts_with("Merge "), "{subject}");
    assert_eq!(git_out(&caitlyn, &["rev-list", "--count", "--merges", &format!("{caitlyn_start}..HEAD")]), "1", "no extra merge commit");
    assert_eq!(git_out(&caitlyn, &["merge-base", "--is-ancestor", &caitlyn_start, "HEAD"]), "");
    assert!(!std::fs::read_to_string(repo.join("README.md")).unwrap().contains("greeting"));

    // Only the user's workspaces remain: in the sidebar, in git, and as branches.
    let visible: Vec<String> = condurence_lib::workspaces::visible_worktrees(&repo)
        .await
        .unwrap()
        .into_iter()
        .map(|info| info.branch.unwrap_or_default())
        .collect();
    assert_eq!(visible, vec!["main".to_string(), "caitlyn".to_string()]);
    assert_eq!(git_out(&repo, &["worktree", "list", "--porcelain"]).matches("worktree ").count(), 2);
    let mut branches: Vec<String> = git_out(&repo, &["for-each-ref", "--format=%(refname:short)", "refs/heads/"])
        .lines()
        .map(str::to_string)
        .collect();
    branches.sort();
    assert_eq!(branches, vec!["caitlyn".to_string(), "main".to_string()]);

    eprintln!("--- caitlyn: git log --oneline --graph ---\n{}", git_out(&caitlyn, &["log", "--oneline", "--graph", "-5"]));
    eprintln!("--- caitlyn README.md ---\n{}", std::fs::read_to_string(&readme).unwrap());
    eprintln!("--- git worktree list ---\n{}", git_out(&repo, &["worktree", "list"]));
    eprintln!("--- branches ---\n{}", git_out(&repo, &["branch", "--list"]));
    eprintln!("--- sidebar (visible_worktrees) ---\n{visible:?}");

    // The journal says where the work went.
    let landing = harness
        .db
        .all_events(&run_id)
        .unwrap()
        .into_iter()
        .find(|event| event.kind == "landing")
        .expect("a landing event is journaled");
    assert_eq!(landing.payload["state"], "landed", "{:?}", landing.payload);
    harness.pty.terminate_all();
}

/// A stopped run removes its helper worktrees, but keeps the integration branch, so a resume can
/// still carry the accepted work forward.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stopped_run_removes_its_helpers_and_keeps_its_work_for_a_resume() {
    use condurence_lib::workspaces::{create_run_worktree, remove_run_worktrees, visible_worktrees};
    let tmp = tempfile::tempdir().unwrap();
    let repo = make_repo(tmp.path(), "stopped");
    let locks = RepoLocks::default();
    let integration = create_run_worktree(&locks, &repo, "run-1", 1, None).await.unwrap();
    let child = create_run_worktree(&locks, &repo, "run-1", 2, None).await.unwrap();
    assert_eq!(visible_worktrees(&repo).await.unwrap().len(), 1, "helpers are never listed as workspaces");

    let keep = integration.branch.clone().unwrap();
    remove_run_worktrees(&locks, &repo, "run-1", Some(&keep)).await.unwrap();
    assert!(!repo.join(".worktrees/.runs/run-1").exists());
    assert_eq!(git_out(&repo, &["worktree", "list", "--porcelain"]).matches("worktree ").count(), 1);
    let branches = git_out(&repo, &["for-each-ref", "--format=%(refname:short)", "refs/heads/"]);
    assert!(branches.lines().any(|branch| branch == keep), "the integration branch is kept: {branches}");
    assert!(!branches.lines().any(|branch| Some(branch) == child.branch.as_deref()), "the child's branch is gone");
}
