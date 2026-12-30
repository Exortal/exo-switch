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
                } else if wire::native_path("chat/completions", entry) {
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
        offer(Format::Anthropic);
        offer(Format::Gemini);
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

fn names_format(detail: &str) -> bool {
    use regex::Regex;
    use std::sync::OnceLock;
    static LINK: OnceLock<Regex> = OnceLock::new();
    static FORMAT: OnceLock<Regex> = OnceLock::new();
    let links = LINK.get_or_init(|| Regex::new(r"https?://\S+").expect("valid regex"));
    // Documentation URLs and schema locations can mention a format even when
    // the rejection concerns a parameter or a tool's input.
    let formats = FORMAT.get_or_init(|| {
        Regex::new(r"chat[ _/-]?completions?|/responses\b|\bresponses[ _-](?:api|endpoint|format|disabled|only)|/messages(?:$|[^/\w\[])|\bmessages[ _-](?:api|endpoint|format)|:(?:stream)?generatecontent")
            .expect("valid regex")
    });
    let text = links.replace_all(detail, "");
    formats.is_match(&text)
        && [
            "not support",
            "n't support",
            "unsupported",
            "not_supported",
            "disabled",
            "not available",
            "unavailable",
            "not enabled",
            "not allowed",
            "only support",
            "supported in",
            "only accept",
            "please use",
            "use /",
            "use the",
            "use v1",
            "instead",
            "deprecated",
            "legacy",
            "invalid url",
            "not implemented",
            "unknown endpoint",
            "not found",
            "不支持",
            "仅支持",
            "只支持",
            "请使用",
            "未启用",
            "禁用",
            "关闭",
        ]
        .iter()
        .any(|no| text.contains(no))
}

pub(crate) fn unsupported(status: u16, detail: &str) -> bool {
    use regex::Regex;
    use std::sync::OnceLock;
    let detail = detail.to_lowercase();
    // A format name elsewhere in a validation error is not permission to
    // resend the prompt in a different format. These errors require the client
    // or account to change, not another API endpoint.
    static INPUT_ERROR: OnceLock<Regex> = OnceLock::new();
    let input_error = INPUT_ERROR.get_or_init(|| {
        Regex::new(r"(?:unsupported|unknown|invalid|unrecognized|unexpected)\s+(?:(?:request|input|tool)\s+)?(?:parameter|argument|field|property|schema|part|image|tool)\b").expect("valid regex")
    });
    if input_error.is_match(&detail)
        || [
            "quota",
            "balance",
            "insufficient credit",
            "rate limit",
            "api key",
            "api_key",
            "access token",
            "authentication",
            "unauthorized",
        ]
        .iter()
        .any(|reason| detail.contains(reason))
    {
        return false;
    }
    if matches!(status, 404 | 405 | 415 | 501) {
        if names_format(&detail) {
            return true;
        }
        // Many APIs put an identifier between "model" and "not found".
        // A missing model, conversation or tool is not a missing endpoint.
        let resource_missing = [
            "model",
            "deployment",
            "模型",
            "conversation",
            "response id",
            "tool",
            "file id",
        ]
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
                "not implemented",
                "unsupported",
            ]
            .iter()
            .any(|text| detail.contains(text));
        return !resource_missing;
    }
    // Relays also use non-404 statuses for disabled formats. Require an
    // explicit format refusal so quota, model and permissions errors stay put.
    matches!(status, 400 | 403 | 410 | 422 | 426 | 500 | 503)
        && (names_format(&detail)
            || [
                "unsupported endpoint",
                "unknown endpoint",
                "unsupported protocol",
                "endpoint not supported",
                "does not support this endpoint",
                "only supports /v1/",
                "only supports /messages",
                "use /v1/chat/completions instead",
                "convert_request_failed",
            ]
            .iter()
            .any(|text| detail.contains(text)))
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
    fn relay_refusals_allow_negotiation_without_hiding_input_or_account_errors() {
        for (status, detail) in [
            (404, "404 page not found"),
            (405, "Method Not Allowed"),
            (415, "Unsupported Media Type"),
            (501, "not implemented"),
            (400, "Invalid URL (POST /v1/chat/completions)"),
            (403, "/v1/messages is disabled for this group"),
            (422, "Responses API is not enabled"),
            (426, "Please use /v1/responses instead"),
            (503, "The chat completions endpoint is not available"),
            (500, "convert_request_failed"),
            (400, "该模型不支持 /v1/messages 接口"),
            (400, "models/m:generateContent is not supported"),
        ] {
            assert!(unsupported(status, detail), "{status}: {detail}");
        }
        for (status, detail) in [
            (
                400,
                "Unsupported parameter: 'top_k' on /v1/chat/completions",
            ),
            (400, "Unsupported tool: web_search on /v1/responses"),
            (400, "Invalid image URL for /v1/messages"),
            (400, "/messages/0/content: unsupported part"),
            (400, "Invalid URL in image_url"),
            (
                400,
                "Unsupported parameter: top_k. See https://docs.test/responses",
            ),
            (403, "/v1/messages is disabled: account quota reached"),
            (403, "official clients only"),
            (404, "API key not found"),
            (404, "deployment selected does not exist"),
            (404, "models/selected was not found"),
            (501, "tool is not implemented"),
            (401, "unsupported endpoint"),
            (402, "Responses API is unavailable"),
            (429, "Responses API is unavailable"),
        ] {
            assert!(!unsupported(status, detail), "{status}: {detail}");
        }
    }

    #[test]
    fn hints_expire_and_are_bounded_and_explicit_formats_never_negotiate() {
        let learned = Learned::default();
        let mut entry: ProviderEntry = serde_json::from_str(
            r#"{"name":"relay","base_url":"https://test.invalid/v1","stealth_protocol_retry":true}"#,
        ).unwrap();
        let plan = || learned.plan("p", &entry, "m", None, false, true);
        let mut first = plan();
        assert!(learned.retry(&mut first, 404, ""));
        learned.remember(&first);
        assert_eq!(plan().target, first.target);
        learned
            .0
            .lock()
            .unwrap()
            .get_mut(first.scope.as_ref().unwrap())
            .unwrap()
            .1 = Instant::now() - Duration::from_secs(16 * 60);
        assert_eq!(plan().target, Format::Responses);
        for n in 0..600 {
            learned.remember(&learned.plan("p", &entry, &n.to_string(), None, false, true));
        }
        assert!(learned.0.lock().unwrap().len() <= 512);
        for protocol in ["responses", "chat_completions", "anthropic", "gemini"] {
            entry.protocol = protocol.into();
            let mut selected = learned.plan("p", &entry, "m", None, false, true);
            assert!(!learned.retry(&mut selected, 400, "please use /v1/messages instead"));
        }
    }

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
        assert!(learned.retry(&mut first, 405, ""));
        assert!(
            !learned.retry(&mut first, 405, ""),
            "each format gets at most one attempt"
        );
    }
}
