//! Roles: what a kind of agent is for, kept apart from which provider runs it. A role names a mandate,
//! the skills and context it brings, and what the agent may change. A node picks a role, and the role's
//! settings are copied onto it, so any provider can be the CEO, the developer or the debugger.
//!
//! Roles belong to the app, not to a repository or a worktree, so they are in every workspace without
//! anything being set up or committed. Built-in roles ship with the app. Roles you add are saved in the
//! app's own folder, `~/.condurence/roles/<id>.md`, a file with a short header and the mandate as its
//! body, the same place global skills are read from. A project can still pin its own by adding
//! `.orchestrator/roles/<id>.md`. The order is built-in, then the app's, then the project's, and a later
//! one with the same id replaces the earlier.
//!
//! ```text
//! ---
//! name: Debugger & QA
//! summary: Verification
//! access: verify
//! worktree: shared
//! skills: spec-planner
//! context: tests/, e2e/
//! ---
//! Run the project's own checks and report each failure with evidence.
//! ```

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::graph::{AccessLevel, AgentNodeData, OrchestrationGraph, WorktreeMode};
use crate::mcp::compiler::{builtin_skill, resolve_skill};

/// A project's own roles, which replace the app's and the built-in ones with the same id.
pub const ROLES_RELATIVE_DIR: &str = ".orchestrator/roles";
const MAX_ID_LEN: usize = 48;
const MAX_NAME_CHARS: usize = 80;
const MAX_SUMMARY_CHARS: usize = 120;
const MAX_MANDATE_CHARS: usize = 20_000;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Role {
    pub id: String,
    pub name: String,
    /// One line for the agent card, such as "Verification".
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub access: AccessLevel,
    #[serde(default)]
    pub worktree_mode: WorktreeMode,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub context_paths: Vec<String>,
    /// What the agent is told it is for.
    pub mandate: String,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RoleSource {
    /// Ships with the app.
    Builtin,
    /// Saved in the app's own folder, so it is in every workspace.
    App,
    /// Pinned by this project in `.orchestrator/roles/`.
    Repo,
}

/// A role as the app lists it, with what is wrong with it. `problems` would stop a run that uses the
/// role. `warnings` would not.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RoleInfo {
    #[serde(flatten)]
    pub role: Role,
    pub source: RoleSource,
    pub problems: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RoleList {
    pub roles: Vec<RoleInfo>,
    /// Role files that could not be read, each with the reason, so a typo is seen and not skipped.
    pub broken: Vec<String>,
}

pub fn is_valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_ID_LEN && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

#[allow(clippy::too_many_arguments)]
fn builtin(id: &str, name: &str, summary: &str, access: AccessLevel, worktree: WorktreeMode, skills: &[&str], context: &[&str], mandate: &str) -> Role {
    Role {
        id: id.into(),
        name: name.into(),
        summary: summary.into(),
        access,
        worktree_mode: worktree,
        skills: skills.iter().map(|s| s.to_string()).collect(),
        context_paths: context.iter().map(|s| s.to_string()).collect(),
        mandate: mandate.into(),
    }
}

/// The roles that ship with the app. None of them names a provider or a model.
pub fn builtin_roles() -> Vec<Role> {
    use AccessLevel::{ReadWrite, Verify};
    use WorktreeMode::{Isolated, Shared};
    vec![
        builtin(
            "ceo",
            "CEO / Architect",
            "Primary Orchestrator",
            ReadWrite,
            Shared,
            &["spec-planner", "task-router"],
            &["AGENTS.md", "docs/"],
            "Decompose user goals into scoped tasks and delegate via MCP tools.",
        ),
        builtin(
            "senior-developer",
            "Senior Developer",
            "Implementation",
            ReadWrite,
            Isolated,
            &["implementer"],
            &["src/"],
            "Implement the delegated task. Keep changes small and commit when done.",
        ),
        builtin(
            "frontend-developer",
            "Frontend Developer",
            "Frontend implementation",
            ReadWrite,
            Isolated,
            &["frontend-craft"],
            &["src/"],
            "Implement the delegated user-interface task: components, styles and their tests. Follow the project's existing patterns and design tokens, keep changes small, and commit when done.",
        ),
        builtin(
            "designer",
            "Designer",
            "UI and UX design",
            ReadWrite,
            Isolated,
            &["ui-design"],
            &["src/", "docs/"],
            "Design the delegated screen or flow and implement it in the project's own components. Keep it consistent with the existing look, handle empty, loading and error states, and commit when done.",
        ),
        builtin(
            "debugger-qa",
            "Debugger & QA",
            "Verification",
            Verify,
            Shared,
            &["qa-verifier"],
            &["tests/"],
            "Check the delegated changes against their acceptance criteria and the gate output. Run the project's own checks yourself: install dependencies, typecheck, run the unit and end-to-end tests. Isolate each failure and report it with the command and its output. You may run commands freely but must not edit tracked files: send each fix back to the developer.",
        ),
    ]
}

/// The built-in role with this id.
pub fn builtin_role(id: &str) -> Option<Role> {
    builtin_roles().into_iter().find(|role| role.id == id)
}

/// Sets a node up from a role. The node keeps its own name, provider, model and effort: a role says what
/// the agent is for, not who runs it.
pub fn apply_to_node(data: &mut AgentNodeData, role: &Role) {
    data.role_id = role.id.clone();
    data.role = role.summary.clone();
    data.system_prompt = role.mandate.clone();
    data.skills = role.skills.clone();
    data.context_paths = role.context_paths.clone();
    data.access = role.access;
    data.worktree_mode = role.worktree_mode;
}

fn access_name(access: AccessLevel) -> &'static str {
    match access {
        AccessLevel::ReadWrite => "read-write",
        AccessLevel::ReadOnly => "read-only",
        AccessLevel::Verify => "verify",
    }
}

fn worktree_name(mode: WorktreeMode) -> &'static str {
    match mode {
        WorktreeMode::Shared => "shared",
        WorktreeMode::Isolated => "isolated",
    }
}

fn split_list(value: &str) -> Vec<String> {
    value.split(',').map(str::trim).filter(|item| !item.is_empty()).map(String::from).collect()
}

/// Whether a skill name is one that can be looked up at all, for a role to name.
fn is_valid_skill_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// A role that is safe to save and to hand to an agent. Everything a file has to get right is checked
/// here, so a mistake is reported when the role is made and not when a run is already going.
pub fn validate(role: &Role) -> AppResult<()> {
    if !is_valid_id(&role.id) {
        crate::error::bail!("a role id is up to {MAX_ID_LEN} letters, digits, '-' or '_'");
    }
    let name = role.name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS || name.contains(['\n', '\r']) {
        crate::error::bail!("role '{}' needs a one-line name of up to {MAX_NAME_CHARS} characters", role.id);
    }
    if role.summary.chars().count() > MAX_SUMMARY_CHARS || role.summary.contains(['\n', '\r']) {
        crate::error::bail!("the summary of role '{}' is one line of up to {MAX_SUMMARY_CHARS} characters", role.id);
    }
    if role.mandate.trim().is_empty() {
        crate::error::bail!("role '{}' needs a mandate: what the agent is for", role.id);
    }
    if role.mandate.chars().count() > MAX_MANDATE_CHARS {
        crate::error::bail!("the mandate of role '{}' is longer than {MAX_MANDATE_CHARS} characters", role.id);
    }
    for skill in &role.skills {
        if !is_valid_skill_name(skill) {
            crate::error::bail!("skill '{skill}' of role '{}' must be letters, digits, '-' or '_'", role.id);
        }
    }
    for path in &role.context_paths {
        let p = Path::new(path);
        if path.contains([',', '\n', '\r']) || p.is_absolute() || p.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
            crate::error::bail!("context path '{path}' of role '{}' must stay inside the repository", role.id);
        }
    }
    Ok(())
}

/// The text of a role file.
pub fn render(role: &Role) -> String {
    format!(
        "---\nname: {}\nsummary: {}\naccess: {}\nworktree: {}\nskills: {}\ncontext: {}\n---\n{}\n",
        role.name.trim(),
        role.summary.trim(),
        access_name(role.access),
        worktree_name(role.worktree_mode),
        role.skills.join(", "),
        role.context_paths.join(", "),
        role.mandate.trim()
    )
}

/// Reads a role file. The id is the file's name. An unknown header key is an error, since it is far
/// more likely a typo than something meant.
pub fn parse(id: &str, text: &str) -> AppResult<Role> {
    let text = text.replace("\r\n", "\n");
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        crate::error::bail!("role '{id}' must start with a '---' header");
    }
    let mut role = Role {
        id: id.to_string(),
        name: String::new(),
        summary: String::new(),
        access: AccessLevel::ReadWrite,
        worktree_mode: WorktreeMode::Isolated,
        skills: Vec::new(),
        context_paths: Vec::new(),
        mandate: String::new(),
    };
    let mut closed = false;
    let mut body = Vec::new();
    for line in lines {
        if closed {
            body.push(line);
            continue;
        }
        if line.trim() == "---" {
            closed = true;
            continue;
        }
        if line.trim().is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            crate::error::bail!("role '{id}': '{}' is not a 'key: value' line", line.trim());
        };
        let value = value.trim();
        match key.trim() {
            "name" => role.name = value.to_string(),
            "summary" => role.summary = value.to_string(),
            "access" => {
                role.access = match value {
                    "read-write" => AccessLevel::ReadWrite,
                    "read-only" => AccessLevel::ReadOnly,
                    "verify" => AccessLevel::Verify,
                    other => crate::error::bail!("role '{id}': access '{other}' is not read-write, read-only or verify"),
                }
            }
            "worktree" => {
                role.worktree_mode = match value {
                    "shared" => WorktreeMode::Shared,
                    "isolated" => WorktreeMode::Isolated,
                    other => crate::error::bail!("role '{id}': worktree '{other}' is not shared or isolated"),
                }
            }
            "skills" => role.skills = split_list(value),
            "context" => role.context_paths = split_list(value),
            other => crate::error::bail!("role '{id}': unknown header key '{other}'"),
        }
    }
    if !closed {
        crate::error::bail!("role '{id}': the '---' header is never closed");
    }
    role.mandate = body.join("\n").trim().to_string();
    validate(&role)?;
    Ok(role)
}

fn roles_dir(root: &Path) -> PathBuf {
    root.join(ROLES_RELATIVE_DIR)
}

fn skill_exists(root: &Path, name: &str) -> bool {
    resolve_skill(root, name).is_some() || builtin_skill(name).is_some()
}

fn describe(root: &Path, role: Role, source: RoleSource) -> RoleInfo {
    let problems = role
        .skills
        .iter()
        .filter(|skill| !skill_exists(root, skill))
        .map(|skill| format!("skill '{skill}' has no file at .orchestrator/skills/{skill}.md"))
        .collect();
    let warnings = role
        .context_paths
        .iter()
        .filter(|path| !root.join(path).exists())
        .map(|path| format!("context path '{path}' does not exist in this repository"))
        .collect();
    RoleInfo { role, source, problems, warnings }
}

/// The app's own roles folder: `~/.condurence/roles`. `None` when there is no home folder.
pub fn app_roles_dir() -> Option<PathBuf> {
    crate::runtime::data_dir().map(|dir| dir.join("roles"))
}

/// Reads every role file in `dir` into `roles`, a file replacing the role with its id. A file that cannot
/// be read goes into `broken` with the reason, so a typo is seen and not skipped.
fn read_role_dir(root: &Path, dir: &Path, source: RoleSource, roles: &mut Vec<RoleInfo>, broken: &mut Vec<String>) {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
        .collect();
    files.sort();
    for path in files {
        let id = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default().to_string();
        let file = path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
        let parsed = if is_valid_id(&id) {
            std::fs::read_to_string(&path).map_err(AppError::from).and_then(|text| parse(&id, &text))
        } else {
            Err(AppError::msg(format!("'{id}' is not a valid role id")))
        };
        match parsed {
            Ok(role) => {
                let info = describe(root, role, source);
                match roles.iter_mut().find(|existing| existing.role.id == info.role.id) {
                    Some(existing) => *existing = info,
                    None => roles.push(info),
                }
            }
            Err(error) => broken.push(format!("{file}: {error}")),
        }
    }
}

/// The roles for a workspace: the built-in ones, the app's own, and the project's.
pub fn list(root: &Path) -> RoleList {
    list_in(app_roles_dir().as_deref(), root)
}

fn list_in(app_dir: Option<&Path>, root: &Path) -> RoleList {
    let mut roles: Vec<RoleInfo> = builtin_roles().into_iter().map(|role| describe(root, role, RoleSource::Builtin)).collect();
    let mut broken = Vec::new();
    if let Some(dir) = app_dir {
        read_role_dir(root, dir, RoleSource::App, &mut roles, &mut broken);
    }
    read_role_dir(root, &roles_dir(root), RoleSource::Repo, &mut roles, &mut broken);
    RoleList { roles, broken }
}

/// Writes a new role into the app's own folder, so it is in every workspace. An id that is already a role,
/// from any source, is refused, so a role is never replaced by accident.
pub fn save_new(root: &Path, role: Role) -> AppResult<RoleInfo> {
    save_new_in(app_roles_dir().as_deref(), root, role)
}

fn save_new_in(app_dir: Option<&Path>, root: &Path, role: Role) -> AppResult<RoleInfo> {
    validate(&role)?;
    if list_in(app_dir, root).roles.iter().any(|existing| existing.role.id == role.id) {
        crate::error::bail!("there is already a role '{}'. Choose another name.", role.id);
    }
    // Without a home folder to keep it in, the role goes in the project, which still works.
    let (dir, source) = match app_dir {
        Some(dir) => (dir.to_path_buf(), RoleSource::App),
        None => (roles_dir(root), RoleSource::Repo),
    };
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.md", role.id));
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            AppError::msg(format!("there is already a role file for '{}'", role.id))
        } else {
            AppError::from(error)
        }
    })?;
    file.write_all(render(&role).as_bytes())?;
    Ok(describe(root, role, source))
}

/// A path inside `root`, or an error. Absolute paths and `..` are refused, and so is a path whose
/// nearest existing parent resolves (through a link, say) outside the repository.
fn safe_join(root: &Path, relative: &str) -> AppResult<PathBuf> {
    let p = Path::new(relative);
    if relative.is_empty() || p.is_absolute() || p.components().any(|c| !matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir)) {
        crate::error::bail!("'{relative}' must stay inside the repository");
    }
    let joined = root.join(p);
    let canonical_root = root.canonicalize()?;
    let mut ancestor = joined.as_path();
    while !ancestor.exists() {
        match ancestor.parent() {
            Some(parent) => ancestor = parent,
            None => break,
        }
    }
    if !ancestor.canonicalize()?.starts_with(&canonical_root) {
        crate::error::bail!("'{relative}' must stay inside the repository");
    }
    Ok(joined)
}

/// Writes `text` to `relative` only if nothing is there. Returns whether it was written.
fn write_if_missing(root: &Path, relative: &str, text: &str, created: &mut Vec<String>) -> AppResult<()> {
    let path = safe_join(root, relative)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    use std::io::Write;
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(mut file) => {
            file.write_all(text.as_bytes())?;
            created.push(relative.to_string());
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn agents_overview(roles: &[Role]) -> String {
    let mut text = String::from(
        "# Agents\n\nThis repository is worked on by a team of agents. Each has a role that sets its mandate, skills, context and access.\n\n## Roles\n\n",
    );
    for role in roles {
        text.push_str(&format!(
            "### {} (`{}`)\n\n- Summary: {}\n- Access: {}\n- Worktree: {}\n- Skills: {}\n- Context: {}\n- Mandate: {}\n- Details: docs/roles/{}.md\n\n",
            role.name,
            role.id,
            role.summary,
            access_name(role.access),
            worktree_name(role.worktree_mode),
            role.skills.join(", "),
            role.context_paths.join(", "),
            role.mandate,
            role.id
        ));
    }
    text.push_str(
        "## How work flows\n\n1. The CEO / Architect breaks the goal into small tasks and delegates each one.\n2. Developers implement their task in their own worktree and commit.\n3. Debugger & QA verifies the change against its acceptance criteria and sends fixes back to the developer.\n4. Failures escalate to the CEO / Architect.\n\nSkills live in `.orchestrator/skills/<name>.md`. Edit them to fit this project.\n",
    );
    text
}

fn role_doc(role: &Role) -> String {
    let mut text = format!("# {}\n\n{}\n\n## Mandate\n\n{}\n\n## Skills\n\n", role.name, role.summary, role.mandate);
    if role.skills.is_empty() {
        text.push_str("None.\n");
    }
    for skill in &role.skills {
        text.push_str(&format!("- `{skill}`: .orchestrator/skills/{skill}.md\n"));
    }
    text
}

/// Writes the files the built-in roles lean on, for those in `role_ids` (all when empty): `AGENTS.md`,
/// `docs/roles/<id>.md`, `.orchestrator/skills/<skill>.md` and any other missing context folder. Nothing that
/// exists is touched, so running it again creates nothing. Returns the paths it created.
pub fn scaffold_role_context(root: &Path, role_ids: &[String]) -> AppResult<Vec<String>> {
    let roles: Vec<Role> = builtin_roles().into_iter().filter(|r| role_ids.is_empty() || role_ids.contains(&r.id)).collect();
    if let Some(unknown) = role_ids.iter().find(|id| !roles.iter().any(|r| &r.id == *id)) {
        crate::error::bail!("there is no built-in role '{unknown}'");
    }
    let mut created = Vec::new();
    write_if_missing(root, "AGENTS.md", &agents_overview(&roles), &mut created)?;
    for role in &roles {
        write_if_missing(root, &format!("docs/roles/{}.md", role.id), &role_doc(role), &mut created)?;
        for skill in &role.skills {
            if let Some(text) = builtin_skill(skill) {
                write_if_missing(root, &format!(".orchestrator/skills/{skill}.md"), &format!("{text}\n"), &mut created)?;
            }
        }
    }
    for role in &roles {
        for path in &role.context_paths {
            let trimmed = path.trim_end_matches('/');
            let last = trimmed.rsplit('/').next().unwrap_or_default();
            // A path with an extension and no trailing slash is a file, not a folder to make.
            if path.ends_with('/') || !last.contains('.') {
                let dir = safe_join(root, trimmed)?;
                if !dir.exists() {
                    std::fs::create_dir_all(&dir)?;
                    write_if_missing(root, &format!("{trimmed}/.gitkeep"), "", &mut created)?;
                }
            }
        }
    }
    Ok(created)
}

/// Checks the roles a topology uses before a run starts, so a run never starts with an agent whose role
/// is missing or whose skills cannot be found. A node with no role is left alone.
pub fn check_graph(root: &Path, graph: &OrchestrationGraph) -> AppResult<()> {
    check_graph_in(app_roles_dir().as_deref(), root, graph)
}

fn check_graph_in(app_dir: Option<&Path>, root: &Path, graph: &OrchestrationGraph) -> AppResult<()> {
    let known = list_in(app_dir, root);
    let mut problems = Vec::new();
    for node in graph.nodes.iter().filter(|node| !node.data.role_id.is_empty()) {
        let role_id = node.data.role_id.as_str();
        if !known.roles.iter().any(|info| info.role.id == role_id) {
            problems.push(format!(
                "'{}' uses role '{role_id}', which does not exist. Add it with New role, or choose another role.",
                node.id
            ));
            continue;
        }
        for skill in node.data.skills.iter().filter(|skill| !skill_exists(root, skill)) {
            problems.push(format!(
                "'{}' (role '{role_id}') needs skill '{skill}', but there is no .orchestrator/skills/{skill}.md",
                node.id
            ));
        }
        if node.data.system_prompt.trim().is_empty() {
            problems.push(format!("'{}' (role '{role_id}') has no mandate", node.id));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        crate::error::bail!("the topology cannot run yet:\n- {}", problems.join("\n- "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::default_graph;

    fn role(id: &str) -> Role {
        Role {
            id: id.into(),
            name: "Release Manager".into(),
            summary: "Ships".into(),
            access: AccessLevel::Verify,
            worktree_mode: WorktreeMode::Shared,
            skills: vec!["spec-planner".into()],
            context_paths: vec!["docs/".into()],
            mandate: "Cut the release.\n\n---\nKeep the changelog.".into(),
        }
    }

    #[test]
    fn the_app_gets_the_field_names_it_reads() {
        let dir = tempfile::tempdir().unwrap();
        let listed = serde_json::to_value(list_in(None, dir.path())).unwrap();
        let debugger = listed["roles"].as_array().unwrap().iter().find(|r| r["id"] == "debugger-qa").unwrap();
        for key in ["id", "name", "summary", "access", "worktreeMode", "skills", "contextPaths", "mandate", "source", "problems", "warnings"] {
            assert!(debugger.get(key).is_some(), "missing {key}: {debugger}");
        }
        assert_eq!((debugger["access"].as_str(), debugger["source"].as_str()), (Some("verify"), Some("builtin")));
        assert!(listed["broken"].as_array().unwrap().is_empty());
        // And a role comes back the way the app sends it.
        let sent = serde_json::json!({
            "id": "release-manager", "name": "Release Manager", "summary": "", "access": "verify",
            "worktreeMode": "shared", "skills": [], "contextPaths": ["docs/"], "mandate": "Ship it."
        });
        assert_eq!(serde_json::from_value::<Role>(sent).unwrap().access, AccessLevel::Verify);
    }

    #[test]
    fn a_role_file_round_trips_including_a_rule_in_its_mandate() {
        let original = role("release-manager");
        let back = parse("release-manager", &render(&original)).unwrap();
        assert_eq!(back, original);
    }

    #[test]
    fn a_mistake_in_a_role_file_is_reported() {
        let bad = |text: &str| parse("x", text).unwrap_err().to_string();
        assert!(bad("name: X\n").contains("header"));
        assert!(bad("---\nname: X\n").contains("never closed"));
        assert!(bad("---\nname: X\nacess: verify\n---\nDo it.").contains("unknown header key 'acess'"));
        assert!(bad("---\nname: X\naccess: root\n---\nDo it.").contains("access 'root'"));
        assert!(bad("---\nname: X\n---\n  \n").contains("needs a mandate"));
        assert!(bad("---\nsummary: no name\n---\nDo it.").contains("needs a one-line name"));
        assert!(bad("---\nname: X\ncontext: ../secrets\n---\nDo it.").contains("inside the repository"));
        assert!(bad("---\nname: X\nskills: a b\n---\nDo it.").contains("skill 'a b'"));
    }

    #[test]
    fn built_in_roles_are_valid_and_name_no_provider() {
        for role in builtin_roles() {
            validate(&role).unwrap_or_else(|error| panic!("{}: {error}", role.id));
        }
        let debugger = builtin_role("debugger-qa").unwrap();
        assert_eq!(debugger.access, AccessLevel::Verify);
        let json = serde_json::to_value(&debugger).unwrap();
        assert!(json.get("provider").is_none() && json.get("model").is_none());
    }

    #[test]
    fn applying_a_role_keeps_who_runs_the_agent() {
        let mut graph = default_graph();
        let node = graph.nodes.iter_mut().find(|n| n.id == "senior-dev").unwrap();
        node.data.provider = crate::graph::AgentProvider::Gemini;
        node.data.model = "pro".into();
        node.data.name = "Backend Dev".into();
        apply_to_node(&mut node.data, &builtin_role("debugger-qa").unwrap());
        assert_eq!(node.data.role_id, "debugger-qa");
        assert_eq!(node.data.access, AccessLevel::Verify);
        assert_eq!(node.data.worktree_mode, WorktreeMode::Shared);
        assert!(node.data.system_prompt.contains("Run the project's own checks"));
        assert_eq!(node.data.provider, crate::graph::AgentProvider::Gemini);
        assert_eq!(node.data.model, "pro");
        assert_eq!(node.data.name, "Backend Dev");
    }

    #[test]
    fn a_new_role_is_saved_for_the_whole_app_and_not_in_the_project() {
        let app = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let other_project = tempfile::tempdir().unwrap();
        let saved = save_new_in(Some(app.path()), project.path(), role("release-manager")).unwrap();
        assert_eq!(saved.source, RoleSource::App);
        assert!(app.path().join("release-manager.md").is_file());
        assert!(!project.path().join(".orchestrator").exists(), "the repository is not written to");
        // It is there in every project, with nothing set up in them.
        for root in [project.path(), other_project.path()] {
            assert!(list_in(Some(app.path()), root).roles.iter().any(|info| info.role.id == "release-manager"));
        }
        // And is never replaced by accident, whatever its source.
        for id in ["release-manager", "ceo"] {
            let error = save_new_in(Some(app.path()), project.path(), role(id)).unwrap_err().to_string();
            assert!(error.contains("already a role"), "{id}: {error}");
        }
    }

    #[test]
    fn a_later_source_replaces_an_earlier_one_with_the_same_id() {
        let app = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let named = |name: &str| {
            let mut role = role("debugger-qa");
            role.name = name.into();
            render(&role)
        };
        let find = |roles: &RoleList| roles.roles.iter().find(|info| info.role.id == "debugger-qa").map(|i| (i.role.name.clone(), i.source)).unwrap();
        assert_eq!(find(&list_in(Some(app.path()), project.path())).1, RoleSource::Builtin);

        std::fs::write(app.path().join("debugger-qa.md"), named("App QA")).unwrap();
        assert_eq!(find(&list_in(Some(app.path()), project.path())), ("App QA".to_string(), RoleSource::App));

        std::fs::create_dir_all(project.path().join(".orchestrator/roles")).unwrap();
        std::fs::write(project.path().join(".orchestrator/roles/debugger-qa.md"), named("House QA")).unwrap();
        assert_eq!(find(&list_in(Some(app.path()), project.path())), ("House QA".to_string(), RoleSource::Repo));
    }

    #[test]
    fn without_a_home_folder_a_new_role_goes_in_the_project() {
        let project = tempfile::tempdir().unwrap();
        let saved = save_new_in(None, project.path(), role("release-manager")).unwrap();
        assert_eq!(saved.source, RoleSource::Repo);
        assert!(project.path().join(".orchestrator/roles/release-manager.md").is_file());
    }

    #[test]
    fn a_broken_role_file_is_listed_as_broken_and_not_skipped_silently() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".orchestrator/roles")).unwrap();
        std::fs::write(dir.path().join(".orchestrator/roles/oops.md"), "no header").unwrap();
        let listed = list_in(None, dir.path());
        assert_eq!(listed.broken.len(), 1);
        assert!(listed.broken[0].starts_with("oops.md:"), "{:?}", listed.broken);
    }

    #[test]
    fn a_role_is_checked_for_skills_and_context_it_names() {
        let dir = tempfile::tempdir().unwrap();
        let mut needs = role("needs-things");
        needs.skills = vec!["spec-planner".into(), "ghost-skill".into()];
        needs.context_paths = vec!["nowhere/".into()];
        let info = save_new_in(None, dir.path(), needs).unwrap();
        assert_eq!(info.problems, ["skill 'ghost-skill' has no file at .orchestrator/skills/ghost-skill.md"]);
        assert_eq!(info.warnings.len(), 1);
    }

    #[test]
    fn a_run_is_refused_for_a_missing_role_or_skill_and_a_node_without_a_role_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let mut graph = default_graph();
        check_graph_in(None, dir.path(), &graph).expect("the starter topology is runnable");

        graph.nodes[1].data.role_id = "ghost".into();
        let error = check_graph_in(None, dir.path(), &graph).unwrap_err().to_string();
        assert!(error.contains("'senior-dev' uses role 'ghost'"), "{error}");

        graph.nodes[1].data.role_id = "senior-developer".into();
        graph.nodes[1].data.skills = vec!["ghost-skill".into()];
        let error = check_graph_in(None, dir.path(), &graph).unwrap_err().to_string();
        assert!(error.contains("needs skill 'ghost-skill'"), "{error}");

        // The same missing skill on a node with no role is not this check's business.
        graph.nodes[1].data.role_id = String::new();
        check_graph_in(None, dir.path(), &graph).unwrap();
    }

    #[test]
    fn every_built_in_role_has_skills_that_resolve() {
        for role in builtin_roles() {
            assert!(!role.skills.is_empty(), "{} has no skills", role.id);
            for skill in &role.skills {
                assert!(builtin_skill(skill).is_some(), "{}: {skill}", role.id);
            }
        }
        let dir = tempfile::tempdir().unwrap();
        assert!(list_in(None, dir.path()).roles.iter().all(|r| r.problems.is_empty()));
    }

    #[test]
    fn scaffolding_creates_missing_files_once_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let created = scaffold_role_context(dir.path(), &[]).unwrap();
        for expected in ["AGENTS.md", "docs/roles/ceo.md", "docs/roles/debugger-qa.md", ".orchestrator/skills/implementer.md", ".orchestrator/skills/task-router.md", "src/.gitkeep", "tests/.gitkeep"] {
            assert!(created.contains(&expected.to_string()), "{expected} in {created:?}");
            assert!(dir.path().join(expected).is_file(), "{expected}");
        }
        assert!(!dir.path().join("docs/.gitkeep").exists(), "docs/ already has files");
        assert!(list_in(None, dir.path()).roles.iter().all(|r| r.warnings.is_empty()));

        std::fs::write(dir.path().join("AGENTS.md"), "mine").unwrap();
        assert!(scaffold_role_context(dir.path(), &[]).unwrap().is_empty());
        assert_eq!(std::fs::read_to_string(dir.path().join("AGENTS.md")).unwrap(), "mine");
    }

    #[test]
    fn scaffolding_refuses_unknown_roles_and_paths_outside_the_repository() {
        let dir = tempfile::tempdir().unwrap();
        assert!(scaffold_role_context(dir.path(), &["ghost".into()]).is_err());
        for bad in ["../x", "/etc/x", "a/../../x", ""] {
            assert!(safe_join(dir.path(), bad).is_err(), "{bad}");
        }
        assert!(safe_join(dir.path(), "docs/roles/a.md").is_ok());
    }
}
