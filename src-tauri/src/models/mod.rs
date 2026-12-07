//! Model choices for each agent provider, for the topology inspector's model dropdown.
//!
//! Where a CLI can tell us what it offers, that is the source of truth: Codex prints its model
//! catalog, Antigravity (`agy`) lists the models the signed-in account can use, and OpenCode has
//! a `models` command. Claude Code cannot list models, so it gets a curated list of every current
//! Claude model plus aliases that follow the latest of each family. The dropdown always keeps a
//! "Custom…" entry, so a model missing here can still be typed in.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Serialize;
use tokio::process::Command;

use crate::graph::AgentProvider;

const LIST_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct ModelOption {
    /// The value passed to the CLI's model flag.
    pub id: String,
    pub label: String,
    /// A short hint shown beside the label.
    pub note: Option<String>,
}

fn option(id: &str, label: &str, note: Option<&str>) -> ModelOption {
    ModelOption { id: id.into(), label: label.into(), note: note.map(str::to_string) }
}

/// Claude Code cannot list models, so this is every current Claude model it can run. The aliases
/// come first: Claude Code resolves each to the latest model of its family, so they stay correct
/// as new models ship. Mythos models are limited to verified organizations.
pub fn claude_models() -> Vec<ModelOption> {
    vec![
        option("fable", "Fable (latest)", Some("follows the newest Fable")),
        option("opus", "Opus (latest)", Some("follows the newest Opus")),
        option("sonnet", "Sonnet (latest)", Some("follows the newest Sonnet")),
        option("haiku", "Haiku (latest)", Some("follows the newest Haiku")),
        option("claude-fable-5-2", "Fable 5.2", Some("most capable")),
        option("claude-mythos-5-2", "Mythos 5.2", Some("verified organizations only")),
        option("claude-fable-5-1", "Fable 5.1", None),
        option("claude-mythos-5-1", "Mythos 5.1", Some("verified organizations only")),
        option("claude-fable-5", "Fable 5", None),
        option("claude-opus-5-5", "Opus 5.5", None),
        option("claude-opus-5", "Opus 5", None),
        option("claude-opus-4-8", "Opus 4.8", None),
        option("claude-opus-4-7", "Opus 4.7", None),
        option("claude-opus-4-6", "Opus 4.6", None),
        option("claude-sonnet-5-5", "Sonnet 5.5", Some("balanced")),
        option("claude-sonnet-5", "Sonnet 5", None),
        option("claude-sonnet-4-6", "Sonnet 4.6", None),
        option("claude-haiku-5-5", "Haiku 5.5", Some("fastest and cheapest")),
        option("claude-haiku-4-5", "Haiku 4.5", None),
    ]
}

/// Shown for OpenCode when `opencode models` is unavailable, so its dropdown is never empty.
/// OpenCode names models `provider/model`. Kept to the four models it offered before the Claude
/// list grew, so OpenCode's choices are unchanged.
pub fn opencode_fallback_models() -> Vec<ModelOption> {
    vec![
        option("anthropic/claude-fable-5-2", "Fable 5.2", Some("most capable")),
        option("anthropic/claude-opus-5-5", "Opus 5.5", None),
        option("anthropic/claude-sonnet-5-5", "Sonnet 5.5", Some("balanced")),
        option("anthropic/claude-haiku-5-5", "Haiku 5.5", Some("fastest and cheapest")),
    ]
}

/// Fallback when `agy models` is unavailable, so the dropdown is never empty. Mirrors the
/// Hydrogen family `agy models` lists, plus the Neon default.
pub fn gemini_models() -> Vec<ModelOption> {
    vec![
        option("gemini-4-hydrogen-high", "Gemini 4 Hydrogen (High)", None),
        option("gemini-4-hydrogen-medium", "Gemini 4 Hydrogen (Medium)", None),
        option("gemini-4-hydrogen-low", "Gemini 4 Hydrogen (Low)", None),
        option("gemini-4-neon", "Gemini 4 Neon", Some("default")),
    ]
}

/// `agy models` prints one `id<TAB>label` line per model the signed-in account can use. Lines
/// without a tab, such as a status header, are skipped.
pub fn parse_agy_models(text: &str) -> Vec<ModelOption> {
    let mut seen = std::collections::HashSet::new();
    text.lines()
        .filter_map(|line| {
            let (id, label) = line.split_once('\t')?;
            let (id, label) = (id.trim(), label.trim());
            let valid = !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || "/-_.:".contains(c));
            if !valid {
                return None;
            }
            Some(option(id, if label.is_empty() { id } else { label }, None))
        })
        .filter(|model| seen.insert(model.id.clone()))
        .collect()
}

/// Models from Codex's `models_cache.json`: the ones its own picker lists, in its own order.
pub fn parse_codex_cache(json: &str) -> Vec<ModelOption> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return vec![];
    };
    let Some(models) = value.get("models").and_then(|m| m.as_array()) else {
        return vec![];
    };
    let mut listed: Vec<(i64, ModelOption)> = models
        .iter()
        .filter(|model| model.get("visibility").and_then(|v| v.as_str()) == Some("list"))
        .filter_map(|model| {
            let slug = model.get("slug")?.as_str()?.trim();
            if slug.is_empty() {
                return None;
            }
            let label = model.get("display_name").and_then(|v| v.as_str()).filter(|l| !l.is_empty()).unwrap_or(slug);
            let priority = model.get("priority").and_then(|v| v.as_i64()).unwrap_or(i64::MAX);
            Some((priority, option(slug, label, None)))
        })
        .collect();
    listed.sort_by_key(|(priority, _)| *priority);
    listed.into_iter().map(|(_, model)| model).collect()
}

/// `opencode models` prints one `provider/model` per line.
pub fn parse_opencode_models(text: &str) -> Vec<ModelOption> {
    let mut seen = std::collections::HashSet::new();
    text.lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty()
                && line.contains('/')
                && !line.contains(char::is_whitespace)
                && line.chars().all(|c| c.is_ascii_alphanumeric() || "/-_.:".contains(c))
        })
        .filter(|line| seen.insert(line.to_string()))
        .map(|line| option(line, line, None))
        .collect()
}

fn codex_cache_path(home: &Path) -> PathBuf {
    match std::env::var_os("CODEX_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir).join("models_cache.json"),
        _ => home.join(".codex").join("models_cache.json"),
    }
}

/// Runs `<binary> <args>` and returns its stdout. `None` when there is no binary, the command
/// fails, or it runs past `LIST_TIMEOUT`.
async fn run_cli(binary: Option<&Path>, args: &[&str]) -> Option<String> {
    run_cli_with(binary, args, &[]).await
}

async fn run_cli_with(binary: Option<&Path>, args: &[&str], env: &[(String, String)]) -> Option<String> {
    let mut command = Command::new(binary?);
    command.args(args).envs(env.iter().map(|(k, v)| (k, v))).env("NO_COLOR", "1").stdin(Stdio::null()).kill_on_drop(true);
    match tokio::time::timeout(LIST_TIMEOUT, command.output()).await {
        Ok(Ok(output)) if output.status.success() => Some(String::from_utf8_lossy(&output.stdout).into_owned()),
        _ => None,
    }
}

/// The models to offer for `provider`. `binary` is the provider CLI, when installed. An empty
/// list means "none known": the dropdown then offers Default and Custom only.
pub async fn list_models(provider: AgentProvider, binary: Option<&Path>, home: &Path) -> Vec<ModelOption> {
    match provider {
        AgentProvider::Claude => claude_models(),
        AgentProvider::Gemini => {
            // With a saved API key `agy` lists the Gemini API's models, which differ from an account's.
            // The first key read may wait on the credential store, so it runs off the async workers.
            let (mut args, env) = tokio::task::spawn_blocking(|| (crate::auth::gemini_key::agy_args(), crate::auth::gemini_key::agy_env()))
                .await
                .unwrap_or_default();
            args.push("models".into());
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let discovered = run_cli_with(binary, &args, &env).await.map(|text| parse_agy_models(&text)).unwrap_or_default();
            if discovered.is_empty() { gemini_models() } else { discovered }
        }
        AgentProvider::Codex => {
            // `codex debug models` renders the same catalog the CLI itself uses, so it is current
            // even when the cache has not been refreshed since a new model shipped.
            let live = run_cli(binary, &["debug", "models"])
                .await
                .map(|text| parse_codex_cache(&text))
                .unwrap_or_default();
            if !live.is_empty() {
                return live;
            }
            std::fs::read_to_string(codex_cache_path(home))
                .map(|text| parse_codex_cache(&text))
                .unwrap_or_default()
        }
        AgentProvider::Opencode => {
            let discovered =
                run_cli(binary, &["models"]).await.map(|text| parse_opencode_models(&text)).unwrap_or_default();
            if discovered.is_empty() { opencode_fallback_models() } else { discovered }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_list_has_every_current_model_and_latest_aliases() {
        let ids: Vec<String> = claude_models().into_iter().map(|m| m.id).collect();
        let unique: std::collections::HashSet<&String> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len(), "no duplicate ids");
        for id in ["fable", "opus", "sonnet", "haiku", "claude-haiku-5-5", "claude-opus-4-6", "claude-haiku-4-5"] {
            assert!(ids.iter().any(|known| known == id), "missing {id}");
        }
        assert!(ids.iter().all(|id| !id.contains('/')), "Claude Code takes bare ids, not provider/model");
    }

    #[test]
    fn agy_output_lists_models_and_skips_the_header() {
        let text = "Fetching available models...\n\
            gemini-4-hydrogen-high\tGemini 4 Hydrogen (High)\n\
            gemini-3.8-flash-low\tGemini 3.8 Flash (Low)\n\
            gemini-4-hydrogen-high\tGemini 4 Hydrogen (High)\n\
            \n\
            bad id\tHas a space\n\
            gemini-no-label\t\n";
        let models = parse_agy_models(text);
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["gemini-4-hydrogen-high", "gemini-3.8-flash-low", "gemini-no-label"]);
        assert_eq!(models[0].label, "Gemini 4 Hydrogen (High)");
        assert_eq!(models[2].label, "gemini-no-label", "falls back to the id");
    }

    #[test]
    fn codex_cache_lists_visible_models_in_priority_order() {
        let json = r#"{"identity":"secret","models":[
            {"slug":"b-model","display_name":"B Model","visibility":"list","priority":2},
            {"slug":"hidden","display_name":"Hidden","visibility":"hide","priority":1},
            {"slug":"a-model","display_name":"A Model","visibility":"list","priority":1},
            {"slug":"no-name","visibility":"list","priority":3}
        ]}"#;
        let models = parse_codex_cache(json);
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["a-model", "b-model", "no-name"]);
        assert_eq!(models[0].label, "A Model");
        assert_eq!(models[2].label, "no-name", "falls back to the slug");
    }

    #[test]
    fn codex_cache_garbage_yields_no_models() {
        assert!(parse_codex_cache("not json").is_empty());
        assert!(parse_codex_cache(r#"{"models":"nope"}"#).is_empty());
        assert!(parse_codex_cache("{}").is_empty());
    }

    #[test]
    fn opencode_output_keeps_only_provider_model_lines() {
        let text = "anthropic/claude-sonnet-5-5\nopenai/gpt-6.2-sol\n\nLoading models...\nanthropic/claude-sonnet-5-5\n$(rm -rf)/x y\n";
        let ids: Vec<String> = parse_opencode_models(text).into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["anthropic/claude-sonnet-5-5", "openai/gpt-6.2-sol"]);
    }

    #[test]
    fn agy_output_skips_the_fetching_header_and_dedupes() {
        let text = "Fetching available models...\ngemini-4-hydrogen-high\tGemini 4 Hydrogen (High)\ngemini-4-hydrogen-low\tGemini 4 Hydrogen (Low)\ngemini-4-hydrogen-low\tGemini 4 Hydrogen (Low)\n";
        let ids: Vec<String> = parse_agy_models(text).into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["gemini-4-hydrogen-high", "gemini-4-hydrogen-low"]);
        let labels: Vec<String> = parse_agy_models(text).into_iter().map(|m| m.label).collect();
        assert_eq!(labels[0], "Gemini 4 Hydrogen (High)");
    }

    #[test]
    fn gemini_fallback_lists_the_hydrogen_family() {
        let ids: Vec<String> = gemini_models().into_iter().map(|m| m.id).collect();
        assert!(ids.contains(&"gemini-4-hydrogen-low".to_string()), "{ids:?}");
        assert!(ids.contains(&"gemini-4-hydrogen-high".to_string()), "{ids:?}");
    }

    #[tokio::test]
    async fn missing_codex_cache_is_empty_but_opencode_falls_back() {
        let home = tempfile::tempdir().unwrap();
        std::env::remove_var("CODEX_HOME");
        assert!(list_models(AgentProvider::Codex, None, home.path()).await.is_empty());
        let fallback = list_models(AgentProvider::Opencode, None, home.path()).await;
        assert_eq!(fallback.len(), 4);
        assert!(fallback.iter().all(|m| m.id.starts_with("anthropic/claude-")), "{fallback:?}");
        let gemini = list_models(AgentProvider::Gemini, None, home.path()).await;
        assert_eq!(gemini, gemini_models());
    }
}
