//! Optional prompt-cache busting for relays that ignore the normal
//! Responses `prompt_cache_key` affinity hint.
//!
//! Decaching is deliberately opt-in. It can defeat provider-side prompt
//! caching and increase quota/cost. The mode controls how much affinity is
//! invalidated: only the Responses cache key, existing session identities, a
//! prompt nonce, or all three.

use crate::{
    agents_md::WireFormat,
    config::{ProviderEntry, ProxyConfig},
};
use bytes::Bytes;
use serde_json::{json, Value};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Off,
    PromptCacheKey,
    SessionAffinity,
    PromptNonce,
    Aggressive,
}

impl Mode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "false" => Self::Off,
            "session_affinity" | "session" | "affinity" | "headers" => Self::SessionAffinity,
            "prompt_nonce" | "nonce" | "prefix" | "bust" => Self::PromptNonce,
            "aggressive" | "all" | "full" => Self::Aggressive,
            _ => Self::PromptCacheKey,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::PromptCacheKey => "prompt_cache_key",
            Self::SessionAffinity => "session_affinity",
            Self::PromptNonce => "prompt_nonce",
            Self::Aggressive => "aggressive",
        }
    }

    pub fn rotates_prompt_key(self) -> bool {
        matches!(self, Self::PromptCacheKey | Self::Aggressive)
    }

    pub fn rotates_affinity(self) -> bool {
        matches!(self, Self::SessionAffinity | Self::Aggressive)
    }

    pub fn injects_nonce(self) -> bool {
        matches!(self, Self::PromptNonce | Self::Aggressive)
    }
}

/// One set of fresh identifiers for a single upstream request. The same
/// affinity value is applied to headers and body so providers using either
/// location see one consistent session.
#[derive(Debug, Clone)]
pub struct Fresh {
    pub cache_key: String,
    pub affinity: String,
    pub nonce: String,
}

impl Fresh {
    pub fn new() -> Self {
        Self {
            cache_key: format!("exo-{}", Uuid::new_v4()),
            affinity: Uuid::new_v4().to_string(),
            nonce: Uuid::new_v4().simple().to_string(),
        }
    }
}

impl Default for Fresh {
    fn default() -> Self {
        Self::new()
    }
}

/// Resolve the global switch + per-provider override. The global switch is
/// the master control; a provider override can select a different mode or
/// opt that provider out with `"off"`.
pub fn effective_mode(cfg: &ProxyConfig, entry: &ProviderEntry) -> Mode {
    if !cfg.decacher_enabled {
        return Mode::Off;
    }
    let override_mode = entry.decacher_mode.trim();
    if !override_mode.is_empty() && !override_mode.eq_ignore_ascii_case("inherit") {
        return Mode::parse(override_mode);
    }
    Mode::parse(&cfg.decacher_mode)
}

/// Apply body-side decaching before a request is shaped for the upstream.
pub fn apply_body(body: Bytes, format: WireFormat, mode: Mode, fresh: &Fresh) -> Bytes {
    let mut out = body;
    if mode.rotates_affinity() {
        out = crate::session_filter::apply_alias_to_body_if_present(out, &fresh.affinity, true);
    }
    if mode.rotates_prompt_key() && format == WireFormat::Responses {
        out = set_prompt_key(out, &fresh.cache_key);
    }
    if mode.injects_nonce() {
        let note = format!("<exo-cache-bust id=\"{}\"/>", fresh.nonce);
        if let Some(updated) = crate::agents_md::inject(&out, format, &note) {
            out = updated;
        }
    }
    out
}

fn set_prompt_key(body: Bytes, key: &str) -> Bytes {
    let Ok(Value::Object(mut fields)) = serde_json::from_slice::<Value>(&body) else {
        return body;
    };
    fields.insert("prompt_cache_key".into(), json!(key));
    serde_json::to_vec(&Value::Object(fields))
        .map(Bytes::from)
        .unwrap_or(body)
}

/// Rotate existing Codex/harness session headers for the upstream leg. Only
/// headers already present are changed; a provider is never given new
/// identity headers merely because decaching is enabled.
pub fn apply_headers(headers: &mut reqwest::header::HeaderMap, mode: Mode, fresh: &Fresh) {
    if mode.rotates_affinity() {
        crate::session_filter::apply_session_alias_to_headers(headers, &fresh.affinity);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn provider(mode: &str) -> ProviderEntry {
        ProviderEntry {
            name: "test".into(),
            sub: String::new(),
            base_url: "https://example.test/v1".into(),
            env_key: String::new(),
            accent: "#000000".into(),
            keys: vec!["fixture-key".into()],
            default_model: String::new(),
            fallback_model: String::new(),
            extra_headers: Default::default(),
            protocol: "responses".into(),
            mirror_urls: Vec::new(),
            agents_md: String::new(),
            model_agents_md: Default::default(),
            user_agent: String::new(),
            stealth_mode: true,
            session_filter_mode: String::new(),
            decacher_mode: mode.into(),
            stealth_pin_key: true,
            stealth_skip_probes: true,
            stealth_protocol_retry: false,
        }
    }

    #[test]
    fn mode_and_provider_override_are_resolved() {
        let mut cfg = ProxyConfig::default();
        assert_eq!(effective_mode(&cfg, &provider("")), Mode::Off);
        cfg.decacher_enabled = true;
        cfg.decacher_mode = "aggressive".into();
        assert_eq!(effective_mode(&cfg, &provider("")), Mode::Aggressive);
        assert_eq!(
            effective_mode(&cfg, &provider("session_affinity")),
            Mode::SessionAffinity
        );
        assert_eq!(effective_mode(&cfg, &provider("off")), Mode::Off);
    }

    #[test]
    fn prompt_cache_key_mode_changes_only_responses_cache_key() {
        let fresh = Fresh::new();
        let body =
            Bytes::from_static(br#"{"model":"gpt-x","input":"hello","prompt_cache_key":"old"}"#);
        let out: Value = serde_json::from_slice(&apply_body(
            body.clone(),
            WireFormat::Responses,
            Mode::PromptCacheKey,
            &fresh,
        ))
        .unwrap();
        assert_eq!(out["input"], "hello");
        assert_eq!(out["prompt_cache_key"], fresh.cache_key);
        let chat = apply_body(
            body,
            WireFormat::ChatCompletions,
            Mode::PromptCacheKey,
            &fresh,
        );
        assert_eq!(
            &chat[..],
            br#"{"model":"gpt-x","input":"hello","prompt_cache_key":"old"}"#
        );
    }

    #[test]
    fn session_affinity_and_nonce_modes_bust_other_affinity_locations() {
        let fresh = Fresh::new();
        let body = Bytes::from_static(
            br#"{"session_id":"old","metadata":{"thread_id":"old"},"instructions":"harness"}"#,
        );
        let affinity: Value = serde_json::from_slice(&apply_body(
            body.clone(),
            WireFormat::Responses,
            Mode::SessionAffinity,
            &fresh,
        ))
        .unwrap();
        assert_eq!(affinity["session_id"], fresh.affinity);
        assert_eq!(affinity["metadata"]["thread_id"], fresh.affinity);

        let nonce: Value = serde_json::from_slice(&apply_body(
            body,
            WireFormat::Responses,
            Mode::PromptNonce,
            &fresh,
        ))
        .unwrap();
        assert!(nonce["instructions"]
            .as_str()
            .unwrap()
            .starts_with("<exo-cache-bust"));
        assert!(nonce["instructions"]
            .as_str()
            .unwrap()
            .contains(&fresh.nonce));
    }

    #[test]
    fn aggressive_rotates_prompt_key_affinity_and_headers_together() {
        let fresh = Fresh::new();
        let body = Bytes::from_static(br#"{"prompt_cache_key":"old","session_id":"old"}"#);
        let out: Value = serde_json::from_slice(&apply_body(
            body,
            WireFormat::Responses,
            Mode::Aggressive,
            &fresh,
        ))
        .unwrap();
        assert_eq!(out["prompt_cache_key"], fresh.cache_key);
        assert_eq!(out["session_id"], fresh.affinity);
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("x-codex-session-id", "old".parse().unwrap());
        headers.insert("thread-id", "old".parse().unwrap());
        apply_headers(&mut headers, Mode::Aggressive, &fresh);
        assert_eq!(headers["x-codex-session-id"], fresh.affinity);
        assert_eq!(headers["thread-id"], fresh.affinity);
    }
}
