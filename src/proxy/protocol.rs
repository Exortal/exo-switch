//! One protocol plan per candidate. Untrusted client headers can neither
//! request retries nor influence whether an answer needs translation.
use super::{BridgeMode, ProviderEntry};
use crate::wire::{self, Inbound};
use axum::http::HeaderMap;
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Format {
    Responses,
    Chat,
    Anthropic,
    Gemini,
}

impl Format {
    fn client(inbound: Option<&Inbound>) -> Self {
        match inbound {
            None => Self::Responses,
            Some(Inbound::Messages) => Self::Anthropic,
            Some(Inbound::Chat) => Self::Chat,
            Some(Inbound::Gemini { .. }) => Self::Gemini,
        }
    }

    fn upstream(entry: &ProviderEntry, client: Self) -> Self {
        match entry.protocol.as_str() {
            "chat_completions" => Self::Chat,
            "anthropic" => Self::Anthropic,
            "gemini" => Self::Gemini,
            "responses" => Self::Responses,
            // Preserve the established Responses adapters for known native
            // vendors. Unknown relays get the original wire format first.
            "auto" if client == Self::Responses => {
                if wire::native_path("models", entry) {
                    Self::Gemini
                } else if wire::native_path("messages", entry) {
                    Self::Anthropic
                } else if crate::config::extract_host(&entry.base_url) == "api.deepseek.com" {
                    Self::Chat
                } else {
                    client
                }
            }
            _ => client,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Scope {
    pid: String,
    base: String,
    model: String,
    client: Format,
    streaming: bool,
}

// One short-lived hint per endpoint, model and incoming wire. Changing an
// origin or disabling negotiation must never reuse a previous relay's answer.
#[derive(Default)]
pub(super) struct Learned(Mutex<HashMap<Scope, (Format, Instant)>>);

pub(super) struct Plan {
    client: Format,
    target: Format,
    remaining: VecDeque<Format>,
    scope: Option<Scope>,
}

impl Learned {
    pub(super) fn plan(
        &self,
        pid: &str,
        entry: &ProviderEntry,
        model: &str,
        inbound: Option<&Inbound>,
        streaming: bool,
        inference: bool,
    ) -> Plan {
        let client = Format::client(inbound);
        let target = if inference {
            Format::upstream(entry, client)
        } else {
            client
        };
        let mut plan = Plan {
            client,
            target,
            remaining: VecDeque::new(),
            scope: None,
        };
        if !inference
            || entry.protocol != "auto"
            || (entry.stealth_mode && !entry.stealth_protocol_retry)
        {
            return plan;
        }
        let key = Scope {
            pid: pid.to_owned(),
            base: entry.base_url.clone(),
            model: model.to_owned(),
            client,
            streaming,
        };
        let learned = self.0.lock().ok().and_then(|cache| {
            let &(format, at) = cache.get(&key)?;
            (at.elapsed() < Duration::from_secs(15 * 60)).then_some(format)
        });
        plan.scope = Some(key);
        plan.target = learned.unwrap_or(target);
        let mut offer = |format| {
            if format != plan.target && !plan.remaining.contains(&format) {
                plan.remaining.push_back(format);
            }
        };
        offer(target);
        offer(Format::Responses);
        offer(Format::Chat);
        if model.to_ascii_lowercase().contains("claude") || wire::native_path("messages", entry) {
            offer(Format::Anthropic);
        }
        if wire::native_path("models", entry) {
            offer(Format::Gemini);
        }
        plan
    }

    pub(super) fn remember(&self, plan: &Plan) {
        let Some(scope) = &plan.scope else { return };
        if let Ok(mut learned) = self.0.lock() {
            if learned.len() >= 512 {
                learned.clear();
            }
            learned.insert(scope.clone(), (plan.target, Instant::now()));
        }
    }

    pub(super) fn retry(&self, plan: &mut Plan, status: u16, detail: &str) -> bool {
        let Some(scope) = &plan.scope else {
            return false;
        };
        if !unsupported(status, detail) {
            return false;
        }
        if let Ok(mut learned) = self.0.lock() {
            if learned.get(scope).is_some_and(|(f, _)| *f == plan.target) {
                learned.remove(scope);
            }
        }
        if detail.contains("/messages") && plan.target != Format::Anthropic {
            if let Some(i) = plan.remaining.iter().position(|f| *f == Format::Anthropic) {
                plan.remaining.swap(0, i);
            }
        }
        let Some(next) = plan.remaining.pop_front() else {
            return false;
        };
        plan.target = next;
        true
    }
}

impl Plan {
    pub(super) fn translate(&self) -> bool {
        self.client != Format::Responses && self.client != self.target
    }

    pub(super) fn gemini(&self) -> bool {
        self.target == Format::Gemini
    }

    pub(super) fn bridge(&self) -> BridgeMode {
        if self.target == self.client {
            return BridgeMode::None;
        }
        match self.target {
            Format::Responses => BridgeMode::None,
            Format::Chat => BridgeMode::Chat,
            Format::Anthropic => BridgeMode::Anthropic,
            Format::Gemini => BridgeMode::Gemini,
        }
    }
}

pub(crate) fn unsupported(status: u16, detail: &str) -> bool {
    if matches!(status, 405 | 415 | 501) {
        return true;
    }
    if status == 404 {
        // Many APIs put an identifier between "model" and "not found".
        // A missing model, conversation or tool is not a missing endpoint.
        let resource_missing = ["model", "conversation", "response id", "tool", "file id"]
            .iter()
            .any(|noun| detail.contains(noun))
            && [
                "not_found",
                "not found",
                "does not exist",
                "doesn't exist",
                "no such",
                "unknown model",
                "unavailable model",
                "no access",
            ]
            .iter()
            .any(|text| detail.contains(text));
        return !resource_missing;
    }
    // A generic 403 is a permissions problem. Never negotiate away a denial.
    matches!(status, 400 | 403)
        && [
            "unsupported endpoint",
            "unknown endpoint",
            "unsupported protocol",
            "endpoint not supported",
            "does not support this endpoint",
            "only supports /v1/",
            "only supports /messages",
            "use /v1/chat/completions instead",
        ]
        .iter()
        .any(|text| detail.contains(text))
}

pub(super) fn translated_headers(input: &HeaderMap) -> HeaderMap {
    let mut headers = input.clone();
    // A vendor's beta flags and local API-key scheme must not follow a
    // translated payload to a different protocol.
    for name in input.keys() {
        if name == "x-api-key"
            || name.as_str().starts_with("anthropic-")
            || name.as_str().starts_with("x-goog-")
            || name == "content-length"
            || name == "content-encoding"
        {
            headers.remove(name);
        }
    }
    headers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_means_native_unless_negotiation_is_explicit_and_scoped() {
        let learned = Learned::default();
        let mut e: ProviderEntry =
            serde_json::from_str(r#"{"name":"example","base_url":"https://test.invalid/v1"}"#)
                .unwrap();
        let plan =
            |e: &ProviderEntry| learned.plan("one", e, "m", Some(&Inbound::Messages), false, true);
        assert!(!learned.retry(&mut plan(&e), 404, ""));
        e.stealth_protocol_retry = true;
        let mut first = plan(&e);
        for status in [400, 401, 402, 403, 408, 425, 429, 503] {
            assert!(!learned.retry(&mut first, status, "not allowed"));
        }
        for message in [
            "model_not_found",
            "model 'selected' does not exist",
            "models/alpha was not found",
            "conversation not found",
        ] {
            assert!(!learned.retry(&mut first, 404, message));
        }
        assert!(learned.retry(&mut first, 415, ""));
        assert!(first.translate());
        learned.remember(&first);
        assert!(plan(&e).translate());
        assert!(!learned
            .plan("one", &e, "other", Some(&Inbound::Messages), false, true)
            .translate());
        assert!(!learned
            .plan("one", &e, "m", Some(&Inbound::Messages), true, true)
            .translate());
        e.base_url.push_str("/new");
        assert!(!plan(&e).translate());
        assert!(learned.retry(&mut first, 405, ""));
        assert!(
            !learned.retry(&mut first, 405, ""),
            "each format gets at most one attempt"
        );
    }
}
