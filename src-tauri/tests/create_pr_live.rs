//! Create PR with the real `claude` CLI, headless. The agent gets exactly the prompt the Create PR
//! button sends, with the repository's PR preferences as its instructions. The remote is a local bare
//! repository and `gh` is a stand-in that records the PR it was asked to open, so nothing leaves
//! this machine except the model call.
//!
//! It spends real subscription usage, so it is `#[ignore]`. Run on purpose with:
//! cargo test --test create_pr_live -- --ignored --nocapture

#![cfg(unix)]

use std::path::Path;
use std::process::Command;

use condurence_lib::pulls::task_prompt;

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git").current_dir(dir).args(args).output().unwrap();
    assert!(output.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// Records every call, and for `pr create` the title and body it was given, then prints a PR URL.
const FAKE_GH: &str = r#"#!/usr/bin/env python3
import json, os, sys
args = sys.argv[1:]
record = {"args": args}
if args[:2] == ["pr", "create"]:
    def value(*names):
        for i, a in enumerate(args):
            for n in names:
                if a == n and i + 1 < len(args):
                    return args[i + 1]
                if a.startswith(n + "="):
                    return a.split("=", 1)[1]
        return None
    body = value("--body", "-b")
    body_file = value("--body-file", "-F")
    if body_file:
        body = sys.stdin.read() if body_file == "-" else open(body_file).read()
    record.update({"title": value("--title", "-t"), "body": body, "base": value("--base", "-B")})
    print("https://github.com/example/demo/pull/42")
elif args[:2] == ["auth", "status"]:
    print("Logged in to github.com as tester")
elif args[:2] == ["pr", "view"] or args[:2] == ["pr", "list"]:
    print("[]" if "list" in args else "no pull requests found", file=sys.stdout)
with open(os.environ["GH_RECORD"], "a") as f:
    f.write(json.dumps(record) + "\n")
"#;

const PREFERENCES: &str = "Create only one PR for the requested work.\n\
Start the PR title with \"[demo]\".\n\
End the PR description with the exact line: Checked-by: condurence-pr-test";

#[test]
#[ignore = "spends real provider usage"]
fn create_pr_follows_the_preferences_instead_of_pasting_them() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let origin = base.join("origin.git");
    git(&base, &["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()]);
    let work = base.join("vladimir");
    git(&base, &["clone", "-q", origin.to_str().unwrap(), work.to_str().unwrap()]);
    git(&work, &["config", "user.email", "test@example.com"]);
    git(&work, &["config", "user.name", "Condurence Test"]);
    std::fs::write(work.join("greet.py"), "def greet(name):\n    return 'hi ' + name\n").unwrap();
    git(&work, &["add", "."]);
    git(&work, &["commit", "-q", "-m", "init"]);
    git(&work, &["push", "-q", "origin", "main"]);
    git(&work, &["checkout", "-q", "-b", "vladimir"]);
    // Pending work, as the workspace has it when Create PR is pressed.
    std::fs::write(work.join("greet.py"), "def greet(name):\n    return f'Hello, {name}!'\n").unwrap();

    let bin = base.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let gh = bin.join("gh");
    std::fs::write(&gh, FAKE_GH).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let record = base.join("gh-calls.jsonl");

    let prompt = task_prompt("create-pr", "main", Some(PREFERENCES), None).unwrap();
    eprintln!("--- prompt sent to claude ---\n{prompt}\n");
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    let claude = std::env::var("CONDURENCE_CLAUDE_BIN").unwrap_or_else(|_| "claude".into());
    let output = Command::new(claude)
        .current_dir(&work)
        .env("PATH", path)
        .env("GH_RECORD", &record)
        .args(["-p", prompt.as_str(), "--dangerously-skip-permissions", "--model", "sonnet"])
        .output()
        .expect("claude runs");
    eprintln!("--- claude said ---\n{}", String::from_utf8_lossy(&output.stdout));
    assert!(output.status.success(), "claude failed: {}", String::from_utf8_lossy(&output.stderr));

    // The pending edit was committed and the branch pushed.
    assert_eq!(git(&work, &["status", "--porcelain"]), "", "nothing is left uncommitted");
    let pushed = git(&origin, &["rev-parse", "refs/heads/vladimir"]);
    assert_eq!(pushed, git(&work, &["rev-parse", "HEAD"]), "the branch is pushed");
    eprintln!("--- commits on the branch ---\n{}", git(&work, &["log", "--oneline", "main..HEAD"]));

    // Exactly one PR was opened into main, following the preferences and not quoting them.
    let calls = std::fs::read_to_string(&record).unwrap_or_default();
    let created: Vec<serde_json::Value> = calls
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|call| call.get("title").is_some())
        .collect();
    assert_eq!(created.len(), 1, "one PR is opened: {calls}");
    let pr = &created[0];
    let title = pr["title"].as_str().unwrap_or_default();
    let body = pr["body"].as_str().unwrap_or_default();
    eprintln!("--- PR opened ---\nbase: {}\ntitle: {title}\nbody:\n{body}", pr["base"]);
    assert_eq!(pr["base"], "main");
    assert!(title.starts_with("[demo]"), "the title follows the preferences: {title}");
    assert!(body.trim_end().ends_with("Checked-by: condurence-pr-test"), "the body follows the preferences: {body}");
    assert!(!body.contains("Create only one PR for the requested work"), "the preferences are not pasted: {body}");
    assert!(!body.contains("Start the PR title with"), "the preferences are not pasted: {body}");
}
