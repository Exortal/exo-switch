//! A provider can send HTTP 200 and then fail in an SSE event. Keep the
//! transport, terminal event, and usage together for native and translated calls.
use super::BridgeMode;
use crate::anti_luna::blocked;
use crate::features::{
    extract_tokens_from_sse_line, AnthropicToResponsesSse, ChatToResponsesSse, TokenUsage,
};
use crate::wire::gemini;
use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use serde_json::{json, Value};
use tokio::sync::mpsc;

type Sender = mpsc::Sender<Result<Bytes, std::io::Error>>;

pub(crate) fn failed(v: &Value) -> bool {
    if let Some(items) = v.as_array() {
        return items.iter().any(|item| item.is_object() && failed(item));
    }
    let error = |item: &Value| {
        item.get("error").is_some_and(|e| !e.is_null())
            || matches!(item["status"].as_str(), Some("failed" | "cancelled"))
    };
    error(v)
        || error(&v["response"])
        || matches!(
            v["type"].as_str(),
            Some("error" | "response.failed" | "response.cancelled")
        )
}

pub(crate) fn failure_event(line: &str) -> bool {
    line.trim().strip_prefix("event:").is_some_and(|tag| {
        matches!(
            tag.trim(),
            "error" | "response.failed" | "response.cancelled"
        )
    })
}

#[derive(Default, Debug, PartialEq, Eq)]
enum End {
    #[default]
    Open,
    Complete,
    Failed,
}

impl End {
    fn observe(&mut self, line: &str) {
        if *self == Self::Failed {
            return;
        }
        if failure_event(line) {
            *self = Self::Failed;
            return;
        }
        let Some(data) = crate::wire::data_of(line) else {
            return;
        };
        if data == "[DONE]" {
            *self = Self::Complete;
            return;
        }
        // Most deltas are just text. Inspect protocol fields, never a word
        // inside a prompt, tool argument or model's reply.
        if ![
            "error",
            "failed",
            "cancelled",
            "response.completed",
            "response.done",
            "response.incomplete",
            "message_stop",
            "finish_reason",
            "finishReason",
            "blockReason",
        ]
        .iter()
        .any(|word| data.contains(word))
        {
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(data) else {
            return;
        };
        if failed(&value) {
            *self = Self::Failed;
        } else if matches!(
            value["type"].as_str(),
            Some("response.completed" | "response.done" | "response.incomplete" | "message_stop")
        ) || value["choices"].as_array().is_some_and(|choices| {
            choices
                .iter()
                .any(|choice| choice["finish_reason"].is_string())
        }) || value["candidates"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["finishReason"].is_string()))
            || value["promptFeedback"]["blockReason"].is_string()
        {
            *self = Self::Complete;
        }
    }

    fn status(&self, disconnected: bool) -> u16 {
        match self {
            Self::Complete => 200,
            Self::Failed => 502,
            Self::Open if disconnected => 499,
            Self::Open => 502,
        }
    }
}

#[derive(Default)]
pub(super) struct Meter {
    pub usage: TokenUsage,
    carry: Vec<u8>,
    end: End,
    oversized: bool,
}

impl Meter {
    pub fn push(&mut self, chunk: &[u8]) {
        for part in chunk.split_inclusive(|b| *b == b'\n') {
            if self.carry.len() + part.len() > crate::wire::MAX_SSE_LINE {
                self.oversized = true;
            }
            if !self.oversized {
                self.carry.extend_from_slice(part);
            }
            if part.ends_with(b"\n") {
                self.flush();
            }
        }
    }

    fn flush(&mut self) {
        if !self.oversized && !self.carry.is_empty() {
            let line = String::from_utf8_lossy(&self.carry);
            extract_tokens_from_sse_line(&line, &mut self.usage);
            self.end.observe(&line);
        }
        self.oversized = false;
        self.carry.clear();
    }

    pub fn status(&mut self, disconnected: bool) -> u16 {
        self.flush();
        self.end.status(disconnected)
    }

    pub fn missing_end(&self) -> bool {
        self.end == End::Open
    }
}

/// Translate once per upstream line. The same policy, cancellation and
/// completion code applies to all three sources, including a final line
/// without a newline.
pub(super) enum Bridge {
    Chat(ChatToResponsesSse),
    Messages(AnthropicToResponsesSse),
    Gemini(gemini::FromGemini),
}

impl Bridge {
    pub fn new(mode: BridgeMode, model: &str) -> Option<Self> {
        Some(match mode {
            BridgeMode::None => return None,
            BridgeMode::Chat => Self::Chat(ChatToResponsesSse::new(model)),
            BridgeMode::Anthropic => Self::Messages(AnthropicToResponsesSse::new(model)),
            BridgeMode::Gemini => Self::Gemini(gemini::FromGemini::new(model)),
        })
    }

    pub fn model(&self) -> &str {
        match self {
            Self::Chat(c) => &c.model,
            Self::Messages(c) => &c.model,
            Self::Gemini(c) => &c.model,
        }
    }

    pub fn usage(&self) -> TokenUsage {
        let (input, output, cached, written) = match self {
            Self::Chat(c) => (c.input_tokens, c.output_tokens, c.cached_tokens, 0),
            Self::Messages(c) => (
                c.input_tokens,
                c.output_tokens,
                c.cached_tokens,
                c.written_tokens,
            ),
            Self::Gemini(c) => (c.usage.0, c.usage.1, c.usage.2, 0),
        };
        TokenUsage {
            input,
            output,
            cached,
            written,
        }
    }

    fn line(&mut self, line: &str) -> Vec<u8> {
        match self {
            Self::Chat(c) => c.push_line(line),
            Self::Messages(c) => c.push_line(line),
            Self::Gemini(c) => c.push_line(line),
        }
    }

    fn close(&mut self, problem: Option<&str>) -> Vec<u8> {
        match (self, problem) {
            (Self::Chat(c), None) => c.finish(),
            (Self::Messages(c), None) => c.finish(),
            (Self::Gemini(c), None) => c.finish(),
            (Self::Chat(c), Some(e)) => c.fail(e),
            (Self::Messages(c), Some(e)) => c.fail(e),
            (Self::Gemini(c), Some(e)) => c.fail(e),
        }
    }

    pub async fn forward<S, E>(&mut self, stream: S, tx: &Sender, denied: &[String]) -> u16
    where
        S: Stream<Item = Result<Bytes, E>> + Unpin,
    {
        // A final unterminated line is handled after upstream EOF.
        let mut stream = stream.fuse();
        let mut carry = Vec::new();
        let mut end = End::default();
        let problem = 'read: loop {
            let next = tokio::select! {
                _ = tx.closed() => return end.status(true),
                next = stream.next() => next,
            };
            let chunk = match next {
                Some(Ok(bytes)) => bytes,
                Some(Err(_)) => break Some("Upstream stream interrupted."),
                None if !carry.is_empty() => Bytes::from_static(b"\n"),
                None if end == End::Complete => break None,
                None => break Some("Upstream stream ended before completion."),
            };
            for part in chunk.split_inclusive(|b| *b == b'\n') {
                if carry.len() + part.len() > crate::wire::MAX_SSE_LINE {
                    break 'read Some("Oversized upstream SSE line.");
                }
                carry.extend_from_slice(part);
                if !part.ends_with(b"\n") {
                    continue;
                }
                let line = String::from_utf8_lossy(&carry);
                end.observe(&line);
                // Keep the following error payload when a provider splits the
                // event name and the explanatory JSON across HTTP chunks.
                let error_header = failure_event(&line);
                if end == End::Failed && crate::wire::data_of(&line) == Some("[DONE]") {
                    break 'read Some("Upstream reported an error.");
                }
                let bytes = self.line(&line);
                carry.clear();
                if blocked(self.model(), denied) {
                    let error = json!({"type":"error","error":{
                        "type":"luna_blocked","message":format!("Blocked model '{}' by policy", self.model())
                    }});
                    let _ = tx
                        .send(Ok(format!("event: error\ndata: {error}\n\n").into()))
                        .await;
                    return 502;
                }
                // A translator may reject malformed tool arguments even when the
                // upstream sent a nominally successful [DONE].
                let rejected = rejected(&bytes);
                if !bytes.is_empty() && tx.send(Ok(bytes.into())).await.is_err() {
                    return if rejected { 502 } else { end.status(true) };
                }
                if rejected {
                    return 502;
                }
                if end == End::Failed && !error_header {
                    break 'read Some("Upstream reported an error.");
                }
            }
        };
        let tail = self.close(problem);
        let failed = problem.is_some() || rejected(&tail);
        if !tail.is_empty() {
            let _ = tx.send(Ok(tail.into())).await;
        }
        if failed {
            502
        } else {
            200
        }
    }
}

// Only inspect the event names produced by our converters, never their JSON text.
fn rejected(bytes: &[u8]) -> bool {
    bytes
        .split(|b| *b == b'\n')
        .any(|line| matches!(line, b"event: response.failed" | b"event: error"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_status_comes_from_the_last_event_not_200_headers_or_reply_text() {
        let mut meter = Meter::default();
        meter.push(
            b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"response.failed\"}\n",
        );
        assert_eq!(meter.status(false), 502);
        assert_eq!(meter.status(true), 499);
        meter.push(b"data: {\"type\":\"response.com");
        meter.push(
            b"pleted\",\"response\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":2}}}\n\n",
        );
        assert_eq!(meter.status(false), 200);
        assert_eq!((meter.usage.input, meter.usage.output), (10, 2));
        for err in [
            json!({"type":"response.failed"}),
            json!({"type":"response.cancelled"}),
            json!({"error":{"message":"try later"}}),
            json!({"type":"error"}),
        ] {
            let mut meter = Meter::default();
            meter.push(format!("data: {err}\r\n\r\ndata: [DONE]\n\n").as_bytes());
            assert_eq!(meter.status(false), 502);
        }
        let mut event = Meter::default();
        event.push(b"event: error\ndata: {\"message\":\"test\"}\n\ndata: [DONE]\n");
        assert_eq!(event.status(false), 502);
        for end in [
            json!({"type":"message_stop"}),
            json!({"type":"response.incomplete"}),
            json!({"choices":[{"finish_reason":"stop"}]}),
            json!({"candidates":[{"finishReason":"STOP"}]}),
        ] {
            let mut meter = Meter::default();
            meter.push(format!("data: {end}").as_bytes());
            assert_eq!(meter.status(false), 200);
        }
    }

    #[test]
    fn native_gemini_usage_includes_cached_and_thinking_tokens() {
        let frame = json!({"usageMetadata":{"promptTokenCount":20,"cachedContentTokenCount":9,
            "candidatesTokenCount":3,"totalTokenCount":30},"candidates":[{"finishReason":"STOP"}]});
        let mut meter = Meter::default();
        meter.push(format!("data: {frame}\n").as_bytes());
        assert_eq!(meter.status(false), 200);
        for u in [
            meter.usage,
            crate::features::extract_usage_tokens_full(&json!([frame, frame])),
        ] {
            assert_eq!((u.input, u.output, u.cached), (20, 10, 9));
        }
    }

    async fn translate(mode: BridgeMode, s: &str) -> (u16, TokenUsage, String) {
        let mut bridge = Bridge::new(mode, "m").unwrap();
        let (tx, mut rx) = mpsc::channel(32);
        let source = futures_util::stream::iter(
            s.as_bytes()
                .chunks(2)
                .map(|chunk| Ok::<_, ()>(Bytes::copy_from_slice(chunk))),
        );
        let code = bridge.forward(source, &tx, &["denied".into()]).await;
        drop(tx);
        let mut out = Vec::new();
        while let Some(Ok(bytes)) = rx.recv().await {
            out.extend_from_slice(&bytes);
        }
        (code, bridge.usage(), String::from_utf8(out).unwrap())
    }

    #[tokio::test]
    async fn adapters_never_finish_failed_or_cut_answers_as_success() {
        for mode in [BridgeMode::Anthropic, BridgeMode::Gemini, BridgeMode::Chat] {
            for payload in [
                "data: {\"type\":\"error\",\"error\":{\"message\":\"test\"}}\n\ndata: [DONE]\n",
                "event: error\ndata: {\"message\":\"test\"}\n\ndata: [DONE]\n",
                "data: {\"type\":\"ping\"}\n\n",
            ] {
                let (code, _, out) = translate(mode, payload).await;
                assert_eq!(code, 502, "{mode:?}: {out}");
                assert!(rejected(out.as_bytes()), "{out}");
                assert!(!out.contains("event: response.completed"));
            }
        }
        let (code, _, out) = translate(
            BridgeMode::Gemini,
            "data: {\"modelVersion\":\"denied\",\"candidates\":[{\"finishReason\":\"STOP\"}]}",
        )
        .await;
        assert_eq!(code, 502);
        assert!(out.contains("luna_blocked"));
        let chat = json!({"choices":[{"delta":{"content":"🌍"},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":12,"completion_tokens":3,"prompt_tokens_details":{"cached_tokens":5}}});
        let (code, used, out) = translate(BridgeMode::Chat, &format!("data: {chat}")).await;
        assert_eq!(code, 200);
        assert_eq!((used.input, used.cached, used.output), (12, 5, 3));
        assert!(out.contains("🌍") && out.contains("event: response.completed"));
    }

    #[tokio::test]
    async fn dropping_the_client_does_not_hold_an_idle_stream_seat() {
        let mut bridge = Bridge::new(BridgeMode::Chat, "m").unwrap();
        let (tx, rx) = mpsc::channel(1);
        drop(rx);
        let source = futures_util::stream::pending::<Result<Bytes, ()>>();
        let status = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            bridge.forward(source, &tx, &[]),
        )
        .await
        .unwrap();
        assert_eq!(status, 499);
    }
}
