//! One reversible map per request, including its retries. Keep values out of
//! errors, response metadata and executable tool calls.
use axum::{
    body::Body,
    http::{header, StatusCode},
    response::{IntoResponse, Response},
};
use bytes::Bytes;
use futures_util::StreamExt;
use regex::Regex;
use serde_json::Value;
use std::{collections::HashMap, sync::OnceLock};
use uuid::Uuid;

const PREFIX: &str = "[[exo-";
const MAX_LINE: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub struct Guard {
    enabled: bool,
    originals: HashMap<String, String>,
    markers: HashMap<String, String>,
    pub hits: usize,
}

impl Guard {
    pub fn from_config(cfg: &crate::config::ProxyConfig) -> Self {
        Self {
            enabled: cfg.privacy_filter_enabled,
            ..Default::default()
        }
    }

    fn mask(&mut self, v: &mut Value) {
        match v {
            Value::Array(items) => {
                for item in items {
                    self.mask(item)
                }
            }
            Value::Object(fields) => {
                for (key, value) in fields {
                    if !matches!(
                        key.as_str(),
                        "type"
                            | "role"
                            | "id"
                            | "call_id"
                            | "tool_call_id"
                            | "tool_use_id"
                            | "signature"
                            | "encrypted_content"
                            | "data"
                            | "image_url"
                            | "file_data"
                            | "mime_type"
                    ) {
                        self.mask(value)
                    }
                }
            }
            Value::String(text) => {
                static PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();
                let patterns=PATTERNS.get_or_init(||vec![
                    Regex::new(r"-----BEGIN (?:[A-Z0-9 ]+ )?PRIVATE KEY-----[\s\S]*?-----END (?:[A-Z0-9 ]+ )?PRIVATE KEY-----").unwrap(),
                    Regex::new(r"\bsk-(?:proj-|ant-|or-v1-)?[A-Za-z0-9_-]{20,}").unwrap(),
                    Regex::new(r"\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[a-zA-Z0-9_]{20,})").unwrap(),
                    Regex::new(r"\bAIza[0-9A-Za-z_-]{30,}").unwrap(),
                    Regex::new(r"\bAKIA[0-9A-Z]{16}\b").unwrap(),
                    Regex::new(r"\bxox[baprs]-[0-9A-Za-z-]{10,}\b").unwrap(),
                    Regex::new(r"(?i)\b[A-Z0-9._%+-]+@[A-Z0-9.-]+\.[A-Z]{2,}\b").unwrap(),
                    Regex::new(r"\beyJ[\w-]+\.[\w-]+\.[\w-]+").unwrap(),
                    Regex::new(r"(?i)\bBearer[ \t]+[A-Za-z0-9._~+/=-]{12,}").unwrap(),
                ]);
                for re in patterns {
                    let result = re.replace_all(text, |caps: &regex::Captures| {
                        self.hits += 1;
                        let secret = &caps[0];
                        if let Some(marker) = self.markers.get(secret) {
                            return marker.clone();
                        }
                        let marker = format!("{PREFIX}{}]]", Uuid::new_v4().simple());
                        self.originals.insert(marker.clone(), secret.to_owned());
                        self.markers.insert(secret.to_owned(), marker.clone());
                        marker
                    });
                    if let std::borrow::Cow::Owned(changed) = result {
                        *text = changed
                    }
                }
            }
            _ => {}
        }
    }

    pub fn protect(&mut self, body: Bytes) -> Result<Bytes, &'static str> {
        if !self.enabled {
            return Ok(body);
        }
        self.originals.clear();
        self.markers.clear();
        self.hits = 0;
        let mut request: Value =
            serde_json::from_slice(&body).map_err(|_| "Privacy Guard requires valid JSON.")?;
        let fields = request
            .as_object_mut()
            .ok_or("Privacy Guard requires a JSON object.")?;
        for name in [
            "input",
            "messages",
            "system",
            "prompt",
            "instructions",
            "contents",
            "systemInstruction",
            "tools",
            "output",
            "arguments",
        ] {
            if let Some(field) = fields.get_mut(name) {
                self.mask(field)
            }
        }
        if self.hits == 0 {
            return Ok(body);
        }
        Ok(Bytes::from(request.to_string()))
    }

    fn restore(&self, s: &str) -> String {
        static MARKER: OnceLock<Regex> = OnceLock::new();
        MARKER
            .get_or_init(|| Regex::new(r"\[\[exo-[a-f0-9]{32}\]\]").unwrap())
            .replace_all(s, |m: &regex::Captures| {
                self.originals
                    .get(&m[0])
                    .map_or_else(|| m[0].to_owned(), Clone::clone)
            })
            .into_owned()
    }

    fn display(&self, value: &mut Value) {
        match value {
            Value::Array(items) => {
                for item in items {
                    self.display(item)
                }
            }
            Value::Object(map) => {
                let kind = map.get("type").and_then(Value::as_str).unwrap_or("");
                if matches!(
                    kind,
                    "tool_use"
                        | "function_call"
                        | "custom_tool_call"
                        | "server_tool_use"
                        | "function"
                ) || kind.contains("function_call")
                    || kind.contains("tool_use")
                    || map.contains_key("functionCall")
                    || map.contains_key("functionResponse")
                {
                    return;
                }
                for (k, v) in map {
                    if matches!(
                        k.as_str(),
                        "choices"
                            | "message"
                            | "output"
                            | "response"
                            | "item"
                            | "part"
                            | "content"
                            | "text"
                            | "summary"
                            | "output_text"
                            | "refusal"
                            | "reasoning_content"
                            | "candidates"
                            | "parts"
                    ) {
                        self.display(v)
                    }
                }
            }
            Value::String(text) if text.contains(PREFIX) => *text = self.restore(text),
            _ => {}
        }
    }

    pub async fn respond(self, response: Response) -> Response {
        if self.hits == 0 || !response.status().is_success() {
            return response;
        }
        let (mut parts, body) = response.into_parts();
        parts.headers.remove(header::CONTENT_LENGTH);
        parts.headers.remove(header::ETAG);
        parts.headers.insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-store"),
        );
        let sse = parts
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("event-stream"));
        if !sse {
            let Ok(bytes) = axum::body::to_bytes(body, 64 * 1024 * 1024).await else {
                return (StatusCode::BAD_GATEWAY, "Could not read guarded response")
                    .into_response();
            };
            return match serde_json::from_slice::<Value>(&bytes) {
                Ok(mut value) => {
                    self.display(&mut value);
                    Response::from_parts(parts, Body::from(value.to_string()))
                }
                Err(_) => Response::from_parts(parts, Body::from(bytes)),
            };
        }
        let mut stream = body.into_data_stream();
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        tokio::spawn(async move {
            let mut decoder = Events::default();
            loop {
                let next = tokio::select! {_ =tx.closed()=>return,item=stream.next()=>item};
                let eof = next.is_none();
                let data = match next {
                    Some(Ok(chunk)) => chunk,
                    Some(Err(e)) => {
                        let _ = tx.send(Err(std::io::Error::other(e))).await;
                        return;
                    }
                    None => Bytes::new(),
                };

                let out = decoder.push(&self, &data, eof);
                let failed = out.is_err();
                if !out.as_ref().is_ok_and(Bytes::is_empty) && tx.send(out).await.is_err() {
                    return;
                }
                if failed || eof {
                    return;
                }
            }
        });
        Response::from_parts(
            parts,
            Body::from_stream(tokio_stream::wrappers::ReceiverStream::new(rx)),
        )
    }
}

// A network packet may split a UTF-8 code point. Model deltas can also split
// one marker across several JSON events. Buffer just the unfinished suffix
// independently for each response item / content block / choice.
#[derive(Default)]
struct Events {
    line: Vec<u8>,
    partial: HashMap<String, (String, Value)>,
}

impl Events {
    fn delta(
        &mut self,
        guard: &Guard,
        id: String,
        value: &mut Value,
        mut template: Value,
        path: &str,
    ) {
        let Value::String(text) = value else { return };
        let mut current = self.partial.remove(&id).map(|x| x.0).unwrap_or_default();
        current.push_str(text);
        // Hold only a strict prefix of a marker. A complete marker is restored
        // in this event and must never be emitted again during flush.
        let hold = current.rfind("[[").and_then(|i| {
            let suffix = &current[i..];
            (suffix.len() < 40
                && suffix.len() < PREFIX.len() + 32 + 2
                && guard
                    .originals
                    .keys()
                    .any(|marker| marker.starts_with(suffix)))
            .then_some(i)
        });
        let emit = if let Some(i) = hold {
            let tail = current.split_off(i);
            template[path] = Value::String(tail.clone());
            self.partial.insert(id, (tail, template));
            current
        } else {
            current
        };
        *text = guard.restore(&emit);
    }

    // Emit a literal unfinished prefix before a finish event (or EOF), not
    // as part of a tool argument or the next choice.
    fn flush(&mut self, out: &mut Vec<u8>, scope: &str) {
        self.partial.retain(|id, (_, v)| {
            if !id.starts_with(scope) {
                return true;
            }
            if let Some(kind) = v["type"].as_str() {
                out.extend_from_slice(format!("event: {kind}\n").as_bytes());
            }
            out.extend_from_slice(format!("data: {v}\n\n").as_bytes());
            false
        });
    }

    fn event(&mut self, guard: &Guard, value: &mut Value, before: &mut Vec<u8>) {
        use serde_json::json;
        let kind = value["type"].as_str().unwrap_or("").to_owned();
        let key = format!(
            "{}:{}:{}",
            value["output_index"], value["content_index"], value["index"]
        );
        if matches!(
            kind.as_str(),
            "response.output_text.delta"
                | "response.refusal.delta"
                | "response.reasoning_summary_text.delta"
        ) {
            let template = json!({"type":kind, "item_id":value["item_id"], "output_index":value["output_index"], "content_index":value["content_index"]});
            if let Some(text) = value.get_mut("delta") {
                self.delta(guard, format!("{key}:{kind}"), text, template, "delta");
            }
        } else if kind == "content_block_delta" {
            let index = value["index"].clone();
            if let Some(text) = value.pointer_mut("/delta/text") {
                self.delta(
                    guard,
                    key.clone(),
                    text,
                    json!({"type":kind,"index":index}),
                    "delta",
                );
                if let Some((tail, v)) = self.partial.get_mut(&key) {
                    v["delta"] = json!({"type":"text_delta","text":tail});
                }
            }
        } else if let Some(choices) = value.get_mut("choices").and_then(Value::as_array_mut) {
            for (n, choice) in choices.iter_mut().enumerate() {
                let idx = choice["index"].as_u64().unwrap_or(n as u64);
                for pointer in [
                    "/delta/content",
                    "/delta/reasoning_content",
                    "/delta/refusal",
                    "/text",
                ] {
                    if let Some(text) = choice.pointer_mut(pointer) {
                        let id = format!("{idx}{pointer}");
                        self.delta(guard, id.clone(), text, json!({}), "choices");
                        if let Some((tail, v)) = self.partial.get_mut(&id) {
                            let field = pointer.rsplit('/').next().unwrap();
                            let mut c = json!({"index":idx});
                            if pointer == "/text" {
                                c["text"] = json!(tail)
                            } else {
                                c["delta"] = json!({field:tail})
                            }
                            v["choices"] = json!([c]);
                        }
                    }
                }
                if !choice["finish_reason"].is_null() {
                    self.flush(before, &format!("{idx}/"));
                }
            }
        } else {
            match kind.as_str() {
                "response.completed" | "response.failed" | "message_stop" => self.flush(before, ""),
                "response.output_text.done" | "response.refusal.done" | "content_block_stop" => {
                    self.flush(before, &key)
                }
                _ => {}
            }
            guard.display(value);
        }
    }

    fn push(&mut self, guard: &Guard, bytes: &[u8], eof: bool) -> std::io::Result<Bytes> {
        let mut out = Vec::new();
        for chunk in bytes.split_inclusive(|b| *b == b'\n') {
            if self.line.len() + chunk.len() > MAX_LINE {
                return Err(std::io::Error::other("Privacy Guard event too large"));
            }
            self.line.extend_from_slice(chunk);
            if chunk.ends_with(b"\n") {
                self.emit(guard, &mut out);
            }
        }
        if eof && !self.line.is_empty() {
            self.emit(guard, &mut out);
        }
        if eof {
            self.flush(&mut out, "")
        }
        Ok(out.into())
    }

    fn emit(&mut self, guard: &Guard, out: &mut Vec<u8>) {
        if let Some(data) = self.line.strip_prefix(b"data:") {
            if let Ok(mut value) = serde_json::from_slice::<Value>(data) {
                self.event(guard, &mut value, out);
                out.extend_from_slice(b"data: ");
                out.extend_from_slice(value.to_string().as_bytes());
                if self.line.ends_with(b"\r\n") {
                    out.push(b'\r');
                }
                if self.line.ends_with(b"\n") {
                    out.push(b'\n');
                }
                self.line.clear();
                return;
            }
        }
        if self.line.starts_with(b"data: [DONE]") {
            self.flush(out, "")
        }
        out.append(&mut self.line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::Body,
        http::{header, Response},
    };

    fn enabled() -> Guard {
        Guard {
            enabled: true,
            ..Default::default()
        }
    }

    #[test]
    fn masks_secret_and_keeps_tool_arguments_masked() {
        let secret = "sk-proj-123456789012345678901234";
        let mut guard = enabled();
        let body = guard.protect(Bytes::from(format!(
            r#"{{"input":"send {secret}","tools":[{{"type":"function","function":{{"arguments":"{secret}"}}}}]}}"#
        ))).unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(!text.contains(secret));
        assert_eq!(guard.hits, 2);
        let marker = guard.markers.get(secret).unwrap().clone();
        let mut tool = serde_json::json!({"type":"function_call","arguments":marker});
        guard.display(&mut tool);
        assert_eq!(tool["arguments"], marker);
    }

    #[tokio::test]
    async fn restores_json_response_values() {
        let secret = "sk-proj-123456789012345678901234";
        let mut guard = enabled();
        let _ = guard
            .protect(Bytes::from(format!(r#"{{"input":"{secret}"}}"#)))
            .unwrap();
        let marker = guard.markers.get(secret).unwrap();
        let response = Response::builder()
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(format!(r#"{{"output_text":"hello {marker}"}}"#)))
            .unwrap();
        let response = guard.respond(response).await;
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        assert!(String::from_utf8(bytes.to_vec()).unwrap().contains(secret));
    }

    #[tokio::test]
    async fn restores_marker_split_across_sse_events() {
        let secret = "sk-proj-123456789012345678901234";
        let mut guard = enabled();
        let _ = guard
            .protect(Bytes::from(format!(r#"{{"input":"{secret}"}}"#)))
            .unwrap();
        let marker = guard.markers.get(secret).unwrap().clone();
        let midpoint = marker.len() / 2;
        let first = format!(
            "data: {{\"type\":\"response.output_text.delta\",\"delta\":\"{}\"}}\n\n",
            &marker[..midpoint]
        );
        let second = format!("data: {{\"type\":\"response.output_text.delta\",\"delta\":\"{}\"}}\n\ndata: [DONE]\n\n", &marker[midpoint..]);
        let response = Response::builder()
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from_stream(tokio_stream::iter(vec![
                Ok::<_, std::io::Error>(Bytes::from(first)),
                Ok(Bytes::from(second)),
            ])))
            .unwrap();
        let response = guard.respond(response).await;
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(text.contains(secret));
        assert!(!text.contains("[[exo-"));
    }
}
