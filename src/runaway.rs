//! Per-response circuit breaker for repeated opaque reasoning items (#6).
//! Inspect native Responses events only, after the retry decision.
use bytes::Bytes;
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const WINDOW: Duration = Duration::from_secs(30);
const ITEMS: usize = 96;
const SAME_LENGTH: usize = 84;
const MAX_LINE: usize = 1024 * 1024;

#[derive(Default)]
pub struct Detector {
    line: Vec<u8>,
    oversized: bool,
    id: Option<String>,
    recent: VecDeque<(Instant, usize, String)>,
}

fn visible(value: &Value) -> bool {
    match value {
        Value::String(text) => !text.trim().is_empty(),
        Value::Array(parts) => parts.iter().any(visible),
        Value::Object(_) => visible(&value["text"]) || visible(&value["refusal"]),
        _ => false,
    }
}

impl Detector {
    fn observe(&mut self, v: &Value, now: Instant) -> bool {
        let kind = v["type"].as_str().unwrap_or("");
        let item = &v["item"];
        match kind {
            "response.created" => {
                self.id = v["response"]["id"].as_str().map(str::to_owned);
                self.recent.clear();
            }
            "response.output_item.added" | "response.output_item.done" => {
                if item["type"] != "reasoning"
                    || visible(&item["summary"])
                    || visible(&item["content"])
                {
                    self.recent.clear();
                } else if kind == "response.output_item.done" {
                    let Some(data) = item["encrypted_content"].as_str().filter(|s| !s.is_empty())
                    else {
                        self.recent.clear();
                        return false;
                    };
                    let Some(id) = item["id"]
                        .as_str()
                        .filter(|s| !s.is_empty() && s.len() <= 512)
                    else {
                        return false;
                    };
                    while self
                        .recent
                        .front()
                        .is_some_and(|(t, _, _)| now.duration_since(*t) > WINDOW)
                    {
                        self.recent.pop_front();
                    }
                    if self.recent.iter().any(|(_, _, prior)| prior == id) {
                        return false;
                    }
                    if self.recent.len() == ITEMS {
                        self.recent.pop_front();
                    }
                    self.recent.push_back((now, data.len(), id.to_owned()));
                    if self.recent.len() == ITEMS {
                        // Any length with 84/96 votes is also the median.
                        let mut lens: Vec<_> = self.recent.iter().map(|x| x.1).collect();
                        let median = *lens.select_nth_unstable(ITEMS / 2).1;
                        return lens.iter().filter(|&&len| len == median).count() >= SAME_LENGTH;
                    }
                }
            }
            _ if kind.contains("_call.")
                || visible(&v["delta"])
                || visible(&v["text"])
                || visible(&v["part"])
                || visible(&v["refusal"]) =>
            {
                self.recent.clear()
            }
            _ => {}
        }
        false
    }

    /// Preserve the exact bytes up to the offending event, even if a packet
    /// contains several events. Never forward the remainder or wait for EOF.
    pub fn feed(&mut self, bytes: &[u8]) -> Option<Bytes> {
        let mut end = 0;
        for part in bytes.split_inclusive(|&b| b == b'\n') {
            end += part.len();
            self.oversized |= self.line.len() + part.len() > MAX_LINE;
            if !self.oversized {
                self.line.extend_from_slice(part);
            }
            if !part.ends_with(b"\n") {
                continue;
            }
            if self.oversized {
                self.recent.clear();
                self.oversized = false;
            } else if let Some(data) = self.line.strip_prefix(b"data:") {
                if let Ok(v) = serde_json::from_slice::<Value>(data) {
                    if self.observe(&v, Instant::now()) {
                        let failure = json!({
                            "type":"response.failed",
                            "response":{"id": self.id.as_deref().unwrap_or("resp_exo_guard"), "object":"response",
                                "status":"failed","output":[], "error":{
                                    "code":"runaway_reasoning",
                                    "message":"Exo Switch stopped 96 consecutive empty reasoning items within 30 seconds. No retry was made. Check the provider's turn limit before continuing."
                                }}
                        });
                        let mut out = bytes[..end].to_vec();
                        out.extend_from_slice(
                            format!("\nevent: response.failed\ndata: {failure}\n\n").as_bytes(),
                        );
                        return Some(out.into());
                    }
                }
            }
            self.line.clear();
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn done(n: usize, size: usize) -> Value {
        json!({"type":"response.output_item.done","item":{"id":n.to_string(),"type":"reasoning","summary":[],"encrypted_content":"x".repeat(size)}})
    }

    #[test]
    fn fragmented_events_stop_without_completion() {
        let mut detector = Detector::default();
        let mut stream = String::from("data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_test\"}}\r\n\r\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"Visible\"}\n\n");
        for n in 0..96 {
            let mut added = done(n, 4108);
            added["type"] = json!("response.output_item.added");
            stream.push_str(&format!("data: {added}\n\ndata: {}\r\n\r\n", done(n, 4108)));
        }
        stream.push_str("data: not-delivered\n\n");
        let out = stream
            .as_bytes()
            .chunks(113)
            .find_map(|chunk| detector.feed(chunk))
            .unwrap();
        let text = std::str::from_utf8(&out).unwrap();
        assert!(
            text.contains("event: response.failed")
                && text.contains("resp_test")
                && text.contains("runaway_reasoning")
        );
        assert!(!text.contains("not-delivered"));
    }

    #[test]
    fn short_slow_duplicate_variable_and_productive_runs_are_allowed() {
        let mut detector = Detector::default();
        let now = Instant::now();
        for n in 0..110 {
            assert!(!detector.observe(&done(n, n + 1), now));
        }
        for _ in 0..110 {
            assert!(!detector.observe(&done(500, 100), now));
        }
        for reset in [
            json!({"type":"response.output_text.delta","delta":"hello"}),
            json!({"type":"response.output_item.added","item":{"type":"function_call"}}),
            json!({"type":"response.reasoning_summary_text.delta","delta":"progress"}),
            json!({"type":"response.output_item.done","item":{"type":"reasoning","summary":[{"text":"ok"}]}}),
        ] {
            assert!(!detector.observe(&reset, now));
            for n in 0..95 {
                assert!(!detector.observe(&done(n, 12), now));
            }
        }
        assert!(!detector.observe(&done(95, 12), now + Duration::from_secs(31)));
    }
}
