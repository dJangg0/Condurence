//! What a delegated agent may run without asking, worked out from the project and handed to the agent's
//! CLI by the app each time it starts one. Nothing is written to the repository or the worktree, so it
//! follows every workspace and every worktree, and a project needs no settings file of its own.
//!
//! The rules are a convenience, not a sandbox: a rule such as `Bash(pnpm test:*)` allows any command that
//! starts with `pnpm test`.

use std::path::Path;

use serde_json::{json, Value};

use crate::graph::{AccessLevel, AgentProvider};

/// What the app pre-approves for one agent when it starts it, whatever its provider: the commands the
/// project's own tooling needs, and the orchestrator's own tools. The provider's adapter turns this
/// into its CLI's flags or config, in whatever form that CLI takes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Grants {
    /// Command rules from [`project_allow_rules`], in Claude's `Bash(...)` form.
    pub commands: Vec<String>,
    /// The orchestrator's tools this agent may call, such as `delegate_to_senior-dev`, so none of them stops to ask.
    pub orchestrator_tools: Vec<String>,
}

/// Whether the provider's own CLI stops an agent from editing, as opposed to the runtime noticing afterwards.
/// Every provider is told the rule in its instructions, and the runtime checks the worktree after every run
/// for all of them, so this is only about whether the edit is prevented as well as caught.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Enforcement {
    /// The agent is free to write, so there is nothing to enforce.
    NotApplicable,
    /// The CLI refuses the edit.
    InCli,
    /// The CLI has no way to say so: the instruction and the check afterwards are what hold.
    CheckedAfterwards,
}

/// How an agent with this access is held to not editing, on this provider. Kept next to the adapters'
/// tests, which build a real launch for every pair and fail if this table and the launch disagree.
pub fn edit_enforcement(provider: AgentProvider, access: AccessLevel) -> Enforcement {
    use AccessLevel::{ReadOnly, ReadWrite, Verify};
    use AgentProvider::{Claude, Codex, Gemini, Opencode};
    match (provider, access) {
        (_, ReadWrite) => Enforcement::NotApplicable,
        // Claude denies the edit tools, and OpenCode's own permission setting denies edits.
        (Claude, _) | (Opencode, _) => Enforcement::InCli,
        // Codex's read-only sandbox forbids writes, but a sandbox that allows commands to run (and so
        // installs) allows writes too, so a verifying Codex agent is held by the check afterwards.
        (Codex, ReadOnly) => Enforcement::InCli,
        (Codex, Verify) => Enforcement::CheckedAfterwards,
        // Antigravity's rules for denying edits are not something this app has verified.
        (Gemini, _) => Enforcement::CheckedAfterwards,
    }
}

/// The commands an agent that reads the repository is always allowed to run: look, search and commit.
const BASE_RULES: &[&str] = &[
    "Bash(git status:*)",
    "Bash(git diff:*)",
    "Bash(git log:*)",
    "Bash(git show:*)",
    "Bash(git add:*)",
    "Bash(git commit:*)",
    "Bash(ls:*)",
    "Bash(cat:*)",
    "Bash(head:*)",
    "Bash(tail:*)",
    "Bash(wc:*)",
    "Bash(grep:*)",
    "Bash(rg:*)",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NodePackageManager {
    Pnpm,
    Yarn,
    Bun,
    Npm,
}

impl NodePackageManager {
    fn command(self) -> &'static str {
        match self {
            NodePackageManager::Pnpm => "pnpm",
            NodePackageManager::Yarn => "yarn",
            NodePackageManager::Bun => "bun",
            NodePackageManager::Npm => "npm",
        }
    }
}

/// The package manager a Node project uses, from its lockfile. `None` when there is no `package.json`.
fn node_package_manager(root: &Path) -> Option<NodePackageManager> {
    if !root.join("package.json").is_file() {
        return None;
    }
    let has = |name: &str| root.join(name).exists();
    Some(if has("pnpm-lock.yaml") || has("pnpm-workspace.yaml") {
        NodePackageManager::Pnpm
    } else if has("yarn.lock") {
        NodePackageManager::Yarn
    } else if has("bun.lock") || has("bun.lockb") {
        NodePackageManager::Bun
    } else {
        NodePackageManager::Npm
    })
}

/// The script names in the root `package.json`, such as `typecheck` or `test:e2e`.
fn node_scripts(root: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(root.join("package.json")) else {
        return Vec::new();
    };
    let Ok(json) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    let mut names: Vec<String> = json
        .get("scripts")
        .and_then(Value::as_object)
        .map(|scripts| scripts.keys().filter(|name| is_plain_script_name(name)).cloned().collect())
        .unwrap_or_default();
    names.sort();
    names
}

/// A script name that can go into a rule as it is. Anything with a space or a shell character is left out
/// rather than quoted, so a rule can never allow more than the script it names.
fn is_plain_script_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-' | '.'))
}

/// The commands an agent may run in this project without a prompt: the project's own install, scripts and
/// toolchain, plus reading and committing in git. Empty for a project the app cannot read anything from.
pub fn project_allow_rules(root: &Path) -> Vec<String> {
    let mut rules: Vec<String> = BASE_RULES.iter().map(|rule| rule.to_string()).collect();
    if let Some(manager) = node_package_manager(root) {
        let pm = manager.command();
        rules.push(format!("Bash({pm} install:*)"));
        if manager == NodePackageManager::Pnpm {
            // `pnpm --filter <package> <script>` and `pnpm -r <script>` run the same scripts in a workspace package.
            rules.push("Bash(pnpm --filter:*)".into());
            rules.push("Bash(pnpm -r:*)".into());
        }
        for script in node_scripts(root) {
            // `pnpm typecheck` and `pnpm run typecheck` both run the script.
            rules.push(format!("Bash({pm} {script}:*)"));
            rules.push(format!("Bash({pm} run {script}:*)"));
        }
    }
    if root.join("Cargo.toml").is_file() {
        for sub in ["build", "check", "test", "clippy", "fmt", "doc"] {
            rules.push(format!("Bash(cargo {sub}:*)"));
        }
    }
    if root.join("go.mod").is_file() {
        for sub in ["build", "test", "vet", "fmt", "mod"] {
            rules.push(format!("Bash(go {sub}:*)"));
        }
    }
    rules.sort();
    rules.dedup();
    rules
}

/// The settings document Claude's `--settings` takes: just the allow rules.
pub fn claude_settings(rules: &[String]) -> Value {
    json!({ "permissions": { "allow": rules } })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        dir
    }

    #[test]
    fn a_pnpm_project_may_install_and_run_its_own_scripts() {
        let dir = project(&[
            ("pnpm-lock.yaml", ""),
            ("package.json", r#"{"scripts":{"typecheck":"tsc -b","test:e2e":"playwright test","build":"vite build"}}"#),
        ]);
        let rules = project_allow_rules(dir.path());
        for rule in [
            "Bash(pnpm install:*)",
            "Bash(pnpm typecheck:*)",
            "Bash(pnpm run typecheck:*)",
            "Bash(pnpm test:e2e:*)",
            "Bash(pnpm build:*)",
            "Bash(pnpm --filter:*)",
            "Bash(git commit:*)",
        ] {
            assert!(rules.contains(&rule.to_string()), "missing {rule}: {rules:?}");
        }
        assert!(!rules.iter().any(|rule| rule.starts_with("Bash(npm ")), "only the project's own manager: {rules:?}");
        assert!(!rules.iter().any(|rule| rule.contains("cargo")));
    }

    #[test]
    fn the_package_manager_follows_the_lockfile() {
        let manager = |files: &[(&str, &str)]| project_allow_rules(project(files).path()).contains(&"Bash(yarn install:*)".to_string());
        assert!(manager(&[("package.json", "{}"), ("yarn.lock", "")]));
        assert!(!manager(&[("package.json", "{}"), ("package-lock.json", "")]));
        let npm = project_allow_rules(project(&[("package.json", "{}"), ("package-lock.json", "")]).path());
        assert!(npm.contains(&"Bash(npm install:*)".to_string()));
        assert!(!npm.iter().any(|rule| rule.contains("--filter")), "--filter is a pnpm option");
    }

    #[test]
    fn a_script_name_that_could_allow_more_than_it_names_is_left_out() {
        let dir = project(&[
            ("package.json", r#"{"scripts":{"ok":"x","bad name":"x","evil;rm":"x","amp&":"x","":"x"}}"#),
        ]);
        let rules = project_allow_rules(dir.path());
        assert!(rules.contains(&"Bash(npm ok:*)".to_string()));
        assert!(!rules.iter().any(|rule| rule.contains("bad name") || rule.contains(';') || rule.contains('&')), "{rules:?}");
    }

    #[test]
    fn other_toolchains_get_theirs_and_an_unreadable_project_still_gets_git() {
        let rust = project_allow_rules(project(&[("Cargo.toml", "")]).path());
        assert!(rust.contains(&"Bash(cargo test:*)".to_string()));
        let go = project_allow_rules(project(&[("go.mod", "")]).path());
        assert!(go.contains(&"Bash(go test:*)".to_string()));
        let nothing = project_allow_rules(project(&[("package.json", "not json")]).path());
        assert!(nothing.contains(&"Bash(git status:*)".to_string()));
        assert!(nothing.contains(&"Bash(npm install:*)".to_string()));
    }

    #[test]
    fn nothing_that_pushes_deletes_or_runs_arbitrary_code_is_allowed() {
        let dir = project(&[("pnpm-lock.yaml", ""), ("package.json", r#"{"scripts":{"test":"x"}}"#), ("Cargo.toml", "")]);
        for rule in project_allow_rules(dir.path()) {
            for forbidden in ["git push", "git reset", "git clean", "rm ", "curl", "sudo", "bash", "sh ", "eval", "npx"] {
                assert!(!rule.contains(forbidden), "{rule} allows {forbidden}");
            }
        }
    }

    #[test]
    fn the_settings_document_has_the_shape_claude_reads() {
        let doc = claude_settings(&["Bash(pnpm test:*)".to_string()]);
        assert_eq!(doc["permissions"]["allow"][0], "Bash(pnpm test:*)");
    }
}
