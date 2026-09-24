//! tty7's takeover of Pi's provider catalog: `~/.pi/agent/models.json`.
//!
//! cc-switch used to own that file; with it retired, tty7 is the manager of
//! what Pi can see. Every routable provider is published there under its
//! [`AgentProvider::pi_provider_id`] — the same `tty7-<slug>` id the pane
//! routes have always registered under — so any Pi process, a tty7 pane or
//! a bare shell, lists and can pick those models in `/model`. Two rules
//! keep the file honest while other hands may still touch it: entries
//! outside the `tty7-` namespace are preserved verbatim (a hand-added
//! provider is not ours to delete), and the dead `cc-switch-*` legacy is
//! cleared on every sync — its base URL is the local proxy that died with
//! the app, and a model that cannot route should not be selectable.
//!
//! What this catalog does NOT decide: routing. The pane-local route
//! (`agent_hooks::prewrite_pane_selection`, bridge `applyRoute`) still switches
//! each Pi process to the sidebar's choice, and a model picked inside
//! Pi's own `/model` stays inside that session. The catalog only says
//! what is selectable, everywhere.

use std::path::{Path, PathBuf};

use crate::core::agent_provider::AgentProvider;

/// The Pi agent root: `~/.pi/agent`, the parent of the extension dir the
/// bridge polls (`agent_hooks::pi_extension_dir`).
fn pi_agent_dir() -> Option<PathBuf> {
    Some(
        crate::core::agent_hooks::home_dir()?
            .join(".pi")
            .join("agent"),
    )
}

/// The `models.json` model entries for one provider: the same shape the
/// bridge's pane-local fallback registration builds, so the catalog and a
/// registered route describe the same model the same way. Costs are zero
/// because a relay's pricing is not knowable from its endpoint; the
/// context window is the provider's bucket (`AgentProvider::context`).
///
/// The union of the fallback list and the user's checked set — deliberately
/// NOT the checked set alone: the sidebar only offers what is checked, but
/// the catalog is what a bare `pi`'s /model lists, and curation is a
/// sidebar preference, not a promise to hide models from Pi itself. A
/// checked id the fallback never carried still publishes (hand-typed names
/// route from bare `pi` too).
fn pi_model_entries(provider: &AgentProvider) -> serde_json::Value {
    let window = provider.context_window_tokens();
    let mut seen = std::collections::HashSet::new();
    provider
        .models
        .iter()
        .chain(provider.visible_models.iter().flatten())
        .map(String::as_str)
        .map(str::trim)
        .filter(|m| !m.is_empty() && seen.insert(m.to_string()))
        .map(|m| {
            serde_json::json!({
                "id": m,
                "name": m,
                "reasoning": true,
                "input": ["text", "image"],
                "cost": {
                    "input": 0,
                    "output": 0,
                    "cacheRead": 0,
                    "cacheWrite": 0,
                },
                "contextWindow": window,
                "maxTokens": u64::min(64000, window),
            })
        })
        .collect::<Vec<_>>()
        .into()
}

/// Publish tty7's routable providers into Pi's `models.json`.
///
/// Merge rules, in order: keep every entry outside `tty7-`/`cc-switch`
/// untouched; drop the `cc-switch-*` legacy; replace each `tty7-*` entry
/// with the current record; drop `tty7-*` entries whose provider is gone
/// or no longer routable. A file that exists but does not parse — or does
/// not hold a `providers` object — is left entirely alone: rewriting it
/// could destroy data this sync cannot see. Returns whether the file on
/// disk changed, so a no-op sync never bumps the mtime Pi might key on.
pub fn sync_models_json(agent_dir: &Path, providers: &[AgentProvider]) -> bool {
    let path = agent_dir.join("models.json");
    let prior = std::fs::read_to_string(&path).ok();
    let mut root = match prior
        .as_deref()
        .map(serde_json::from_str::<serde_json::Value>)
    {
        Some(Ok(value)) => value,
        // An unparseable file is not ours to replace.
        Some(Err(_)) => return false,
        None => serde_json::json!({ "providers": {} }),
    };
    let Some(table) = root.get_mut("providers").and_then(|p| p.as_object_mut()) else {
        return false;
    };
    table.retain(|key, _| !key.starts_with("tty7-") && !key.starts_with("cc-switch"));
    let mut published = false;
    for provider in providers.iter().filter(|p| p.routable()) {
        // A provider with no models would publish an empty group: nothing
        // to pick, so the entry is skipped. Two providers slugging to the
        // same id collide the way they always did — the last wins; the
        // sidebar matches Pi's reports by the same id either way.
        let models = pi_model_entries(provider);
        if models.as_array().is_some_and(Vec::is_empty) {
            continue;
        }
        table.insert(
            provider.pi_provider_id(),
            serde_json::json!({
                "baseUrl": provider.base_url.trim(),
                "apiKey": provider.api_key.trim(),
                "api": provider.format.pi_api(),
                "models": models,
            }),
        );
        published = true;
    }
    // A catalog with nothing of ours in it and nothing to clean up: leave
    // a missing file missing rather than publish an empty shell.
    if prior.is_none() && !published {
        return false;
    }
    let rendered = format!(
        "{}\n",
        serde_json::to_string_pretty(&root).unwrap_or_default()
    );
    if prior.as_deref() == Some(rendered.as_str()) {
        return false;
    }
    std::fs::create_dir_all(agent_dir).is_ok()
        && crate::core::config::write_atomic_private(&path, rendered.as_bytes()).is_ok()
}

/// Point Pi's startup defaults at the effective selection, so a bare `pi`
/// outside tty7 starts on the sidebar's choice instead of whatever
/// cc-switch left behind. Surgical replace of the two fields, preserving
/// every other key and the file's formatting (the `theme` sync in
/// `model_bar` works the same way). A `settings.json` missing either key
/// is left alone: Pi writes the pair itself the first time `/model` saves
/// with Ctrl+S, and inventing JSON structure here is not worth the edge.
pub fn write_pi_defaults(agent_dir: &Path, provider_id: &str, model: &str) -> bool {
    let path = agent_dir.join("settings.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return false;
    };
    let Some(rewritten) = replace_json_string_field(&text, "defaultProvider", provider_id)
        .and_then(|next| replace_json_string_field(&next, "defaultModel", model))
    else {
        return false;
    };
    if rewritten == text {
        return false;
    }
    std::fs::write(&path, rewritten.as_bytes()).is_ok()
}

/// Replace the string value of one top-level-looking `"key": "value"`
/// pair. The first occurrence wins, like the `theme` regex before it: a
/// settings.json written by Pi or cc-switch has these keys exactly once,
/// and a value embedding the same text is not a shape this file has.
fn replace_json_string_field(text: &str, key: &str, value: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = text.find(&needle)?;
    let bytes = text.as_bytes();
    let mut i = start + needle.len();
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if bytes.get(i) != Some(&b':') {
        return None;
    }
    i += 1;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if bytes.get(i) != Some(&b'"') {
        return None;
    }
    let value_start = i + 1;
    let value_end = value_start + text[value_start..].find('"')?;
    // The serialized form is quoted and escaped; the opening quote is
    // already on `out` from the slice, so only the inner part is taken.
    let escaped = serde_json::to_string(value).unwrap_or_default();
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..value_start]);
    out.push_str(&escaped[1..escaped.len().saturating_sub(1)]);
    out.push_str(&text[value_end..]);
    Some(out)
}

/// Sync the catalog and Pi's startup defaults from the on-disk config.
///
/// One entry point for launch, model picks, and provider edits, so the
/// three can never drift apart. Reloads the config rather than taking it
/// as a parameter: every caller has just saved, the same stance
/// `prewrite_pane_selection` takes. Pane routing is not touched here.
pub fn sync_pi_catalog() {
    // Tests run on the developer's real machine; this must not rewrite
    // the live ~/.pi/agent from a test process.
    if cfg!(test) {
        return;
    }
    let Some(dir) = pi_agent_dir() else {
        return;
    };
    let cfg = crate::core::config::Config::load();
    sync_models_json(&dir, &cfg.agent_providers);
    if let Some((provider, model)) = cfg.effective_agent_model() {
        write_pi_defaults(&dir, &provider.pi_provider_id(), model);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(id: &str, name: &str, key: &str, models: &[&str]) -> AgentProvider {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "name": name,
            "base_url": "https://relay.example/v1",
            "api_key": key,
            "format": "open_ai_chat",
            "context": "200k",
            "models": models,
        }))
        .unwrap()
    }

    /// The catalog publishes the union of the fallback list and the checked
    /// set — curation narrows the SIDEBAR, never what a bare `pi` can pick —
    /// and dedupes the overlap so a checked preset model appears once.
    #[test]
    fn catalog_publishes_the_union_of_fallback_and_curation() {
        let dir = scratch("union");
        let mut curated = provider(
            "3fa2b100-0000-0000-0000-000000000000",
            "Relay",
            "sk-1",
            &["gpt-5.6-sol", "gpt-5.6-luna"],
        );
        curated.visible_models = Some(vec!["gpt-5.6-sol".into(), "hand-typed".into()]);
        assert!(sync_models_json(&dir, &[curated]));
        let after: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("models.json")).unwrap())
                .unwrap();
        let ids: Vec<&str> = after["providers"]["tty7-relay-3fa2b1"]["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            ["gpt-5.6-sol", "gpt-5.6-luna", "hand-typed"],
            "checked extras publish, overlap does not duplicate"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("tty7-pi-models-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The whole merge contract in one pass: foreign entries survive,
    /// cc-switch legacy is cleared, tty7 entries are published exactly,
    /// keyless providers are not, and a second run changes nothing.
    #[test]
    fn catalog_sync_merges_claims_and_is_idempotent() {
        let dir = scratch("merge");
        std::fs::write(
            dir.join("models.json"),
            r#"{
  "providers": {
    "hand-added": { "baseUrl": "http://x", "apiKey": "k" },
    "cc-switch-anthropic": { "baseUrl": "http://127.0.0.1:15721" },
    "tty7-stale": { "baseUrl": "http://old" }
  }
}"#,
        )
        .unwrap();
        let providers = vec![
            provider(
                "3fa2b100-0000-0000-0000-000000000000",
                "福诺-GPT",
                "sk-1",
                &["gpt-5.6-sol", " gpt-5.6-luna ", ""],
            ),
            provider(
                "beef0000-0000-0000-0000-000000000000",
                "No Key",
                "",
                &["some-model"],
            ),
        ];
        assert!(sync_models_json(&dir, &providers), "first pass writes");

        let after: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("models.json")).unwrap())
                .unwrap();
        let table = after["providers"].as_object().unwrap();
        assert!(table.contains_key("hand-added"), "foreign survives");
        assert!(!table.contains_key("cc-switch-anthropic"), "legacy cleared");
        assert!(!table.contains_key("tty7-stale"), "stale claim dropped");
        assert!(
            !table.contains_key("tty7-no-key-beef00"),
            "keyless provider not published"
        );
        let ours = &table["tty7-gpt-3fa2b1"];
        assert_eq!(ours["baseUrl"], "https://relay.example/v1");
        assert_eq!(ours["apiKey"], "sk-1");
        assert_eq!(ours["api"], "openai-completions");
        let ids: Vec<&str> = ours["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["gpt-5.6-sol", "gpt-5.6-luna"], "blank lines dropped");
        assert_eq!(ours["models"][0]["contextWindow"], 200_000);
        assert_eq!(ours["models"][0]["maxTokens"], 64_000);

        assert!(
            !sync_models_json(&dir, &providers),
            "second pass is a no-op"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A broken models.json must come out untouched: the sync stands down
    /// rather than risk destroying entries it cannot parse.
    #[test]
    fn catalog_sync_never_touches_an_unparseable_file() {
        let dir = scratch("broken");
        let garbage = "{ not json";
        std::fs::write(dir.join("models.json"), garbage).unwrap();
        assert!(!sync_models_json(
            &dir,
            &[provider(
                "3fa2b100-0000-0000-0000-000000000000",
                "P",
                "k",
                &["m"],
            )]
        ));
        assert_eq!(
            std::fs::read_to_string(dir.join("models.json")).unwrap(),
            garbage
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The defaults takeover replaces exactly the two cc-switch fields and
    /// leaves the rest of settings.json byte-identical around them.
    #[test]
    fn pi_defaults_replace_only_the_two_fields() {
        let dir = scratch("defaults");
        std::fs::write(
            dir.join("settings.json"),
            r#"{
  "defaultProvider": "cc-switch-anthropic",
  "defaultModel": "glm-5.3",
  "theme": "light"
}"#,
        )
        .unwrap();
        assert!(write_pi_defaults(&dir, "tty7-gpt", "gpt-5.6-sol"));
        let text = std::fs::read_to_string(dir.join("settings.json")).unwrap();
        assert!(text.contains("\"defaultProvider\": \"tty7-gpt\""));
        assert!(text.contains("\"defaultModel\": \"gpt-5.6-sol\""));
        assert!(text.contains("\"theme\": \"light\""), "neighbour kept");
        assert!(
            !text.contains("cc-switch") && !text.contains("glm-5.3"),
            "old values gone"
        );
        // A missing key means no write at all.
        std::fs::write(dir.join("settings.json"), r#"{ "theme": "dark" }"#).unwrap();
        assert!(!write_pi_defaults(&dir, "tty7-gpt", "gpt-5.6-sol"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
