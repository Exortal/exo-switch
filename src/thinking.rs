//! How hard a model thinks. A level picked while giving an app a model is part of the
//! model's name (`exo/provider@high/model`), so it works in every app, and is written
//! here into each request the way the request's own format says it.

use crate::proxy::is_gemini_path;
use crate::wire::gemini::thinking_config;
use bytes::Bytes;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

pub const LEVELS: [&str; 6] = ["none", "low", "medium", "high", "xhigh", "max"];
/// The levels nearly every thinking model takes.
pub const COMMON: [&str; 3] = ["low", "medium", "high"];

/// Where the formats keep the level, or a token budget in its place.
const PLACES: [&str; 6] = [
    "/reasoning/effort",
    "/reasoning_effort",
    "/output_config/effort",
    "/generationConfig/thinkingConfig/thinkingLevel",
    "/generationConfig/thinkingConfig/thinkingBudget",
    "/thinking/budget_tokens",
];

pub fn level(name: &str) -> Option<&'static str> {
    LEVELS.into_iter().find(|level| *level == name)
}

/// False for the model families known not to think.
pub fn can_think(model: &str) -> bool {
    const PLAIN: [&str; 13] = [
        "gpt-3",
        "gpt-4",
        "claude-2",
        "claude-3",
        "gemini-1",
        "gemini-2.0",
        "llama",
        "embed",
        "whisper",
        "tts",
        "image",
        "moderation",
        "gemma-2",
    ];
    let model = model.to_ascii_lowercase();
    model.contains("claude-3-7")
        || model.contains("claude-3.7")
        || !PLAIN.iter().any(|part| model.contains(part))
}

/// Claude models that decide for themselves how much to think, given an effort.
pub fn is_adaptive_claude(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    if !model.contains("claude")
        || ["claude-3", "-4-5", "-4.5"]
            .iter()
            .any(|old| model.contains(old))
    {
        return false;
    }
    ["-4-6", "-4.6", "-4-7", "-4.7", "-4-8", "-4.8", "-5-", "-5."]
        .iter()
        .any(|v| model.contains(v))
        || model.ends_with("-5")
}

/// The effort Claude knows. These models refuse to turn thinking off, so "none" is "low".
pub fn claude_effort(level: &str) -> &'static str {
    match level {
        "none" | "minimal" | "low" => "low",
        "high" => "high",
        "xhigh" | "max" => "max",
        _ => "medium",
    }
}

/// The request with this level, whatever the app asked for itself.
pub fn set(body: &Bytes, path: &str, model: &str, level: &str) -> Bytes {
    let Ok(Value::Object(mut request)) = serde_json::from_slice::<Value>(body) else {
        return body.clone();
    };
    match path.trim_matches('/').to_ascii_lowercase().as_str() {
        "responses" => {
            object(&mut request, "reasoning").insert("effort".into(), json!(level));
        }
        "chat/completions" => {
            request.insert("reasoning_effort".into(), json!(level));
        }
        "messages" => set_messages(&mut request, model, level),
        _ if is_gemini_path(path) => {
            let wanted = thinking_config(model, level)["thinkingConfig"].take();
            let config = object(object(&mut request, "generationConfig"), "thinkingConfig");
            config.remove("thinkingLevel");
            config.remove("thinkingBudget");
            config.extend(wanted.as_object().cloned().unwrap_or_default());
        }
        _ => return body.clone(),
    }
    serde_json::to_vec(&request).map_or_else(|_| body.clone(), Bytes::from)
}

fn object<'a>(parent: &'a mut Map<String, Value>, key: &str) -> &'a mut Map<String, Value> {
    let value = parent.entry(key).or_insert_with(|| json!({}));
    if !value.is_object() {
        *value = json!({});
    }
    value.as_object_mut().expect("just made an object")
}

fn set_messages(request: &mut Map<String, Value>, model: &str, level: &str) {
    // Claude can't think when it is told which tool to use.
    let forced = matches!(
        request.get("tool_choice").and_then(|c| c["type"].as_str()),
        Some("any" | "tool")
    );
    if forced || !can_think(model) {
        return;
    }
    if is_adaptive_claude(model) {
        let thinking = object(request, "thinking");
        thinking.insert("type".into(), json!("adaptive"));
        thinking.remove("budget_tokens");
        object(request, "output_config").insert("effort".into(), json!(claude_effort(level)));
    } else if level == "none" {
        request.insert("thinking".into(), json!({ "type": "disabled" }));
        return;
    } else {
        let budget: u64 = match level {
            "low" => 2048,
            "medium" => 8192,
            "high" => 16384,
            "xhigh" => 24576,
            _ => 31999,
        };
        // The budget has to leave room for the answer, and be at least 1024.
        let most = request
            .get("max_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            / 4
            * 3;
        if most < 1024 {
            return;
        }
        let thinking = object(request, "thinking");
        thinking.insert("type".into(), json!("enabled"));
        thinking.insert("budget_tokens".into(), json!(budget.min(most)));
    }
    for sampling in ["temperature", "top_p", "top_k"] {
        request.remove(sampling);
    }
}

/// Whether a provider's answer is about the level and not something else.
fn is_refusal(status: u16, error: &str, place: &str) -> bool {
    if !matches!(status, 400 | 422) {
        return false;
    }
    let names: &[&str] = match place {
        "/reasoning/effort" => &["reasoning.effort", "reasoning/effort"],
        "/reasoning_effort" => &["reasoning_effort"],
        "/output_config/effort" => &["output_config.effort", "output_config/effort"],
        "/thinking/budget_tokens" => &["budget_tokens"],
        _ if place.ends_with("thinkingLevel") => &["thinkinglevel", "thinking_level"],
        _ => &["thinkingbudget", "thinking_budget"],
    };
    names.iter().any(|name| error.contains(name))
        && [
            "invalid",
            "unknown",
            "unsupported",
            "not supported",
            "not allowed",
            "bad ",
            "must be",
            "unrecognized",
            "unexpected",
        ]
        .iter()
        .any(|word| error.contains(word))
}

/// The next level down for the request, or none at all. Gives what was there too.
fn lower(body: &Bytes) -> Option<(&'static str, String, Bytes)> {
    let mut request: Value = serde_json::from_slice(body).ok()?;
    let place = PLACES
        .into_iter()
        .find(|p| request.pointer(p).is_some_and(|v| !v.is_null()))?;
    let value = request.pointer_mut(place)?;
    let had = if let Some(n) = value.as_u64() {
        n.to_string()
    } else {
        level(value.as_str()?)?.to_string()
    };
    let next = match had.as_str() {
        "max" | "xhigh" => Some("high"),
        _ => None,
    };
    match next {
        Some(next) => *value = json!(next),
        None if place == "/thinking/budget_tokens" => {
            request.as_object_mut()?.remove("thinking");
        }
        None => {
            let (parent, key) = place.rsplit_once('/')?;
            request.pointer_mut(parent)?.as_object_mut()?.remove(key);
        }
    }
    Some((place, had, Bytes::from(serde_json::to_vec(&request).ok()?)))
}

fn refused() -> &'static Mutex<HashSet<String>> {
    static REFUSED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    REFUSED.get_or_init(Default::default)
}

fn key(pid: &str, model: &str, place: &str, level: &str) -> String {
    format!("{pid:?}/{model:?}/{place}/{level}")
}

/// Leaves out the levels this provider has refused for the model before.
pub fn fit(pid: &str, model: &str, body: Bytes) -> Bytes {
    if refused().lock().map_or(true, |cache| cache.is_empty()) {
        return body;
    }
    let mut body = body;
    while let Some((place, had, less)) = lower(&body) {
        if !refused()
            .lock()
            .is_ok_and(|cache| cache.contains(&key(pid, model, place, &had)))
        {
            break;
        }
        body = less;
    }
    body
}

/// After a provider refused the level: the same request with less, to try once more.
pub fn retry(pid: &str, model: &str, status: u16, error: &str, body: &Bytes) -> Option<Bytes> {
    let (place, had, less) = lower(body)?;
    if place == "/reasoning_effort" && !matches!(had.as_str(), "max" | "xhigh") {
        // Unsupported Chat parameters are handled separately by the bridge.
        // Never drop an ordinary effort for an unrelated invalid value.
        return None;
    }
    if !is_refusal(status, error, place) {
        return None;
    }
    let mut cache = refused().lock().ok()?;
    if cache.len() >= 512 {
        cache.clear();
    }
    if pid.len() + model.len() <= 512 {
        cache.insert(key(pid, model, place, &had));
    }
    drop(cache);
    crate::config::trace_line(&format!(
        "THINKING        | pid={pid:<11} | {model} refused the level {had}, trying less"
    ));
    Some(less)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(path: &str, model: &str, level: &str, body: Value) -> Value {
        serde_json::from_slice(&set(&Bytes::from(body.to_string()), path, model, level)).unwrap()
    }

    #[test]
    fn every_format_gets_the_level_its_own_way() {
        let out = with(
            "responses",
            "gpt-6",
            "high",
            json!({ "reasoning": { "effort": "low", "summary": "auto" } }),
        );
        assert_eq!(
            out,
            json!({ "reasoning": { "effort": "high", "summary": "auto" } })
        );
        let out = with(
            "chat/completions/",
            "gpt-6",
            "xhigh",
            json!({ "messages": [] }),
        );
        assert_eq!(out, json!({ "messages": [], "reasoning_effort": "xhigh" }));
        let google = "models/gemini-3-pro:streamGenerateContent";
        let asked = json!({ "generationConfig": { "temperature": 1, "thinkingConfig": { "includeThoughts": true, "thinkingBudget": 5 } } });
        assert_eq!(
            with(google, "gemini-3-pro", "low", asked.clone()),
            json!({ "generationConfig": { "temperature": 1, "thinkingConfig": { "includeThoughts": true, "thinkingLevel": "low" } } })
        );
        let old = with(google, "gemini-2.5-pro", "medium", asked);
        assert_eq!(
            old["generationConfig"]["thinkingConfig"],
            json!({ "includeThoughts": true, "thinkingBudget": 8192 })
        );
        assert_eq!(
            with("embeddings", "m", "high", json!({ "input": "x" })),
            json!({ "input": "x" })
        );
        let broken = Bytes::from("not json");
        assert_eq!(set(&broken, "responses", "m", "high"), broken);
    }

    #[test]
    fn claude_gets_effort_or_a_budget_that_fits() {
        let asked = json!({ "max_tokens": 32000, "temperature": 0.5, "thinking": { "type": "enabled", "budget_tokens": 9 } });
        let new = with("messages", "claude-opus-5-6", "xhigh", asked.clone());
        assert_eq!(
            new,
            json!({ "max_tokens": 32000, "thinking": { "type": "adaptive" }, "output_config": { "effort": "max" } })
        );
        let old = with("messages", "claude-haiku-4-5", "high", asked.clone());
        assert_eq!(
            old,
            json!({ "max_tokens": 32000, "thinking": { "type": "enabled", "budget_tokens": 16384 } })
        );
        assert_eq!(
            with("messages", "glm-5", "max", json!({ "max_tokens": 8000 }))["thinking"]
                ["budget_tokens"],
            6000
        );
        assert_eq!(
            with("messages", "glm-5", "none", asked.clone())["thinking"],
            json!({ "type": "disabled" })
        );
        for (model, body) in [
            ("claude-haiku-4-5", json!({ "max_tokens": 50 })),
            (
                "claude-opus-5-6",
                json!({ "max_tokens": 9000, "tool_choice": { "type": "tool", "name": "x" } }),
            ),
            ("claude-3-5-sonnet", asked),
        ] {
            assert_eq!(
                with("messages", model, "high", body.clone()),
                body,
                "{model}"
            );
        }
    }

    #[test]
    fn model_families_are_told_apart() {
        for model in [
            "claude-opus-4-6",
            "claude-opus-4.7",
            "claude-sonnet-5",
            "claude-haiku-5-5",
            "org/claude-opus-5.6",
        ] {
            assert!(is_adaptive_claude(model), "{model}");
        }
        for model in [
            "claude-3-5-sonnet",
            "claude-haiku-4-5",
            "claude-sonnet-4-5-20250929",
            "gpt-5-mini",
        ] {
            assert!(!is_adaptive_claude(model), "{model}");
        }
        for (model, thinks) in [
            ("gpt-6.3-astra", true),
            ("claude-3-7-sonnet", true),
            ("claude-3-5-haiku", false),
            ("gpt-4o", false),
        ] {
            assert_eq!(can_think(model), thinks, "{model}");
        }
    }

    #[test]
    fn a_refused_level_is_lowered_and_remembered_for_that_model_only() {
        let body = |level: &str| {
            Bytes::from(json!({ "reasoning": { "effort": level, "summary": "auto" } }).to_string())
        };
        let effort = |body: &Bytes| {
            serde_json::from_slice::<Value>(body).unwrap()["reasoning"]["effort"].clone()
        };
        let why = "unknown reasoning.effort";
        for (status, error) in [
            (500, why),
            (400, "the prompt is too long"),
            (400, "bad output_config.format"),
            (422, "invalid description of effort"),
        ] {
            assert!(retry("p", "m", status, error, &body("max")).is_none());
        }
        assert_eq!(effort(&fit("p", "m", body("max"))), "max");
        assert_eq!(
            effort(&retry("p", "m", 400, why, &body("max")).unwrap()),
            "high"
        );
        assert_eq!(effort(&fit("p", "m", body("max"))), "high");
        assert_eq!(effort(&fit("p", "other", body("max"))), "max");
        let none = retry("p", "m", 422, why, &body("high")).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&none).unwrap(),
            json!({ "reasoning": { "summary": "auto" } })
        );
        assert!(
            retry("p", "m", 400, why, &none).is_none(),
            "nothing is left to lower"
        );
        let budget = Bytes::from(
            json!({ "a": 1, "thinking": { "type": "enabled", "budget_tokens": 5000 } }).to_string(),
        );
        assert_eq!(
            &retry("p", "m", 400, "bad budget_tokens", &budget).unwrap()[..],
            br#"{"a":1}"#
        );
    }
}
