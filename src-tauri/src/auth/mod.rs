//! Sign-in state for the agent CLIs (Claude Code, Codex/ChatGPT, Gemini via `agy`, OpenCode).
//!
//! Condurence wraps CLIs the user is already signed into, so it never handles their
//! credentials. Status comes from each CLI's own status command, and signing in runs the
//! CLI's own login flow in a PTY, shown in the normal terminal pane. The one exception is the
//! optional Gemini API key, which lives in the OS credential store (see [`gemini_key`]).

pub mod gemini_key;

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde::Serialize;
use tokio::process::Command;

use crate::graph::AgentProvider;

const STATUS_TIMEOUT: Duration = Duration::from_secs(15);

/// The providers that can be signed in from the app, in display order.
pub const SIGN_IN_PROVIDERS: [AgentProvider; 4] =
    [AgentProvider::Claude, AgentProvider::Codex, AgentProvider::Gemini, AgentProvider::Opencode];

/// A labelled detail row for the Agents settings page, such as `Email` / `me@example.com`.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct AuthField {
    pub label: String,
    pub value: String,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAuth {
    /// Provider id: `claude`, `codex`, `gemini` or `opencode`.
    pub provider: String,
    /// False when the CLI binary cannot be found.
    pub installed: bool,
    pub logged_in: bool,
    /// Plan or account detail to show next to the status, such as `ChatGPT` or `me@example.com · pro`.
    pub detail: Option<String>,
    /// Detail rows shown when signed in: provider, login method, organization, email.
    pub fields: Vec<AuthField>,
    /// The resolved CLI executable, when installed.
    pub path: Option<String>,
    /// Gemini only: an API key is saved, so `agy` runs on the Gemini API rather than a Google sign-in.
    pub api_key_saved: bool,
}

/// Arguments that start the interactive login flow for a provider. `None` when the app
/// cannot sign that provider in.
pub fn sign_in_args(provider: AgentProvider) -> Option<Vec<String>> {
    let args: &[&str] = match provider {
        AgentProvider::Claude => &["auth", "login"],
        AgentProvider::Codex => &["login"],
        AgentProvider::Opencode => &["auth", "login"],
        // `agy` has no login subcommand: launched bare, it starts the Google sign-in when signed out.
        AgentProvider::Gemini => &[],
    };
    Some(args.iter().map(|arg| arg.to_string()).collect())
}

/// Status for one provider. `binary` is `None` when the CLI is not installed.
pub async fn provider_status(provider: AgentProvider, binary: Option<&Path>) -> ProviderAuth {
    let id = provider_id(provider).to_string();
    let api_key_saved = provider == AgentProvider::Gemini && gemini_key::is_saved();
    let Some(binary) = binary else {
        return ProviderAuth { provider: id, installed: false, logged_in: false, detail: None, fields: vec![], path: None, api_key_saved };
    };
    let path = Some(binary.to_string_lossy().into_owned());
    // With a saved key every `agy` run uses the Gemini API, so the account sign-in is not consulted.
    if api_key_saved {
        return ProviderAuth {
            provider: id,
            installed: true,
            logged_in: true,
            detail: Some("Gemini API key".into()),
            fields: vec![field("Login method", "Gemini API key"), field("Stored in", gemini_key::STORE_NAME)],
            path,
            api_key_saved,
        };
    }
    let args: &[&str] = match provider {
        AgentProvider::Claude => &["auth", "status", "--json"],
        AgentProvider::Codex => &["login", "status"],
        AgentProvider::Opencode => &["auth", "list", "--format", "json"],
        // `agy usage` prints the account's quota when signed in and asks to sign in otherwise.
        AgentProvider::Gemini => &["usage"],
    };
    let text = run_status(binary, args).await;
    let parsed = text.as_deref().and_then(|text| match provider {
        AgentProvider::Claude => parse_claude(text),
        AgentProvider::Codex => parse_codex(text),
        AgentProvider::Opencode => parse_opencode(text),
        AgentProvider::Gemini => parse_agy(text),
    });
    let (logged_in, detail) = parsed.unwrap_or((false, None));
    let fields = match (&text, logged_in) {
        (Some(text), true) => fields_of(provider, text),
        _ => vec![],
    };
    ProviderAuth {
        provider: id,
        installed: true,
        logged_in,
        detail,
        fields,
        path,
        api_key_saved,
    }
}

/// The provider id the frontend uses. Gemini's binary is `agy`, but its id stays `gemini`.
fn provider_id(provider: AgentProvider) -> &'static str {
    match provider {
        AgentProvider::Gemini => "gemini",
        other => other.binary(),
    }
}

/// Status for every sign-in provider, checked concurrently.
pub async fn all_statuses(binaries: [Option<std::path::PathBuf>; 4]) -> Vec<ProviderAuth> {
    let [a, b, c, d] = binaries;
    let (a, b, c, d) = tokio::join!(
        provider_status(SIGN_IN_PROVIDERS[0], a.as_deref()),
        provider_status(SIGN_IN_PROVIDERS[1], b.as_deref()),
        provider_status(SIGN_IN_PROVIDERS[2], c.as_deref()),
        provider_status(SIGN_IN_PROVIDERS[3], d.as_deref()),
    );
    vec![a, b, c, d]
}

/// Runs a status command and returns stdout and stderr joined, or `None` if it could not run.
/// The exit code is ignored: several CLIs exit non-zero when signed out and still print the state.
async fn run_status(binary: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new(binary);
    command
        .args(args)
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(STATUS_TIMEOUT, command.output()).await.ok()?.ok()?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push('\n');
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    Some(text)
}

/// `claude auth status --json`.
pub fn parse_claude(text: &str) -> Option<(bool, Option<String>)> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    let value: serde_json::Value = serde_json::from_str(text.get(start..=end)?).ok()?;
    let logged_in = value.get("loggedIn")?.as_bool()?;
    if !logged_in {
        return Some((false, None));
    }
    let field = |key: &str| value.get(key).and_then(|v| v.as_str()).filter(|v| !v.is_empty());
    let detail = match (field("email"), field("subscriptionType")) {
        (Some(email), Some(plan)) => Some(format!("{email} · {plan}")),
        (Some(email), None) => Some(email.to_string()),
        (None, Some(plan)) => Some(format!("{plan} plan")),
        (None, None) => field("authMethod").map(str::to_string),
    };
    Some((true, detail))
}

fn field(label: &str, value: impl Into<String>) -> AuthField {
    AuthField { label: label.to_string(), value: value.into() }
}

/// Labelled rows for a signed-in provider, parsed from the same status output as `detail`.
pub fn fields_of(provider: AgentProvider, text: &str) -> Vec<AuthField> {
    match provider {
        AgentProvider::Claude => claude_fields(text),
        AgentProvider::Codex => match parse_codex(text) {
            Some((true, Some(method))) => {
                let login = if method == "API key" { method } else { format!("{method} account") };
                vec![field("Login method", login)]
            }
            _ => vec![],
        },
        AgentProvider::Opencode => match parse_opencode(text) {
            Some((true, Some(count))) => vec![field("Connected", count)],
            _ => vec![],
        },
        AgentProvider::Gemini => {
            let mut rows = vec![field("Login method", "Google account")];
            rows.extend(agy_quotas(&strip_ansi(text)).into_iter().map(|(name, left)| field(&name, format!("{left} of the limit left"))));
            rows
        }
    }
}

fn claude_fields(text: &str) -> Vec<AuthField> {
    let (Some(start), Some(end)) = (text.find('{'), text.rfind('}')) else { return vec![] };
    let Some(value) = text.get(start..=end).and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok()) else {
        return vec![];
    };
    let get = |key: &str| value.get(key).and_then(|v| v.as_str()).filter(|v| !v.is_empty());
    let mut rows = Vec::new();
    if let Some(api) = get("apiProvider") {
        let name = match api {
            "firstParty" => "Anthropic API",
            "bedrock" => "Amazon Bedrock",
            "vertex" => "Google Vertex AI",
            other => other,
        };
        rows.push(field("Provider", name));
    }
    match (get("authMethod"), get("subscriptionType")) {
        (Some("claude.ai"), Some(plan)) => {
            let mut chars = plan.chars();
            let plan = chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default();
            rows.push(field("Login method", format!("Claude {plan} account")));
        }
        (Some("claude.ai"), None) => rows.push(field("Login method", "Claude account")),
        (Some("console"), _) => rows.push(field("Login method", "Anthropic Console")),
        (Some(other), _) => rows.push(field("Login method", other)),
        _ => {}
    }
    if let Some(org) = get("orgName") {
        rows.push(field("Organization", org));
    }
    if let Some(email) = get("email") {
        rows.push(field("Email", email));
    }
    rows
}

/// `agy usage`: one `name<TAB>label<TAB>remaining<TAB>reset` line per quota when signed in, and
/// "Please sign in to view account usage" when not.
pub fn parse_agy(text: &str) -> Option<(bool, Option<String>)> {
    let clean = strip_ansi(text);
    if clean.to_ascii_lowercase().contains("sign in") {
        return Some((false, None));
    }
    if agy_quotas(&clean).is_empty() {
        return None;
    }
    Some((true, Some("Google account".into())))
}

/// `(name, remaining)` for each quota line of `agy usage`, such as `("Gemini Models", "100%")`.
fn agy_quotas(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let columns: Vec<&str> = line.split('\t').map(str::trim).collect();
            let remaining = columns.iter().find(|c| c.ends_with('%'))?;
            let name = columns.first().filter(|name| !name.is_empty() && !name.ends_with('%'))?;
            Some((name.to_string(), remaining.to_string()))
        })
        .collect()
}

/// `codex login status`: "Logged in using ChatGPT", "Logged in using an API key", "Not logged in".
pub fn parse_codex(text: &str) -> Option<(bool, Option<String>)> {
    let line = strip_ansi(text).lines().map(str::trim).find(|l| !l.is_empty())?.to_string();
    let lower = line.to_ascii_lowercase();
    if lower.starts_with("not logged in") {
        return Some((false, None));
    }
    if lower.starts_with("logged in") {
        let method = line
            .split_once("using")
            .map(|(_, rest)| rest.trim().trim_start_matches("an ").trim_start_matches("a ").to_string())
            .filter(|m| !m.is_empty())
            // Never surface a key fragment: keep only the method name.
            .map(|m| if m.to_ascii_lowercase().starts_with("api key") { "API key".to_string() } else { m });
        return Some((true, method));
    }
    None
}

/// `opencode auth list --format json` lists integrations with their saved connections. Older CLIs
/// print a count such as "2 credentials" instead, and are still understood. No connections means
/// signed out. Only names and counts are read, never credential ids.
pub fn parse_opencode(text: &str) -> Option<(bool, Option<String>)> {
    if let Some(connected) = opencode_integrations(text) {
        return Some(match connected.len() {
            0 => (false, None),
            1 => (true, Some(connected[0].clone())),
            n => (true, Some(format!("{n} providers"))),
        });
    }
    let clean = strip_ansi(text);
    let words: Vec<&str> = clean.split_whitespace().collect();
    let count = words.windows(2).find_map(|pair| {
        let noun = pair[1].trim_end_matches(|c: char| !c.is_ascii_alphabetic());
        (noun == "credential" || noun == "credentials").then(|| pair[0].parse::<u32>().ok()).flatten()
    })?;
    if count == 0 {
        Some((false, None))
    } else {
        let noun = if count == 1 { "provider" } else { "providers" };
        Some((true, Some(format!("{count} {noun}"))))
    }
}

/// Names of the integrations that have at least one connection, from the JSON array.
fn opencode_integrations(text: &str) -> Option<Vec<String>> {
    let start = text.find('[')?;
    let end = text.rfind(']')?;
    let value: serde_json::Value = serde_json::from_str(text.get(start..=end)?).ok()?;
    let items = value.as_array()?;
    Some(
        items
            .iter()
            .filter(|item| item.get("connections").and_then(|c| c.as_array()).is_some_and(|c| !c.is_empty()))
            .map(|item| {
                let name = |key: &str| item.get(key).and_then(|v| v.as_str()).filter(|v| !v.is_empty());
                name("name").or(name("id")).unwrap_or("provider").to_string()
            })
            .collect(),
    )
}

/// Removes ANSI escape sequences (colors, cursor moves) from CLI output.
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_signed_in_shows_email_and_plan() {
        let json = r#"{"loggedIn":true,"authMethod":"claude.ai","email":"me@example.com","subscriptionType":"pro"}"#;
        assert_eq!(parse_claude(json), Some((true, Some("me@example.com · pro".into()))));
    }

    #[test]
    fn claude_signed_out_and_noisy_output() {
        assert_eq!(parse_claude(r#"{"loggedIn":false,"authMethod":"none"}"#), Some((false, None)));
        let noisy = "warning: something\n{\"loggedIn\":true,\"authMethod\":\"console\"}\n";
        assert_eq!(parse_claude(noisy), Some((true, Some("console".into()))));
        assert_eq!(parse_claude("not json at all"), None);
    }

    #[test]
    fn codex_status_lines() {
        assert_eq!(parse_codex("Logged in using ChatGPT\n"), Some((true, Some("ChatGPT".into()))));
        assert_eq!(parse_codex("Logged in using an API key - sk-***\n"), Some((true, Some("API key".into()))));
        assert_eq!(parse_codex("Not logged in\n"), Some((false, None)));
        assert_eq!(parse_codex("\n\n"), None);
        assert_eq!(parse_codex("error: unexpected argument"), None);
    }

    #[test]
    fn opencode_credential_counts() {
        assert_eq!(parse_opencode("┌  Credentials ~/.local/share/opencode/auth.json\n│\n└  2 credentials\n"), Some((true, Some("2 providers".into()))));
        assert_eq!(parse_opencode("└  1 credential"), Some((true, Some("1 provider".into()))));
        assert_eq!(parse_opencode("\u{1b}[90m└\u{1b}[0m  0 credentials"), Some((false, None)));
        assert_eq!(parse_opencode("unrecognised output"), None);
    }

    #[test]
    fn opencode_json_connections() {
        let one = r#"[{"id":"opencode","name":"OpenCode","connections":[{"type":"credential","id":"cred_1","label":"Free","method":"oauth"}]}]"#;
        assert_eq!(parse_opencode(one), Some((true, Some("OpenCode".into()))));
        let two = r#"[{"id":"a","name":"A","connections":[{}]},{"id":"b","connections":[{}]},{"id":"c","connections":[]}]"#;
        assert_eq!(parse_opencode(two), Some((true, Some("2 providers".into()))));
        assert_eq!(parse_opencode("[]"), Some((false, None)));
    }

    #[test]
    fn claude_fields_match_the_settings_table() {
        let json = r#"{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","email":"me@example.com","orgName":"Me's Organization","subscriptionType":"pro"}"#;
        let rows: Vec<(String, String)> = fields_of(AgentProvider::Claude, json).into_iter().map(|f| (f.label, f.value)).collect();
        assert_eq!(
            rows,
            vec![
                ("Provider".to_string(), "Anthropic API".to_string()),
                ("Login method".to_string(), "Claude Pro account".to_string()),
                ("Organization".to_string(), "Me's Organization".to_string()),
                ("Email".to_string(), "me@example.com".to_string()),
            ]
        );
    }

    #[test]
    fn codex_and_opencode_fields() {
        let codex = fields_of(AgentProvider::Codex, "Logged in using ChatGPT");
        assert_eq!(codex, vec![field("Login method", "ChatGPT account")]);
        let key = fields_of(AgentProvider::Codex, "Logged in using an API key - sk-***");
        assert_eq!(key, vec![field("Login method", "API key")]);
        assert!(fields_of(AgentProvider::Codex, "Not logged in").is_empty());
        assert_eq!(fields_of(AgentProvider::Opencode, "└  2 credentials"), vec![field("Connected", "2 providers")]);
    }

    #[test]
    fn agy_usage_reads_signed_in_and_signed_out() {
        let signed_in = "Gemini Models\tWeekly Limit Remaining\t100%\t2026-12-14T07:59:47Z\n";
        assert_eq!(parse_agy(signed_in), Some((true, Some("Google account".into()))));
        assert_eq!(
            fields_of(AgentProvider::Gemini, signed_in),
            vec![field("Login method", "Google account"), field("Gemini Models", "100% of the limit left")]
        );
        let signed_out = "Error: Please sign in to view account usage. Launch the CLI without arguments to sign in.\n";
        assert_eq!(parse_agy(signed_out), Some((false, None)));
        assert_eq!(parse_agy("something unexpected"), None);
    }

    #[test]
    fn sign_in_commands() {
        assert_eq!(sign_in_args(AgentProvider::Claude), Some(vec!["auth".into(), "login".into()]));
        assert_eq!(sign_in_args(AgentProvider::Codex), Some(vec!["login".into()]));
        assert_eq!(sign_in_args(AgentProvider::Opencode), Some(vec!["auth".into(), "login".into()]));
        assert_eq!(sign_in_args(AgentProvider::Gemini), Some(vec![]), "agy signs in when launched bare");
    }
}
