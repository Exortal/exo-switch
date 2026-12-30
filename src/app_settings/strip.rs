//! Takes Exo's own entries out of an app's settings when there is no history to
//! go back through, such as for apps connected by an older Exo version.
//! What Exo replaced back then (the app's own default model) can't be known.

use super::merge::{blocks, join_blocks, parse_json, parse_toml, write_json, Format};
use crate::config::EXO_CLAUDE_DESKTOP_PROFILE_ID;
use regex::Regex;
use serde_json::{Map, Value};
use std::sync::OnceLock;
use toml_edit::{Item, TableLike};

const LOCAL_KEY: &str = "exo-local-key";
const PROVIDER: &str = "exoproxy";

fn is_exo_url(text: &str) -> bool {
    static URL: OnceLock<Regex> = OnceLock::new();
    URL.get_or_init(|| {
        Regex::new(r#"(?i)(?:^|[\s"'=:])(?:https?://)?(?:127\.0\.0\.1|localhost|\[::1\]):\d+/p/"#)
            .expect("valid regex")
    })
    .is_match(text)
}

/// Does this text still send the app to Exo?
pub fn mentions_exo(text: &str) -> bool {
    text.contains(LOCAL_KEY)
        || text.contains(PROVIDER)
        || text.contains(EXO_CLAUDE_DESKTOP_PROFILE_ID)
        || is_exo_url(text)
}

pub fn strip(app: &str, format: Format, text: &str) -> Result<Option<String>, String> {
    Ok(match format {
        Format::Var => None,
        Format::Text => Some(text.to_string()),
        Format::Json => {
            let mut doc = parse_json(text)?;
            strip_named_json(app, &mut doc);
            strip_map(&mut doc);
            Some(write_json(&doc))
        }
        Format::Toml => {
            let mut doc = parse_toml(text)?;
            strip_toml(doc.as_table_mut());
            Some(doc.to_string())
        }
        Format::Yaml => Some(strip_yaml(&text.replace("\r\n", "\n"))),
        Format::Lines => Some(strip_lines(text)),
    })
}

fn has_text(map: &Map<String, Value>, key: &str, test: impl Fn(&str) -> bool) -> bool {
    map.get(key).and_then(Value::as_str).is_some_and(test)
}

fn remove(map: &mut Map<String, Value>, keys: &[&str]) {
    for key in keys {
        map.shift_remove(*key);
    }
}

/// Settings that only make sense together with Exo but don't name it themselves.
fn strip_named_json(app: &str, doc: &mut Map<String, Value>) {
    match app {
        "claude" => {
            let env = doc.get_mut("env").and_then(Value::as_object_mut);
            if let Some(env) = env.filter(|e| has_text(e, "ANTHROPIC_BASE_URL", is_exo_url)) {
                remove(
                    env,
                    &[
                        "ANTHROPIC_BASE_URL",
                        "ANTHROPIC_AUTH_TOKEN",
                        "ANTHROPIC_MODEL",
                        "ANTHROPIC_DEFAULT_MODEL",
                        "ANTHROPIC_DEFAULT_SONNET_MODEL",
                        "ANTHROPIC_DEFAULT_OPUS_MODEL",
                        "ANTHROPIC_DEFAULT_HAIKU_MODEL",
                        crate::wiring::CLAUDE_MODEL_DISCOVERY,
                    ],
                );
                let empty = env.is_empty();
                remove(doc, &["model", "availableModels"]);
                if empty {
                    remove(doc, &["env"]);
                }
            }
        }
        "agy" => {
            let exo = doc.get("gateway").and_then(Value::as_object);
            if exo.is_some_and(|g| has_text(g, "apiKey", |k| k == LOCAL_KEY)) {
                remove(doc, &["gateway", "models"]);
            }
        }
        "deepseek" if has_text(doc, "api_key", |k| k == LOCAL_KEY) => {
            remove(doc, &["base_url", "api_key", "model", "models"]);
        }
        "pi" if has_text(doc, "defaultProvider", |p| p == PROVIDER) => {
            remove(doc, &["defaultProvider", "defaultModel"]);
        }
        "codebuddy" if has_text(doc, "model", |m| m.starts_with("custom-local:")) => {
            remove(doc, &["model"]);
        }
        "b3code" => crate::b3code::strip(doc, is_exo_url),
        "workbuddy" if has_text(doc, "model", |m| m.starts_with("exo:")) => {
            remove(doc, &["model"]);
        }
        _ => {}
    }
}

fn is_exo_value(value: &Value) -> bool {
    match value {
        Value::String(s) => {
            s == EXO_CLAUDE_DESKTOP_PROFILE_ID || s.starts_with(&format!("{PROVIDER}/"))
        }
        Value::Object(map) => {
            map.get("exoManaged").and_then(Value::as_bool) == Some(true)
                || ["id", "name", "provider", "providerId"].iter().any(|k| {
                    has_text(map, k, |v| {
                        v == PROVIDER || v == EXO_CLAUDE_DESKTOP_PROFILE_ID
                    })
                })
        }
        _ => false,
    }
}

fn strip_map(map: &mut Map<String, Value>) {
    map.shift_remove(PROVIDER);
    let keys: Vec<String> = map.keys().cloned().collect();
    for key in keys {
        let Some(value) = map.get_mut(&key) else {
            continue;
        };
        let was_empty = is_empty(value);
        let drop = is_exo_value(value) || {
            match value {
                Value::Object(inner) => strip_map(inner),
                Value::Array(items) => items.retain(|v| !is_exo_value(v)),
                _ => {}
            }
            !was_empty && is_empty(value)
        };
        if drop {
            map.shift_remove(&key);
        }
    }
}

fn is_empty(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.is_empty(),
        Value::Array(items) => items.is_empty(),
        _ => false,
    }
}

fn text_of<'a>(table: &'a dyn TableLike, key: &str) -> &'a str {
    table.get(key).and_then(Item::as_str).unwrap_or_default()
}

fn strip_toml(root: &mut dyn TableLike) {
    let mut dropped: Vec<String> = Vec::new();
    for group in ["model_providers", "providers", "models", "model"] {
        let Some(table) = root.get_mut(group).and_then(Item::as_table_like_mut) else {
            continue;
        };
        let ours: Vec<String> = table
            .iter()
            .filter(|(_, item)| {
                item.as_table_like().is_some_and(|t| {
                    text_of(t, "api_key") == LOCAL_KEY
                        || text_of(t, "env_key") == "EXO_PROXY_KEY"
                        || text_of(t, "provider") == PROVIDER
                })
            })
            .map(|(name, _)| name.to_string())
            .collect();
        for name in &ours {
            table.remove(name);
        }
        if !ours.is_empty() && table.is_empty() {
            root.remove(group);
        }
        dropped.extend(ours);
    }
    if dropped.is_empty() {
        return;
    }
    let points_at_dropped = |name: &str| dropped.iter().any(|d| d == name);
    if points_at_dropped(text_of(root, "default_model")) {
        root.remove("default_model");
    }
    if points_at_dropped(text_of(root, "model_provider")) {
        for key in ["model_provider", "model", "model_auto_compact_token_limit"] {
            root.remove(key);
        }
        if text_of(root, "model_catalog_json").ends_with("exo_model_catalog.json") {
            root.remove("model_catalog_json");
        }
    }
    if let Some(models) = root.get_mut("models").and_then(Item::as_table_like_mut) {
        if points_at_dropped(text_of(models, "default")) {
            models.remove("default");
            if models.is_empty() {
                root.remove("models");
            }
        }
    }
}

fn strip_yaml(text: &str) -> String {
    let all = blocks(text);
    let is_ours = |name: &str| all.iter().any(|(n, body)| n == name && mentions_exo(body));
    let default_is_ours = is_ours("defaultProvider");
    let mut kept: Vec<(String, String)> = Vec::new();
    for (name, body) in &all {
        let drop = match name.as_str() {
            "model" | "defaultModel" | "defaultProvider" => {
                mentions_exo(body) || (default_is_ours && name == "defaultModel")
            }
            _ => name.starts_with("- ") && mentions_exo(body),
        };
        // Comments above a block may be the user's.
        let (comments, body) = split_comments(body);
        if drop {
            kept.push((String::new(), comments));
            continue;
        }
        let body = if name.is_empty() || !mentions_exo(&body) {
            body
        } else {
            strip_children(&body)
        };
        kept.push((name.clone(), comments + &body));
    }
    join_blocks(&kept)
}

fn split_comments(block: &str) -> (String, String) {
    let is_comment = |l: &&str| l.trim().is_empty() || l.starts_with('#');
    let split = block
        .split_inclusive('\n')
        .take_while(is_comment)
        .map(str::len)
        .sum();
    (block[..split].to_string(), block[split..].to_string())
}

/// Removes Exo's children from one top-level block, and the block if none are left.
fn strip_children(block: &str) -> String {
    let indent = |l: &str| l.len() - l.trim_start().len();
    let is_content = |l: &str| !l.trim().is_empty() && !l.trim_start().starts_with('#');
    let mut lines = block.lines();
    let header = lines.next().unwrap_or_default();
    let mut children: Vec<String> = Vec::new();
    let mut level = None;
    for line in lines {
        let starts = is_content(line) && indent(line) <= *level.get_or_insert(indent(line));
        if starts || children.is_empty() {
            children.push(String::new());
        }
        if let Some(child) = children.last_mut() {
            child.push_str(line);
            child.push('\n');
        }
    }
    children.retain(|c| !mentions_exo(c));
    if !children.iter().any(|c| c.lines().any(is_content)) {
        return String::new();
    }
    format!("{header}\n{}", children.concat())
}

fn strip_lines(text: &str) -> String {
    let text = text.replace("\r\n", "\n");
    let routed = is_exo_url(&text);
    let kept: Vec<&str> = text
        .lines()
        .filter(|l| {
            let model = l.starts_with("GEMINI_MODEL=") || l.starts_with("OPENAI_MODEL=");
            !mentions_exo(l) && !(routed && model)
        })
        .collect();
    if kept.is_empty() {
        return String::new();
    }
    format!("{}\n", kept.join("\n"))
}

#[test]
fn ipv6_wiring_is_recognized_without_matching_lookalike_hosts() {
    assert!(mentions_exo("url = \"http://[::1]:8792/p/selected/v1\""));
    assert!(mentions_exo("HTTP://LOCALHOST:8791/p/selected"));
    for other in [
        "https://notlocalhost:8791/p/p",
        "http://1127.0.0.1:8791/p/p",
        "https://example.test/localhost:8791/p/p",
        "http://[::1]:8080/v1",
    ] {
        assert!(!mentions_exo(other), "{other}");
    }
    let json =
        r#"{"env":{"ANTHROPIC_BASE_URL":"http://[::1]:8793/p/p","OTHER":"keep"},"theme":"dark"}"#;
    let cleaned = strip("claude", Format::Json, json).unwrap().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&cleaned).unwrap(),
        serde_json::json!({"env":{"OTHER":"keep"},"theme":"dark"})
    );
}
