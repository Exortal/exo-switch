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

/// Per-process CSPRNG salt so identical secrets receive the exact same marker
/// across turns within a session (preserving upstream prompt caching) while
/// remaining cryptographically unguessable and never leaking raw hashes.
fn session_salt() -> &'static [u8; 16] {
    static SALT: OnceLock<[u8; 16]> = OnceLock::new();
    SALT.get_or_init(|| *Uuid::new_v4().as_bytes())
}

fn stable_marker(secret: &str) -> String {
    let mut input = Vec::with_capacity(16 + secret.len());
    input.extend_from_slice(session_salt());
    input.extend_from_slice(secret.as_bytes());
    let digest = crate::updater::sha256_hex(&input);
    format!("{PREFIX}{}]]", &digest[..32])
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Policy {
    pub credentials: bool,
    pub email: bool,
    pub ip: bool,
    pub labeled_names: bool,
    pub tool_results: bool,
    pub tool_arguments: bool,
    pub restore_display: bool,
    pub restore_tool_arguments: bool,
    pub restore_file_content: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            credentials: true,
            email: true,
            ip: true,
            labeled_names: true,
            tool_results: true,
            tool_arguments: true,
            restore_display: true,
            restore_tool_arguments: false,
            restore_file_content: true,
        }
    }
}

#[derive(Default)]
pub struct Guard {
    enabled: bool,
    policy: Policy,
    originals: HashMap<String, String>,
    markers: HashMap<String, String>,
    pub hits: usize,
    signed_conflict: bool,
}

impl Guard {
    pub fn from_config(cfg: &crate::config::ProxyConfig) -> Self {
        Self {
            enabled: cfg.privacy_filter_enabled,
            policy: cfg.privacy_policy.clone(),
            ..Default::default()
        }
    }

    pub fn protect_note(&mut self, text: String) -> String {
        if !self.enabled {
            return text;
        }
        let mut value = Value::String(text);
        self.mask(&mut value);
        value.as_str().unwrap_or_default().to_owned()
    }

    fn mask(&mut self, v: &mut Value) {
        match v {
            Value::Array(items) => {
                for item in items {
                    self.mask(item)
                }
            }
            Value::Object(fields) => {
                let kind = fields.get("type").and_then(Value::as_str).unwrap_or("");
                let result = matches!(
                    kind,
                    "function_call_output" | "custom_tool_call_output" | "tool_result"
                ) || fields.get("role").and_then(Value::as_str) == Some("tool");
                if result && !self.policy.tool_results {
                    return;
                }
                let call = matches!(
                    kind,
                    "function_call" | "custom_tool_call" | "tool_use" | "function"
                );
                let signed = ["thoughtSignature", "thought_signature", "signature"]
                    .iter()
                    .any(|k| fields.contains_key(*k));
                let opaque_data = fields.contains_key("mimeType")
                    || fields.contains_key("mime_type")
                    || fields
                        .get("type")
                        .and_then(Value::as_str)
                        .is_some_and(|k| matches!(k, "base64" | "redacted_thinking"));
                let before = self.hits;
                for (key, value) in fields {
                    if (!self.policy.tool_results && key == "functionResponse")
                        || (!self.policy.tool_arguments
                            && (key == "functionCall"
                                || key == "tool_calls"
                                || (call && matches!(key.as_str(), "input" | "arguments"))))
                        || (key == "data" && opaque_data)
                    {
                        continue;
                    }
                    if let Value::String(raw) = value {
                        let key_name = key.to_ascii_lowercase();
                        let sensitive = (self.policy.credentials
                            && matches!(
                                key_name.as_str(),
                                "password"
                                    | "passwd"
                                    | "api_key"
                                    | "apikey"
                                    | "access_token"
                                    | "refresh_token"
                            ))
                            || (self.policy.labeled_names
                                && matches!(
                                    key_name.as_str(),
                                    "full_name" | "fullname" | "first_name" | "last_name"
                                ));
                        if sensitive && !raw.is_empty() {
                            *raw = self.remember(raw);
                            continue;
                        }
                    }
                    if !matches!(
                        key.as_str(),
                        "type"
                            | "role"
                            | "id"
                            | "call_id"
                            | "tool_call_id"
                            | "tool_use_id"
                            | "thoughtSignature"
                            | "thought_signature"
                            | "signature"
                            | "encrypted_content"
                            | "image_url"
                            | "file_data"
                            | "mime_type"
                    ) {
                        self.mask(value)
                    }
                }
                // Signed reasoning or function-call content cannot be edited
                // and still be replayed. Never send it unmasked as a fallback.
                self.signed_conflict |= signed && self.hits != before;
            }
            Value::String(text) => {
                if text.is_empty() {
                    return;
                }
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
                for (index, re) in patterns.iter().enumerate() {
                    if !(if index == 6 {
                        self.policy.email
                    } else {
                        self.policy.credentials
                    }) {
                        continue;
                    }
                    let result =
                        re.replace_all(text, |caps: &regex::Captures| self.remember(&caps[0]));
                    if let std::borrow::Cow::Owned(changed) = result {
                        *text = changed
                    }
                }
                static IP: OnceLock<Regex> = OnceLock::new();
                if self.policy.ip && (text.contains('.') || text.contains(':')) {
                    let ip = IP.get_or_init(|| Regex::new(r"[0-9A-Fa-f:.]+").unwrap());
                    *text = ip
                        .replace_all(text, |c: &regex::Captures| {
                            let raw = &c[0];
                            let candidate = raw.trim_end_matches('.');
                            let candidate = match candidate.split_once(':') {
                                Some((host, port))
                                    if host.parse::<std::net::Ipv4Addr>().is_ok()
                                        && port.parse::<u16>().is_ok() =>
                                {
                                    host
                                }
                                _ => candidate,
                            };
                            if candidate.parse::<std::net::IpAddr>().is_ok() {
                                format!("{}{}", self.remember(candidate), &raw[candidate.len()..])
                            } else {
                                raw.to_owned()
                            }
                        })
                        .into_owned();
                }
                if self.policy.credentials {
                    static PASSWORD: OnceLock<Regex> = OnceLock::new();
                    let re = PASSWORD.get_or_init(|| Regex::new(r#"(?i)\b((?:password|passwd|api[_-]?key|token)["']?\s*[:=]\s*["']?)([^\s"',;{}\[\]]+)"#).unwrap());
                    *text = re
                        .replace_all(text, |c: &regex::Captures| {
                            format!("{}{}", &c[1], self.remember(&c[2]))
                        })
                        .into_owned();
                }
                if self.policy.labeled_names {
                    static NAME: OnceLock<Regex> = OnceLock::new();
                    let re = NAME.get_or_init(|| Regex::new(r#"(?i)\b((?:full[_ ]name|first[_ ]name|last[_ ]name)["']?\s*[:=]\s*["']?|my name is\s+)([\p{L}'-]+(?: [\p{L}'-]+){0,2})"#).unwrap());
                    *text = re
                        .replace_all(text, |c: &regex::Captures| {
                            format!("{}{}", &c[1], self.remember(&c[2]))
                        })
                        .into_owned();
                }
            }
            _ => {}
        }
    }

    fn remember(&mut self, secret: &str) -> String {
        self.hits += 1;
        if let Some(marker) = self.markers.get(secret) {
            return marker.clone();
        }
        let marker = stable_marker(secret);
        self.originals.insert(marker.clone(), secret.to_owned());
        self.markers.insert(secret.to_owned(), marker.clone());
        marker
    }

    pub fn protect(&mut self, body: Bytes) -> Result<Bytes, &'static str> {
        if !self.enabled {
            return Ok(body);
        }
        self.originals.clear();
        self.markers.clear();
        self.hits = 0;
        self.signed_conflict = false;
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
            "system_instruction",
            "generateContentRequest",
            "generate_content_request",
            "tools",
            "output",
            "arguments",
            "metadata",
            "user",
            "user_id",
        ] {
            if let Some(field) = fields.get_mut(name) {
                self.mask(field)
            }
        }
        if self.signed_conflict {
            return Err("Privacy Guard cannot mask signed content without invalidating it. Nothing was sent.");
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

    fn file_fields(name: &str) -> &'static [&'static str] {
        match name {
            "Write" | "write_file" | "write" | "create_file" | "write_to_file" => {
                &["content", "text", "file_text"]
            }
            "Edit" | "edit_file" | "replace" | "replace_in_file" | "str_replace_editor" => &[
                "content",
                "text",
                "file_text",
                "old_string",
                "new_string",
                "oldText",
                "newText",
                "old_str",
                "new_str",
            ],
            _ => &[],
        }
    }

    // Only restore text payloads of recognized write/edit tools. Paths and shell commands stay masked.
    fn file_content(&self, name: &str, args: &mut Value) {
        if self.policy.restore_tool_arguments {
            fn restore_values(guard: &Guard, v: &mut Value) {
                match v {
                    Value::Object(fields) => {
                        fields.values_mut().for_each(|v| restore_values(guard, v))
                    }
                    Value::Array(values) => {
                        values.iter_mut().for_each(|v| restore_values(guard, v))
                    }
                    Value::String(s) => *s = guard.restore(s),
                    _ => {}
                }
            }
            restore_values(self, args);
            return;
        }
        if !self.policy.restore_file_content {
            return;
        }
        if name == "apply_patch" {
            if let Some(Value::String(s)) = args.get_mut("input") {
                *s = self.restore_patch(s);
            }
            return;
        }
        for key in Self::file_fields(name) {
            if let Some(Value::String(s)) = args.get_mut(*key) {
                *s = self.restore(s);
            }
        }
    }

    fn restore_patch(&self, patch: &str) -> String {
        patch
            .split_inclusive('\n')
            .map(|line| {
                if line.starts_with(['+', '-', ' ']) {
                    self.restore(line)
                } else {
                    line.to_string()
                }
            })
            .collect()
    }

    fn restore_tool(&self, call: &mut Value) {
        let name = call["name"].as_str().unwrap_or("").to_string();
        for field in ["args", "input"] {
            if let Some(args) = call.get_mut(field) {
                self.file_content(&name, args);
            }
        }
        if let Some(Value::String(raw)) = call.get_mut("arguments") {
            if let Ok(mut args) = serde_json::from_str::<Value>(raw) {
                let before = args.clone();
                self.file_content(&name, &mut args);
                if args != before {
                    *raw = args.to_string();
                }
            }
        }
    }

    fn display(&self, value: &mut Value) {
        if value["type"] == "custom_tool_call" && value["name"] == "apply_patch" {
            if self.policy.restore_file_content {
                if let Some(Value::String(patch)) = value.get_mut("input") {
                    *patch = self.restore_patch(patch);
                }
            }
            return;
        }
        if let Some(call) = value.get_mut("functionCall") {
            self.restore_tool(call);
            return;
        }
        if matches!(value["type"].as_str(), Some("function_call" | "tool_use")) {
            self.restore_tool(value);
            return;
        }
        if let Some(calls) = value.get_mut("tool_calls").and_then(Value::as_array_mut) {
            for call in calls {
                if let Some(f) = call.get_mut("function") {
                    self.restore_tool(f);
                }
            }
        }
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
                            | "thinking"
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
            Value::String(text) if self.policy.restore_display && text.contains(PREFIX) => {
                *text = self.restore(text)
            }
            _ => {}
        }
    }

    // Native Gemini streamGenerateContent without alt=sse returns a JSON
    // array. Treat it as deltas too: two adjacent chunks can split a marker.
    fn display_body(&self, value: &mut Value) {
        if let Some(items) = value
            .as_array_mut()
            .filter(|items| items.iter().any(|v| v["candidates"].is_array()))
        {
            let mut decoder = Events::default();
            let mut result = Vec::with_capacity(items.len());
            for mut item in items.drain(..) {
                decoder.event(self, &mut item, &mut result);
                result.push(item);
            }
            decoder.flush(&mut result, "");
            *items = result;
        } else {
            self.display(value);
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
                    self.display_body(&mut value);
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
    // A file edit's JSON string may cross SSE frames. Buffer only recognized calls.
    file_args: HashMap<String, (String, String)>,
    line: Vec<u8>,
    partial: HashMap<String, (String, Value)>,
    event_header: Vec<u8>,
}

impl Events {
    fn delta(
        &mut self,
        guard: &Guard,
        id: String,
        value: &mut Value,
        mut template: Value,
        path: &str,
        terminal: bool,
    ) {
        if !guard.policy.restore_display {
            return;
        }
        let Value::String(text) = value else { return };
        let mut current = self.partial.remove(&id).map(|x| x.0).unwrap_or_default();
        current.push_str(text);
        if terminal {
            *text = guard.restore(&current);
            return;
        }
        // Hold only a strict prefix of a marker. A complete marker is restored
        // in this event and must never be emitted again during flush.
        let marker_len = PREFIX.len() + 32 + 2;
        let hold = current
            .rmatch_indices('[')
            .take_while(|(i, _)| current.len() - i < marker_len)
            .filter(|(i, _)| {
                guard
                    .originals
                    .keys()
                    .any(|m| m.starts_with(&current[*i..]))
            })
            .map(|(i, _)| i)
            .last();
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
    fn flush(&mut self, out: &mut Vec<Value>, scope: &str) {
        self.partial.retain(|id, (_, v)| {
            if !id.starts_with(scope) {
                return true;
            }
            if let Some((_, data)) = self.file_args.remove(id) {
                let pointer = match id.split('/').nth(1) {
                    Some("a") => "/delta/partial_json",
                    Some("r") => "/delta",
                    _ => "/choices/0/delta/tool_calls/0/function/arguments",
                };
                if let Some(field) = v.pointer_mut(pointer) {
                    *field = Value::String(data);
                }
            }
            out.push(v.take());
            false
        });
    }

    fn write_flushed(events: Vec<Value>, out: &mut Vec<u8>) {
        for v in events {
            if let Some(kind) = v["type"].as_str() {
                out.extend_from_slice(format!("event: {kind}\n").as_bytes());
            }
            out.extend_from_slice(format!("data: {v}\n\n").as_bytes());
        }
    }

    fn start_file(&mut self, guard: &Guard, id: String, name: Option<&str>) {
        if let Some(name) = name.filter(|s| {
            guard.policy.restore_tool_arguments
                || *s == "apply_patch"
                || !Guard::file_fields(s).is_empty()
        }) {
            if self.file_args.len() < 128 {
                self.file_args
                    .entry(id)
                    .or_insert_with(|| (name.into(), String::new()));
            }
        }
    }

    fn file_delta(
        &mut self,
        guard: &Guard,
        id: &str,
        delta: &mut Value,
        mut template: Value,
        pointer: &str,
    ) {
        let buffered = self
            .file_args
            .values()
            .map(|(_, raw)| raw.len())
            .sum::<usize>();
        let Some((name, pending)) = self.file_args.get_mut(id) else {
            return;
        };
        let Some(piece) = delta.as_str() else { return };
        pending.push_str(piece);
        let complete = piece
            .trim_end()
            .ends_with('}')
            .then(|| serde_json::from_str::<Value>(pending).ok())
            .flatten();
        if let Some(mut args) = complete {
            guard.file_content(name, &mut args);
            *delta = Value::String(args.to_string());
            self.file_args.remove(id);
            self.partial.remove(id);
        } else if pending.len() > 1024 * 1024 || buffered > 4 * 1024 * 1024 {
            *delta = Value::String(std::mem::take(pending));
            self.file_args.remove(id);
            self.partial.remove(id);
        } else {
            // Preserve partial or malformed arguments on EOF, in their original event shape.
            *template.pointer_mut(pointer).unwrap() = Value::String(String::new());
            self.partial.insert(id.into(), (String::new(), template));
            *delta = Value::String(String::new());
        }
    }

    fn file_event(&mut self, guard: &Guard, v: &mut Value, before: &mut Vec<Value>) {
        match v["type"].as_str().unwrap_or("") {
            "response.output_item.added" => self.start_file(
                guard,
                format!("file/r/{}/", v["output_index"]),
                v["item"]["name"].as_str(),
            ),
            "response.function_call_arguments.delta" => {
                let id = format!("file/r/{}/", v["output_index"]);
                if self.file_args.contains_key(&id) {
                    let template = v.clone();
                    if let Some(delta) = v.get_mut("delta") {
                        self.file_delta(guard, &id, delta, template, "/delta");
                    }
                }
            }
            "response.function_call_arguments.done" => {
                let id = format!("file/r/{}/", v["output_index"]);
                self.flush(before, &id);
                if let Some(name) = v["name"].as_str().map(str::to_owned) {
                    let mut call = serde_json::json!({"name":name,"arguments":v["arguments"]});
                    guard.restore_tool(&mut call);
                    v["arguments"] = call["arguments"].take();
                }
            }
            "content_block_start" => {
                self.start_file(
                    guard,
                    format!("file/a/{}/", v["index"]),
                    v["content_block"]["name"].as_str(),
                );
                if let Some(call) = v.get_mut("content_block") {
                    guard.restore_tool(call);
                }
            }
            "content_block_delta" => {
                let id = format!("file/a/{}/", v["index"]);
                if self.file_args.contains_key(&id) {
                    let template = v.clone();
                    if let Some(delta) = v.pointer_mut("/delta/partial_json") {
                        self.file_delta(guard, &id, delta, template, "/delta/partial_json");
                    }
                }
            }
            "content_block_stop" => {
                let id = format!("file/a/{}/", v["index"]);
                self.flush(before, &id);
                self.file_args.remove(&id);
            }
            _ => {}
        }
        if let Some(choices) = v.get_mut("choices").and_then(Value::as_array_mut) {
            for choice in choices {
                let idx = choice["index"].as_u64().unwrap_or(0);
                if let Some(calls) = choice
                    .pointer_mut("/delta/tool_calls")
                    .and_then(Value::as_array_mut)
                {
                    for call in calls {
                        let slot = call["index"].as_u64().unwrap_or(0);
                        let id = format!("file/c/{idx}/{slot}/");
                        self.start_file(guard, id.clone(), call["function"]["name"].as_str());
                        if !self.file_args.contains_key(&id) {
                            continue;
                        }
                        let template = serde_json::json!({"choices":[{"index":idx,"delta":{"tool_calls":[{"index":slot,"function":{"arguments":""}}]}}]});
                        if let Some(delta) = call.pointer_mut("/function/arguments") {
                            self.file_delta(
                                guard,
                                &id,
                                delta,
                                template,
                                "/choices/0/delta/tool_calls/0/function/arguments",
                            );
                        }
                    }
                }
                if !choice["finish_reason"].is_null() {
                    self.flush(before, &format!("file/c/{idx}/"));
                }
            }
        }
    }

    fn event(&mut self, guard: &Guard, value: &mut Value, before: &mut Vec<Value>) {
        use serde_json::json;
        if guard.policy.restore_file_content || guard.policy.restore_tool_arguments {
            self.file_event(guard, value, before);
        }
        let kind = value["type"].as_str().unwrap_or("").to_owned();
        let key = format!(
            "{}:{}:{}:{}:{}:",
            value["item_id"],
            value["output_index"],
            value["content_index"],
            value["summary_index"],
            value["index"]
        );
        if matches!(
            kind.as_str(),
            "response.output_text.delta"
                | "response.refusal.delta"
                | "response.reasoning_text.delta"
                | "response.reasoning_summary_text.delta"
        ) {
            let template = value.clone();
            if let Some(text) = value.get_mut("delta") {
                self.delta(
                    guard,
                    format!("{key}{kind}"),
                    text,
                    template,
                    "delta",
                    false,
                );
            }
        } else if kind == "content_block_delta" {
            let index = value["index"].clone();
            for (field, ty) in [("text", "text_delta"), ("thinking", "thinking_delta")] {
                if let Some(text) = value.pointer_mut(&format!("/delta/{field}")) {
                    let id = format!("{key}/{field}");
                    self.delta(
                        guard,
                        id.clone(),
                        text,
                        json!({"type":kind,"index":index}),
                        "delta",
                        false,
                    );
                    if let Some((tail, v)) = self.partial.get_mut(&id) {
                        v["delta"] = json!({"type":ty, (field):tail});
                    }
                }
            }
        } else if let Some(candidates) = value.get_mut("candidates").and_then(Value::as_array_mut) {
            for (n, candidate) in candidates.iter_mut().enumerate() {
                let idx = candidate["index"].as_u64().unwrap_or(n as u64);
                let scope = format!("gemini/{idx}/");
                let terminal = !candidate["finishReason"].is_null();
                if let Some(parts) = candidate
                    .pointer_mut("/content/parts")
                    .and_then(Value::as_array_mut)
                {
                    let last_text = parts
                        .iter()
                        .rposition(|p| p["text"].is_string() && p["thought"] != true);
                    let last_thought = parts
                        .iter()
                        .rposition(|p| p["text"].is_string() && p["thought"] == true);
                    for (pos, part) in parts.iter_mut().enumerate() {
                        if let Some(call) = part.get_mut("functionCall") {
                            guard.restore_tool(call);
                        }
                        let thought = part["thought"].as_bool().unwrap_or(false);
                        let Some(text) = part.get_mut("text") else {
                            continue;
                        };
                        let id = format!("{scope}{thought}");
                        let last = if thought { last_thought } else { last_text };
                        self.delta(
                            guard,
                            id.clone(),
                            text,
                            json!({}),
                            "candidates",
                            terminal && last == Some(pos),
                        );
                        if let Some((tail, v)) = self.partial.get_mut(&id) {
                            let mut p = json!({"text":tail});
                            if thought {
                                p["thought"] = json!(true);
                            }
                            v["candidates"] =
                                json!([{"index":idx,"content":{"role":"model","parts":[p]}}]);
                        }
                    }
                }
                if !candidate["finishReason"].is_null() {
                    self.flush(before, &scope);
                }
            }
        } else if let Some(choices) = value.get_mut("choices").and_then(Value::as_array_mut) {
            for (n, choice) in choices.iter_mut().enumerate() {
                let idx = choice["index"].as_u64().unwrap_or(n as u64);
                let terminal = !choice["finish_reason"].is_null();
                for pointer in [
                    "/delta/content",
                    "/delta/reasoning_content",
                    "/delta/refusal",
                    "/text",
                ] {
                    if let Some(text) = choice.pointer_mut(pointer) {
                        let id = format!("{idx}{pointer}");
                        self.delta(guard, id.clone(), text, json!({}), "choices", terminal);
                        if let Some((tail, v)) = self.partial.get_mut(&id) {
                            let field = pointer.rsplit('/').next().unwrap();
                            let mut c = json!({"index":idx});
                            if pointer == "/text" {
                                c["text"] = json!(tail)
                            } else {
                                c["delta"] = json!({(field):tail})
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
                "response.completed"
                | "response.failed"
                | "response.incomplete"
                | "message_stop" => self.flush(before, ""),
                "response.output_text.done"
                | "response.refusal.done"
                | "response.reasoning_text.done"
                | "response.reasoning_summary_text.done"
                | "content_block_stop" => self.flush(before, &key),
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
            let mut before = Vec::new();
            self.flush(&mut before, "");
            Self::write_flushed(before, &mut out);
        }
        Ok(out.into())
    }

    fn emit(&mut self, guard: &Guard, out: &mut Vec<u8>) {
        if self.line.starts_with(b"event:") {
            std::mem::swap(&mut self.line, &mut self.event_header);
            self.line.clear();
            return;
        }
        if let Some(data) = self.line.strip_prefix(b"data:") {
            if let Ok(mut value) = serde_json::from_slice::<Value>(data) {
                let mut before = Vec::new();
                self.event(guard, &mut value, &mut before);
                Self::write_flushed(before, out);
                out.append(&mut self.event_header);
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
        if self
            .line
            .strip_prefix(b"data:")
            .is_some_and(|rest| rest.trim_ascii().starts_with(b"[DONE]"))
        {
            let mut before = Vec::new();
            self.flush(&mut before, "");
            Self::write_flushed(before, out);
        }
        out.append(&mut self.event_header);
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
    fn signed_replay_is_never_silently_corrupted() {
        let mut guard = enabled();
        assert!(guard.protect(Bytes::from_static(br#"{"messages":[{"content":[{"type":"thinking","thinking":"owner@example.test","signature":"opaque"}]}]}"#)).is_err());
        let safe = Bytes::from_static(br#"{"messages":[{"content":[{"type":"thinking","thinking":"ordinary text","signature":"opaque"}]}]}"#);
        assert_eq!(guard.protect(safe.clone()).unwrap(), safe);
        let tool = Bytes::from_static(br#"{"input":[{"data":"owner@example.test"}]}"#);
        assert_ne!(guard.protect(tool.clone()).unwrap(), tool);
    }

    #[test]
    fn file_edit_deltas_restore_contents_and_keep_paths_masked() {
        let mut guard = enabled();
        let source = Bytes::from_static(br#"{"input":"owner@example.test 2001:db8::1 192.0.2.5 password=example123 Full name: Test Person"}"#);
        let body = guard.protect(source).unwrap();
        let body = std::str::from_utf8(&body).unwrap();
        for raw in [
            "owner@example.test",
            "2001:db8::1",
            "192.0.2.5",
            "example123",
            "Test Person",
        ] {
            assert!(!body.contains(raw), "unmasked fixture: {raw}");
        }
        let m = guard.markers["owner@example.test"].clone();
        let mut stream = Events::default();
        let mut before = vec![];
        stream.event(&guard, &mut serde_json::json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","name":"Write"}}), &mut before);
        let args = serde_json::json!({"file_path":m,"content":m}).to_string();
        let mut result = String::new();
        for chunk in args.as_bytes().chunks(7) {
            let mut event = serde_json::json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":std::str::from_utf8(chunk).unwrap()}});
            stream.event(&guard, &mut event, &mut before);
            result.push_str(
                event
                    .pointer("/delta/partial_json")
                    .unwrap()
                    .as_str()
                    .unwrap(),
            );
        }
        assert!(before.is_empty());
        assert_eq!(
            serde_json::from_str::<Value>(&result).unwrap(),
            serde_json::json!({"file_path":m,"content":"owner@example.test"})
        );
        guard.policy.restore_display = false;
        let mut value = serde_json::json!({"text":m});
        guard.display(&mut value);
        assert_eq!(value["text"], m);
    }

    #[test]
    fn masks_common_metadata_and_user_fields_too() {
        let mut guard = enabled();
        let body = guard
            .protect(Bytes::from(
                serde_json::json!({
                    "input": "hello",
                    "metadata": {"email": "owner@example.test"},
                    "user": "visitor@example.test",
                    "user_id": "visitor@example.test"
                })
                .to_string(),
            ))
            .unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(!text.contains("owner@example.test"));
        assert!(!text.contains("visitor@example.test"));
        assert_eq!(guard.hits, 3);
    }

    #[test]
    fn masks_secret_and_keeps_tool_arguments_masked() {
        let secret = "Bearer synthetic-test-only";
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

    #[test]
    fn common_editor_tool_payloads_restore_but_paths_stay_masked() {
        let secret = "owner@example.test";
        let mut guard = enabled();
        guard
            .protect(Bytes::from(format!(
                r#"{{"input":"write this to {secret}"}}"#
            )))
            .unwrap();
        let marker = guard.markers[secret].clone();
        let mut call = serde_json::json!({
            "type": "tool_use",
            "name": "str_replace_editor",
            "input": {
                "command": "str_replace",
                "path": marker,
                "old_str": marker,
                "new_str": marker
            }
        });
        guard.display(&mut call);
        assert_eq!(call["input"]["path"], marker);
        assert_eq!(call["input"]["old_str"], secret);
        assert_eq!(call["input"]["new_str"], secret);
    }

    #[tokio::test]
    async fn restores_json_response_values() {
        let secret = "operator@example.test";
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

    #[test]
    fn every_marker_split_roundtrips_in_native_text_streams() {
        use serde_json::json;
        let mut guard = enabled();
        guard
            .protect(Bytes::from_static(br#"{"input":"patient@example.test"}"#))
            .unwrap();
        let marker = guard.markers["patient@example.test"].clone();
        for i in 1..marker.len() {
            let (a, b) = marker.split_at(i);
            for proto in ["responses", "chat", "messages", "gemini"] {
                let mut decoder = Events::default();
                let mut bytes = Vec::new();
                for text in [a, b] {
                    let event = match proto {
                        "responses" => json!({"type":"response.output_text.delta","delta":text}),
                        "chat" => json!({"choices":[{"index":1,"delta":{"content":text}}]}),
                        "messages" => {
                            json!({"type":"content_block_delta","index":2,"delta":{"type":"text_delta","text":text}})
                        }
                        _ => {
                            json!({"candidates":[{"index":0,"content":{"parts":[{"text":text}]}}]})
                        }
                    };
                    for packet in format!("data: {event}\r\n\r\n").as_bytes().chunks(3) {
                        bytes.extend(decoder.push(&guard, packet, false).unwrap());
                    }
                }
                bytes.extend(decoder.push(&guard, &[], true).unwrap());
                let wire = String::from_utf8(bytes).unwrap();
                assert_eq!(
                    wire.matches("patient@example.test").count(),
                    1,
                    "{proto} split {i}"
                );
                assert!(!wire.contains(PREFIX));
            }
        }
    }
    #[test]
    fn gemini_count_wrapper_and_final_json_stream_chunk_are_guarded() {
        use serde_json::json;
        let mut guard = enabled();
        let protected = guard
            .protect(Bytes::from(
                json!({"generateContentRequest":{
            "contents":[{"parts":[{"text":"owner@example.test"}]}]}})
                .to_string(),
            ))
            .unwrap();
        assert!(!String::from_utf8_lossy(&protected).contains("owner@example.test"));
        let marker = &guard.markers["owner@example.test"];
        let (a, b) = marker.split_at(10);
        let mut chunks = json!([
            {"candidates":[{"content":{"parts":[{"text":a}]}}]},
            {"candidates":[{"content":{"parts":[{"text":format!("{b} literal [")}]}, "finishReason":"STOP"}]}
        ]);
        guard.display_body(&mut chunks);
        assert_eq!(
            chunks[0]["candidates"][0]["content"]["parts"][0]["text"],
            ""
        );
        assert_eq!(
            chunks[1]["candidates"][0]["content"]["parts"][0]["text"],
            "owner@example.test literal ["
        );
    }

    #[tokio::test]
    async fn restores_marker_split_across_sse_events() {
        let secret = "operator@example.test";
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

    #[test]
    fn same_secret_produces_stable_marker_across_requests() {
        let mut turn1 = enabled();
        let mut turn2 = enabled();
        let req = Bytes::from_static(br#"{"input":"author@example.test"}"#);
        let out1 = turn1.protect(req.clone()).unwrap();
        let out2 = turn2.protect(req).unwrap();
        assert_eq!(out1, out2);
        assert_eq!(
            turn1.markers.get("author@example.test"),
            turn2.markers.get("author@example.test")
        );
        // Fine-grained GitHub PATs (`github_pat_`) must not be skipped by pre-filter.
        let pat = "github_pat_1234567890abcdefghij1234";
        let mut pat_guard = enabled();
        let pat_out = pat_guard
            .protect(Bytes::from(format!(r#"{{"input":"token {pat}"}}"#)))
            .unwrap();
        assert!(!String::from_utf8_lossy(&pat_out).contains(pat));
        assert_eq!(pat_guard.hits, 1);
    }
}
