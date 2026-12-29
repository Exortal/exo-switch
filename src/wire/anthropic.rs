//! Anthropic's Messages API on the way in: the format Claude Code speaks.
//!
//! A Messages request is translated into a Responses request, and the answer
//! back again. Only what both formats can say is carried; thinking blocks and
//! Anthropic's server-side tools, which have no Responses counterpart, are
//! dropped.

use super::{arr, data_of, num, s, sse, text_of, uid};
use bytes::Bytes;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, VecDeque};

// ---------------------------------------------------------------------------
// Request
// ---------------------------------------------------------------------------

/// The system prompt, which arrives as a string or as text blocks.
fn system_text(system: Option<&Value>) -> Option<String> {
    match system {
        Some(Value::String(s)) => (!s.trim().is_empty()).then(|| s.clone()),
        Some(Value::Array(blocks)) => {
            let text: Vec<&str> = blocks
                .iter()
                .filter_map(|b| text_of(b.get("text")))
                .collect();
            (!text.is_empty()).then(|| text.join("\n\n"))
        }
        _ => None,
    }
}

/// Where an image is: inline as a data URL, or by URL.
fn image_url(source: Option<&Value>) -> Option<String> {
    let src = source?;
    match src.get("type").and_then(Value::as_str)? {
        "base64" => Some(format!(
            "data:{};base64,{}",
            s(src.get("media_type")).unwrap_or("image/png"),
            text_of(src.get("data")).unwrap_or("")
        )),
        "url" => s(src.get("url")).map(str::to_string),
        _ => None,
    }
}

/// The media type and bytes of an inline document.
fn inline(source: Option<&Value>) -> Option<(&str, &str)> {
    let src = source?;
    (src.get("type").and_then(Value::as_str) == Some("base64")).then(|| {
        (
            s(src.get("media_type")).unwrap_or("application/octet-stream"),
            text_of(src.get("data")).unwrap_or(""),
        )
    })
}

/// A tool result as Responses wants it: its text, or text and images.
fn tool_output(content: Option<&Value>) -> Value {
    match content {
        None => json!(""),
        Some(Value::String(s)) => json!(s),
        Some(Value::Array(blocks)) => {
            let mut parts = Vec::new();
            for b in blocks {
                if let Some(t) = text_of(b.get("text")) {
                    parts.push(json!({ "type": "input_text", "text": t }));
                } else if let Some(url) = image_url(b.get("source")) {
                    parts.push(json!({ "type": "input_image", "image_url": url }));
                }
            }
            if parts.iter().all(|p| p["type"] == "input_text") {
                let text: Vec<&str> = parts.iter().filter_map(|p| p["text"].as_str()).collect();
                json!(text.join("\n"))
            } else {
                Value::Array(parts)
            }
        }
        Some(_) => json!(""),
    }
}

fn text_part(role: &str, text: &str) -> Value {
    json!({
        "type": if role == "assistant" { "output_text" } else { "input_text" },
        "text": text
    })
}

/// Ends the message being collected, if there is one.
fn flush(input: &mut Vec<Value>, role: &str, parts: &mut Vec<Value>) {
    if !parts.is_empty() {
        input.push(json!({
            "type": "message",
            "role": role,
            "content": std::mem::take(parts)
        }));
    }
}

/// Translates a Messages request into a Responses request.
pub fn to_responses(body: &[u8]) -> Option<Bytes> {
    let req: Value = serde_json::from_slice(body).ok()?;
    let src = req.as_object()?;
    let mut out = Map::new();

    for key in ["model", "stream", "temperature", "top_p", "metadata"] {
        match src.get(key) {
            Some(v) if !v.is_null() => {
                out.insert(key.to_string(), v.clone());
            }
            _ => {}
        }
    }
    if let Some(max) = src.get("max_tokens") {
        out.insert("max_output_tokens".to_string(), max.clone());
    }
    // Effort is a hint, not a transferable signed thinking block.
    let effort = match src
        .get("thinking")
        .and_then(|v| v.get("type"))
        .and_then(Value::as_str)
    {
        Some("disabled") => Some("none"),
        Some("adaptive") => match src
            .get("output_config")
            .and_then(|v| v.get("effort"))
            .and_then(Value::as_str)
        {
            Some("low") => Some("low"),
            Some("high" | "max") => Some("high"),
            _ => Some("medium"),
        },
        Some("enabled") => src
            .get("thinking")
            .and_then(|v| v.get("budget_tokens"))
            .and_then(Value::as_u64)
            .map(|budget| {
                if budget <= 2048 {
                    "low"
                } else if budget <= 8192 {
                    "medium"
                } else {
                    "high"
                }
            }),
        _ => None,
    };
    if let Some(effort) = effort {
        out.insert("reasoning".into(), json!({"effort":effort}));
    }
    if let Some(disabled) = req
        .pointer("/tool_choice/disable_parallel_tool_use")
        .and_then(Value::as_bool)
    {
        out.insert("parallel_tool_calls".into(), json!(!disabled));
    } else if let Some(parallel) = src.get("parallel_tool_calls").and_then(Value::as_bool) {
        out.insert("parallel_tool_calls".into(), json!(parallel));
    }
    if let Some(schema) = req
        .pointer("/output_config/format/schema")
        .filter(|s| s.is_object())
    {
        out.insert(
            "text".into(),
            json!({"format":{"type":"json_schema","name":"response","schema":schema}}),
        );
    }
    if let Some(system) = system_text(src.get("system")) {
        out.insert("instructions".to_string(), json!(system));
    }

    let mut input: Vec<Value> = Vec::new();
    let mut made_up = 0usize;
    let mut fallback_calls: VecDeque<String> = VecDeque::new();
    for msg in arr(src.get("messages")) {
        let role = if msg.get("role").and_then(Value::as_str) == Some("assistant") {
            "assistant"
        } else {
            "user"
        };
        let mut parts: Vec<Value> = Vec::new();
        match msg.get("content") {
            Some(Value::String(text)) => parts.push(text_part(role, text)),
            Some(Value::Array(blocks)) => {
                for b in blocks {
                    match b.get("type").and_then(Value::as_str).unwrap_or("") {
                        "text" => {
                            if let Some(t) = text_of(b.get("text")) {
                                parts.push(text_part(role, t));
                            }
                        }
                        "image" => {
                            if let Some(url) = image_url(b.get("source")) {
                                parts.push(json!({ "type": "input_image", "image_url": url }));
                            }
                        }
                        "document" => {
                            if let Some((mime, data)) = inline(b.get("source")) {
                                made_up += 1;
                                parts.push(json!({
                                    "type": "input_file",
                                    "filename": s(b.get("title")).map(str::to_string)
                                        .unwrap_or_else(|| format!("document_{made_up}.pdf")),
                                    "file_data": format!("data:{mime};base64,{data}")
                                }));
                            }
                        }
                        "tool_use" => {
                            flush(&mut input, role, &mut parts);
                            let input_value = b
                                .get("input")
                                .filter(|v| v.is_object())
                                .cloned()
                                .unwrap_or_else(|| json!({}));
                            let call_id = if let Some(id) = s(b.get("id")) {
                                id.to_string()
                            } else {
                                made_up += 1;
                                let id = format!("call_{made_up}");
                                fallback_calls.push_back(id.clone());
                                id
                            };
                            input.push(json!({
                                "type": "function_call",
                                "call_id": call_id,
                                "name": s(b.get("name")).unwrap_or("tool"),
                                "arguments": input_value.to_string()
                            }));
                        }
                        "tool_result" => {
                            flush(&mut input, role, &mut parts);
                            let call_id = if let Some(id) = s(b.get("tool_use_id")) {
                                id.to_string()
                            } else if let Some(id) = fallback_calls.pop_front() {
                                id
                            } else {
                                made_up += 1;
                                format!("call_{made_up}")
                            };
                            input.push(json!({
                                "type": "function_call_output",
                                "call_id": call_id,
                                "output": tool_output(b.get("content"))
                            }));
                        }
                        // Thinking and Anthropic's own server tools have no counterpart.
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        flush(&mut input, role, &mut parts);
    }

    let mut tools = Vec::new();
    for t in arr(src.get("tools")) {
        // A client's own tool is untyped, or says `custom`. Anything with a
        // type of its own (`web_search_20250305`, `bash_20250125`, ...) runs on
        // Anthropic's servers and has no counterpart elsewhere.
        let server_side = t
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|kind| kind != "custom");
        if let Some(name) = s(t.get("name")).filter(|_| !server_side) {
            tools.push(json!({
                "type": "function",
                "name": name,
                "description": t.get("description").cloned().unwrap_or(json!("")),
                "parameters": t.get("input_schema").cloned()
                    .unwrap_or_else(|| json!({ "type": "object", "properties": {} }))
            }));
        }
    }
    let choice = src
        .get("tool_choice")
        .and_then(|c| c.get("type"))
        .and_then(Value::as_str);
    let choice = match choice {
        Some("any") => Some(json!("required")),
        Some("tool") => s(src.get("tool_choice").and_then(|c| c.get("name")))
            .map(|name| json!({ "type": "function", "name": name })),
        Some("none") => Some(json!("none")),
        // "auto" is the default on both sides.
        _ => None,
    };

    if !input.is_empty() {
        out.insert("input".to_string(), Value::Array(input));
    }
    if !tools.is_empty() {
        out.insert("tools".to_string(), Value::Array(tools));
    }
    if let Some(choice) = choice {
        out.insert("tool_choice".to_string(), choice);
    }
    serde_json::to_vec(&Value::Object(out))
        .ok()
        .map(Bytes::from)
}

// ---------------------------------------------------------------------------
// Answer
// ---------------------------------------------------------------------------

/// The content blocks for one Responses output item: its text, or its call.
fn blocks_for(item: &Value, made_up: &mut usize) -> Vec<Value> {
    match item.get("type").and_then(Value::as_str).unwrap_or("") {
        "message" => {
            let text: String = arr(item.get("content"))
                .iter()
                .filter_map(|p| text_of(p.get("text")))
                .collect();
            if text.is_empty() {
                Vec::new()
            } else {
                vec![json!({ "type": "text", "text": text })]
            }
        }
        "function_call" => {
            *made_up += 1;
            let input = item
                .get("arguments")
                .and_then(Value::as_str)
                .and_then(|a| serde_json::from_str::<Value>(a).ok())
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            vec![json!({
                "type": "tool_use",
                "id": s(item.get("call_id")).map(str::to_string)
                    .unwrap_or_else(|| format!("call_{made_up}")),
                "name": s(item.get("name")).unwrap_or("tool"),
                "input": input
            })]
        }
        // Reasoning is the model's own; the client never asked for it.
        _ => Vec::new(),
    }
}

/// Usage as Anthropic counts it: cache reads are not part of the input.
fn usage(resp: &Value) -> Value {
    let input = num(resp.pointer("/usage/input_tokens")).unwrap_or(0);
    let cached = num(resp.pointer("/usage/input_tokens_details/cached_tokens")).unwrap_or(0);
    let mut u = json!({
        "input_tokens": input.saturating_sub(cached),
        "output_tokens": num(resp.pointer("/usage/output_tokens")).unwrap_or(0)
    });
    if cached > 0 {
        u["cache_read_input_tokens"] = json!(cached);
    }
    u
}

/// Why the model stopped, in Anthropic's words.
fn stop_reason(resp: &Value, tool_use: bool) -> &'static str {
    if tool_use {
        return "tool_use";
    }
    if resp.get("status").and_then(Value::as_str) == Some("incomplete") {
        return if s(resp.pointer("/incomplete_details/reason")) == Some("max_output_tokens") {
            "max_tokens"
        } else {
            "refusal"
        };
    }
    "end_turn"
}

/// The `id` of an answer, which Responses prefixes differently.
fn message_id(id: Option<&str>) -> String {
    match id
        .map(|id| id.trim_start_matches("resp_"))
        .filter(|id| !id.is_empty())
    {
        Some(id) => format!("msg_{id}"),
        None => format!("msg_{}", uid()),
    }
}

/// Translates a Responses answer into a Messages answer.
pub fn from_responses_json(resp: &Value) -> Value {
    let mut made_up = 0usize;
    let mut content: Vec<Value> = Vec::new();
    let mut tool_use = false;
    for item in arr(resp.get("output")) {
        for block in blocks_for(item, &mut made_up) {
            tool_use |= block["type"] == "tool_use";
            content.push(block);
        }
    }
    if content.is_empty() {
        content.push(json!({ "type": "text", "text": "" }));
    }
    json!({
        "id": message_id(s(resp.get("id"))),
        "type": "message",
        "role": "assistant",
        "model": s(resp.get("model")).unwrap_or(""),
        "content": content,
        "stop_reason": stop_reason(resp, tool_use),
        "stop_sequence": null,
        "usage": usage(resp)
    })
}

/// An error body in Anthropic's shape.
pub fn error(status: u16, message: &str) -> Value {
    let kind = match status {
        400 => "invalid_request_error",
        401 => "authentication_error",
        403 => "permission_error",
        404 => "not_found_error",
        413 => "request_too_large",
        429 => "rate_limit_error",
        _ => "api_error",
    };
    json!({ "type": "error", "error": { "type": kind, "message": message } })
}

/// A function call on its way to the client. Its name is known at once when
/// the stream announced the call, and only at the very end when it did not.
struct Tool {
    call_id: String,
    name: Option<String>,
    args: String,
    /// The block a call streams into, once it is open.
    block: Option<usize>,
    done: bool,
}

/// Translates a Responses event stream into a Messages event stream.
///
/// A Messages stream has exactly one content block open at a time, numbered
/// in the order they open, so blocks open lazily on their first content and
/// whatever was open closes first.
pub struct ToAnthropic {
    id: String,
    model: String,
    started: bool,
    finished: bool,
    /// The open block: which Responses item it belongs to, and its index.
    open: Option<(u64, usize)>,
    tools: BTreeMap<u64, Tool>,
    next_block: usize,
    tool_used: bool,
    usage: Value,
    stop: Option<&'static str>,
}

impl ToAnthropic {
    pub fn new() -> Self {
        Self {
            id: format!("msg_{}", uid()),
            model: String::new(),
            started: false,
            finished: false,
            open: None,
            tools: BTreeMap::new(),
            next_block: 0,
            tool_used: false,
            usage: json!({ "input_tokens": 0, "output_tokens": 0 }),
            stop: None,
        }
    }

    fn event(out: &mut Vec<u8>, event: &str, data: &Value) {
        out.extend(sse(Some(event), data));
    }

    fn stop_block(out: &mut Vec<u8>, block: usize) {
        Self::event(
            out,
            "content_block_stop",
            &json!({ "type": "content_block_stop", "index": block }),
        );
    }

    /// `message_start`, which every Messages stream opens with.
    fn start(&mut self, out: &mut Vec<u8>) {
        if self.started {
            return;
        }
        self.started = true;
        let usage = self.usage.clone();
        Self::event(
            out,
            "message_start",
            &json!({
                "type": "message_start",
                "message": {
                    "id": self.id,
                    "type": "message",
                    "role": "assistant",
                    "model": self.model,
                    "content": [],
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage": usage
                }
            }),
        );
    }

    /// The block for the item at Responses `index`, opening it, and closing
    /// whatever else was open, when it is not open yet.
    fn block_for(&mut self, index: u64, first: Value, out: &mut Vec<u8>) -> usize {
        if let Some((open_index, block)) = self.open {
            if open_index == index {
                return block;
            }
            Self::stop_block(out, block);
        }
        let block = self.next_block;
        self.next_block += 1;
        self.open = Some((index, block));
        Self::event(
            out,
            "content_block_start",
            &json!({
                "type": "content_block_start",
                "index": block,
                "content_block": first
            }),
        );
        block
    }

    /// Closes the item at Responses `index`, if it is the open one.
    fn close(&mut self, index: u64, out: &mut Vec<u8>) {
        if let Some((open_index, block)) = self.open {
            if open_index == index {
                Self::stop_block(out, block);
                self.open = None;
            }
        }
    }

    /// The call at Responses `index`, created if this is the first seen of it.
    fn tool(&mut self, index: u64, item_id: Option<&str>) -> &mut Tool {
        self.tools.entry(index).or_insert_with(|| Tool {
            // A stream that never announced the call only names it by item id.
            call_id: item_id
                .and_then(|id| id.strip_prefix("fc_"))
                .filter(|id| !id.is_empty())
                .unwrap_or("call")
                .to_string(),
            name: None,
            args: String::new(),
            block: None,
            done: false,
        })
    }

    /// Where a call of the final list is in the stream. Hidden thoughts take a place
    /// there too, so its position in the list alone would make it a second call.
    fn place_of(&self, position: usize, item: &Value) -> u64 {
        let id = s(item.get("call_id"));
        if let Some((at, _)) = self
            .tools
            .iter()
            .find(|(_, tool)| Some(tool.call_id.as_str()) == id)
        {
            return *at;
        }
        let position = position as u64;
        match self.tools.get(&position) {
            Some(other) if other.name.is_some() => {
                self.tools.keys().max().map_or(0, |last| last + 1)
            }
            _ => position,
        }
    }

    /// Records what the stream says of a call: its id, name, whole arguments.
    fn describe(&mut self, index: u64, item_id: Option<&str>, item: &Value) {
        let tool = self.tool(index, item_id);
        if let Some(call_id) = s(item.get("call_id")) {
            tool.call_id = call_id.to_string();
        }
        if item.get("name").and_then(Value::as_str).is_some() {
            tool.name = s(item.get("name")).map(str::to_string);
        }
        // Arguments already streamed are not sent a second time.
        if tool.block.is_none() {
            if let Some(args) = item.get("arguments").and_then(Value::as_str) {
                tool.args = args.to_string();
            }
        }
    }

    /// Streams a slice of a call's arguments. A call the stream announced
    /// streams as it goes; if another call is currently open (parallel interleaved
    /// tool deltas), buffer this call's args so `send_tool` emits it whole on completion.
    fn arguments(&mut self, index: u64, item_id: Option<&str>, delta: &str, out: &mut Vec<u8>) {
        self.tool(index, item_id).args.push_str(delta);
        let (named, streaming) = {
            let tool = &self.tools[&index];
            (tool.name.is_some(), tool.block.is_some())
        };
        let other_tool_open = self
            .open
            .is_some_and(|(open_idx, _)| open_idx != index && self.tools.contains_key(&open_idx));
        if named && !streaming && !other_tool_open {
            let first = json!({
                "type": "tool_use",
                "id": self.tools[&index].call_id,
                "name": self.tools[&index].name,
                "input": {}
            });
            let block = self.block_for(index, first, out);
            self.tools.get_mut(&index).unwrap().block = Some(block);
        }
        if let Some((_, block)) = self.open.filter(|(open_index, _)| *open_index == index) {
            Self::event(
                out,
                "content_block_delta",
                &json!({
                    "type": "content_block_delta",
                    "index": block,
                    "delta": { "type": "input_json_delta", "partial_json": delta }
                }),
            );
        }
    }

    /// Ends the call at Responses `index`: closing it if it streamed, or
    /// sending it whole if it was buffered until now.
    fn send_tool(&mut self, index: u64, out: &mut Vec<u8>) {
        let (streamed, named, call_id, args) = {
            let Some(tool) = self.tools.get(&index) else {
                return;
            };
            if tool.done {
                return;
            }
            (
                tool.block.is_some(),
                tool.name.clone(),
                tool.call_id.clone(),
                if tool.args.trim().is_empty() {
                    "{}".to_string()
                } else {
                    tool.args.clone()
                },
            )
        };
        if streamed {
            self.close(index, out);
        } else {
            let Some(name) = named else {
                return;
            };
            let first = json!({ "type": "tool_use", "id": call_id, "name": name, "input": {} });
            let block = self.block_for(index, first, out);
            Self::event(
                out,
                "content_block_delta",
                &json!({
                    "type": "content_block_delta",
                    "index": block,
                    "delta": { "type": "input_json_delta", "partial_json": args }
                }),
            );
            self.close(index, out);
        }
        self.tools.get_mut(&index).unwrap().done = true;
        self.tool_used = true;
    }

    /// Takes the id, model and usage a response object carries.
    fn note(&mut self, resp: &Value) {
        if let Some(id) = s(resp.get("id")) {
            self.id = message_id(Some(id));
        }
        if let Some(model) = s(resp.get("model")) {
            self.model = model.to_string();
        }
        if resp.get("usage").is_some() {
            self.usage = usage(resp);
        }
    }

    pub fn push_line(&mut self, line: &str) -> Vec<u8> {
        if self.finished {
            return Vec::new();
        }
        let Some(data) = data_of(line) else {
            return Vec::new();
        };
        if data == "[DONE]" {
            return self.finish();
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let index = num(v.get("output_index")).unwrap_or(0);
        let item = v.get("item");
        let item_type = item
            .and_then(|i| i.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let delta = v.get("delta").and_then(Value::as_str).unwrap_or("");
        let item_id = s(v.get("item_id"));
        match v.get("type").and_then(Value::as_str).unwrap_or("") {
            "response.created" | "response.in_progress" => {
                if let Some(resp) = v.get("response") {
                    self.note(resp);
                }
                self.start(&mut out);
            }
            "response.output_item.added" => {
                if item_type == "function_call" {
                    self.describe(index, item_id, item.unwrap_or(&Value::Null));
                }
            }
            "response.output_text.delta" => {
                self.start(&mut out);
                let block = self.block_for(index, json!({ "type": "text", "text": "" }), &mut out);
                Self::event(
                    &mut out,
                    "content_block_delta",
                    &json!({
                        "type": "content_block_delta",
                        "index": block,
                        "delta": { "type": "text_delta", "text": delta }
                    }),
                );
            }
            "response.function_call_arguments.delta" => {
                self.start(&mut out);
                self.arguments(index, item_id, delta, &mut out);
            }
            "response.function_call_arguments.done" => {
                let tool = self.tool(index, item_id);
                if tool.block.is_none() {
                    tool.args = v
                        .get("arguments")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                }
            }
            "response.output_item.done" => match item_type {
                "message" => self.close(index, &mut out),
                "function_call" => {
                    self.describe(index, item_id, item.unwrap_or(&Value::Null));
                    self.send_tool(index, &mut out);
                }
                _ => {}
            },
            "response.completed" | "response.incomplete" => {
                if let Some(resp) = v.get("response") {
                    self.note(resp);
                    // The final output names every call, even ones the stream
                    // only announced by id. Items sit at their `output_index`.
                    let output = arr(resp.get("output")).to_vec();
                    let tool_use = output.iter().any(|item| {
                        item.get("type").and_then(Value::as_str) == Some("function_call")
                    });
                    for (i, item) in output.iter().enumerate() {
                        if item.get("type").and_then(Value::as_str) == Some("function_call") {
                            self.describe(self.place_of(i, item), None, item);
                        }
                    }
                    self.stop = Some(stop_reason(resp, tool_use));
                }
                out.extend(self.finish());
            }
            "response.failed" => {
                let message = v
                    .pointer("/response/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("The upstream response failed.");
                let err = error(502, message);
                out.extend(sse(Some("error"), &err));
                self.finished = true;
            }
            "error" => {
                out.extend(sse(Some("error"), &v));
                self.finished = true;
            }
            _ => {}
        }
        out
    }

    /// Closes what is open, sends what was held back, and ends the message.
    pub fn finish(&mut self) -> Vec<u8> {
        if self.finished {
            return Vec::new();
        }
        let mut out = Vec::new();
        self.start(&mut out);
        if let Some((_, block)) = self.open.take() {
            Self::stop_block(&mut out, block);
        }
        for index in self.tools.keys().copied().collect::<Vec<_>>() {
            self.send_tool(index, &mut out);
        }
        let stop = self.stop.unwrap_or(if self.tool_used {
            "tool_use"
        } else {
            "end_turn"
        });
        let usage = self.usage.clone();
        Self::event(
            &mut out,
            "message_delta",
            &json!({
                "type": "message_delta",
                "delta": { "stop_reason": stop, "stop_sequence": null },
                "usage": usage
            }),
        );
        Self::event(&mut out, "message_stop", &json!({ "type": "message_stop" }));
        self.finished = true;
        out
    }
}

impl Default for ToAnthropic {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::wire::testkit;

    /// What Claude Code sends: a system prompt of blocks, a turn that calls a
    /// tool, the tool's result, and an image.
    pub(crate) fn messages_request() -> Value {
        json!({
            "model": "claude-sonnet-5-5",
            "max_tokens": 1024,
            "stream": true,
            "temperature": 0.1,
            "system": [
                { "type": "text", "text": "You are Claude Code.", "cache_control": { "type": "ephemeral" } },
                { "type": "text", "text": "Be brief." }
            ],
            "messages": [
                { "role": "user", "content": [
                    { "type": "text", "text": "What is in this picture?" },
                    { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AAAA" } }
                ] },
                { "role": "assistant", "content": [
                    { "type": "thinking", "thinking": "Let me look.", "signature": "sig" },
                    { "type": "text", "text": "I see a table." },
                    { "type": "tool_use", "id": "toolu_1", "name": "lookup", "input": { "q": "x" } }
                ] },
                { "role": "user", "content": [
                    { "type": "tool_result", "tool_use_id": "toolu_1", "content": [{ "type": "text", "text": "found" }] }
                ] }
            ],
            "tools": [
                { "name": "lookup", "description": "Looks things up",
                  "input_schema": { "type": "object", "properties": { "q": { "type": "string" } } } },
                { "type": "web_search_20250305", "name": "web_search", "max_uses": 3 }
            ],
            "tool_choice": { "type": "auto" },
            "metadata": { "user_id": "user_1" }
        })
    }

    fn translate(request: &Value) -> Value {
        serde_json::from_slice(&to_responses(request.to_string().as_bytes()).unwrap()).unwrap()
    }

    #[test]
    fn explicit_thinking_settings_map_to_effort_not_fake_signatures() {
        for (thinking, expected) in [
            (json!({"type":"enabled","budget_tokens":1024}), "low"),
            (json!({"type":"adaptive"}), "high"),
            (json!({"type":"disabled"}), "none"),
        ] {
            let req = json!({"model":"m","messages":[{"role":"user","content":"test"}],"thinking":thinking,"output_config":{"effort":"high"}});
            let mapped: Value =
                serde_json::from_slice(&to_responses(req.to_string().as_bytes()).unwrap()).unwrap();
            assert_eq!(mapped["reasoning"]["effort"], expected);
        }
    }

    #[test]
    fn a_messages_request_becomes_a_responses_request() {
        let out = translate(&messages_request());
        assert_eq!(out["model"], "claude-sonnet-5-5");
        assert_eq!(out["stream"], true);
        assert_eq!(out["max_output_tokens"], 1024);
        assert_eq!(out["temperature"], 0.1);
        assert_eq!(out["metadata"], json!({ "user_id": "user_1" }));
        assert_eq!(out["instructions"], "You are Claude Code.\n\nBe brief.");
        assert!(out.get("parallel_tool_calls").is_none());

        let input = out["input"].as_array().unwrap();
        assert_eq!(input.len(), 4, "thinking has no counterpart and is dropped");
        assert_eq!(
            input[0]["content"][0],
            json!({ "type": "input_text", "text": "What is in this picture?" })
        );
        assert_eq!(
            input[0]["content"][1],
            json!({ "type": "input_image", "image_url": "data:image/png;base64,AAAA" })
        );
        assert_eq!(
            input[1],
            json!({ "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "I see a table." }] })
        );
        assert_eq!(
            input[2],
            json!({
                "type": "function_call", "call_id": "toolu_1", "name": "lookup", "arguments": "{\"q\":\"x\"}"
            })
        );
        assert_eq!(
            input[3],
            json!({ "type": "function_call_output", "call_id": "toolu_1", "output": "found" })
        );

        // Anthropic's own server-side search is left out.
        assert_eq!(
            out["tools"],
            json!([{
                "type": "function",
                "name": "lookup",
                "description": "Looks things up",
                "parameters": { "type": "object", "properties": { "q": { "type": "string" } } }
            }])
        );
        assert!(
            out.get("tool_choice").is_none(),
            "auto is the default on both sides"
        );
    }

    #[test]
    fn sampling_and_user_fields_cross_chat_and_messages() {
        let body = json!({
            "model": "claude-sonnet-5-5",
            "input": "hello",
            "temperature": 0.2,
            "top_p": 0.9,
            "user": "operator-1"
        });
        let encoded = body.to_string();
        let chat: Value = serde_json::from_slice(
            &crate::features::responses_to_chat_completions(encoded.as_bytes()).unwrap(),
        )
        .unwrap();
        assert_eq!(chat["temperature"], 0.2);
        assert_eq!(chat["top_p"], 0.9);
        assert_eq!(chat["user"], "operator-1");

        let messages: Value = serde_json::from_slice(
            &crate::features::responses_to_anthropic_messages(encoded.as_bytes()).unwrap(),
        )
        .unwrap();
        assert_eq!(messages["temperature"], 0.2);
        assert_eq!(messages["top_p"], 0.9);
        assert_eq!(messages["metadata"]["user_id"], "operator-1");
    }

    #[test]
    fn schema_and_named_serial_tool_survive_all_adapters() {
        let mut request = messages_request();
        request["tool_choice"] =
            json!({"type":"tool","name":"lookup","disable_parallel_tool_use":true});
        let schema = json!({"type":"object","properties":{"value":{"type":"string"}}});
        request["output_config"] = json!({"format":{"type":"json_schema","schema":schema}});
        let responses = translate(&request);
        assert_eq!(responses["parallel_tool_calls"], false);
        let body = responses.to_string();
        let decode = |b: bytes::Bytes| serde_json::from_slice::<Value>(&b).unwrap();
        let anthropic =
            decode(crate::features::responses_to_anthropic_messages(body.as_bytes()).unwrap());
        assert_eq!(anthropic["tool_choice"], request["tool_choice"]);
        assert_eq!(anthropic["output_config"]["format"]["schema"], schema);
        let chat = decode(crate::features::responses_to_chat_completions(body.as_bytes()).unwrap());
        assert_eq!(chat["response_format"]["json_schema"]["schema"], schema);
        assert_eq!(chat["tool_choice"]["function"]["name"], "lookup");
        let gemini =
            decode(crate::wire::gemini::from_responses(body.as_bytes(), "gemini-2.5-pro").unwrap());
        assert_eq!(gemini["generationConfig"]["responseJsonSchema"], schema);
    }

    #[test]
    fn tool_choice_and_tool_results_cross_over() {
        let mut request = messages_request();
        request["tool_choice"] = json!({ "type": "any" });
        assert_eq!(translate(&request)["tool_choice"], "required");
        request["tool_choice"] = json!({ "type": "tool", "name": "lookup" });
        assert_eq!(
            translate(&request)["tool_choice"],
            json!({ "type": "function", "name": "lookup" })
        );
        request["tool_choice"] = json!({ "type": "none" });
        assert_eq!(translate(&request)["tool_choice"], "none");
        request["parallel_tool_calls"] = json!(true);
        assert_eq!(translate(&request)["parallel_tool_calls"], true);

        // A result is its text, or its text and images when it has any.
        request["messages"][2]["content"] =
            json!([{ "type": "tool_result", "tool_use_id": "toolu_1", "content": "plain" }]);
        assert_eq!(translate(&request)["input"][3]["output"], "plain");
        request["messages"][2]["content"] = json!([{ "type": "tool_result", "tool_use_id": "toolu_1", "content": [
            { "type": "text", "text": "a shot of it" },
            { "type": "image", "source": { "type": "url", "url": "https://img.example.com/a.png" } }
        ] }]);
        assert_eq!(
            translate(&request)["input"][3]["output"],
            json!([
                { "type": "input_text", "text": "a shot of it" },
                { "type": "input_image", "image_url": "https://img.example.com/a.png" }
            ])
        );
        // A call with no id of its own still gets one, shared with its result.
        request["messages"][1]["content"] =
            json!([{ "type": "tool_use", "name": "lookup", "input": {} }]);
        request["messages"][2]["content"] = json!([{ "type": "tool_result", "content": "ok" }]);
        let out = translate(&request);
        assert_eq!(out["input"][1]["call_id"], "call_1");
        assert_eq!(out["input"][1]["arguments"], "{}");
        assert_eq!(out["input"][2]["call_id"], "call_1");
        assert_eq!(out["input"][2]["output"], "ok");
    }

    #[test]
    fn an_unreadable_request_is_not_translated() {
        assert!(to_responses(b"not json").is_none());
        assert!(to_responses(b"[1, 2]").is_none());
    }

    /// The Responses answer the same call adds up to, as the bridges write it.
    fn responses_answer() -> Value {
        json!({
            "id": "resp_1",
            "object": "response",
            "status": "completed",
            "model": "gpt-x",
            "output": [
                { "type": "reasoning", "id": "rs_1", "summary": [] },
                { "type": "message", "id": "msg_1", "role": "assistant",
                  "content": [{ "type": "output_text", "text": "Hello there", "annotations": [] }] },
                { "type": "function_call", "id": "fc_toolu_9", "call_id": "toolu_9",
                  "name": "lookup", "arguments": "{\"q\":\"x\"}", "status": "completed" }
            ],
            "usage": { "input_tokens": 11, "output_tokens": 5, "input_tokens_details": { "cached_tokens": 3 } }
        })
    }

    #[test]
    fn a_responses_answer_becomes_a_messages_answer() {
        let out = from_responses_json(&responses_answer());
        assert_eq!(out["id"], "msg_1");
        assert_eq!(out["type"], "message");
        assert_eq!(out["role"], "assistant");
        assert_eq!(out["model"], "gpt-x");
        assert_eq!(
            out["content"],
            json!([
                { "type": "text", "text": "Hello there" },
                { "type": "tool_use", "id": "toolu_9", "name": "lookup", "input": { "q": "x" } }
            ])
        );
        assert_eq!(out["stop_reason"], "tool_use");
        assert_eq!(out["stop_sequence"], Value::Null);
        // Cache reads are not part of the input, as Anthropic counts it.
        assert_eq!(
            out["usage"],
            json!({ "input_tokens": 8, "output_tokens": 5, "cache_read_input_tokens": 3 })
        );

        let mut plain = responses_answer();
        plain["output"] = json!(plain["output"].as_array().unwrap()[1]);
        plain["usage"] = json!({ "input_tokens": 4, "output_tokens": 5 });
        let out = from_responses_json(&plain);
        assert_eq!(out["stop_reason"], "end_turn");
        assert_eq!(
            out["usage"],
            json!({ "input_tokens": 4, "output_tokens": 5 })
        );

        plain["status"] = json!("incomplete");
        plain["incomplete_details"] = json!({ "reason": "max_output_tokens" });
        assert_eq!(from_responses_json(&plain)["stop_reason"], "max_tokens");
        plain["incomplete_details"] = json!({ "reason": "content_filter" });
        assert_eq!(from_responses_json(&plain)["stop_reason"], "refusal");

        // With nothing to say, an answer still has a text block.
        let silent = json!({ "id": "resp_2", "model": "m", "status": "completed", "output": [], "usage": {} });
        let out = from_responses_json(&silent);
        assert_eq!(out["content"], json!([{ "type": "text", "text": "" }]));
        assert_eq!(out["id"], "msg_2");
    }

    fn kinds(events: &[(String, Value)]) -> Vec<&str> {
        events.iter().map(|(event, _)| event.as_str()).collect()
    }

    #[test]
    fn chat_provider_arguments_stream_without_duplication() {
        let mut stream = ToAnthropic::new();
        let events = testkit::events(&testkit::run(
            &mut stream,
            &testkit::responses_lines_from_chat(),
        ));
        assert_eq!(
            kinds(&events),
            [
                "message_start",
                "content_block_start",
                "content_block_delta",
                "content_block_delta",
                "content_block_stop",
                "content_block_start",
                "content_block_delta",
                "content_block_delta",
                "content_block_stop",
                "message_delta",
                "message_stop",
            ]
        );
        let block = &events[5].1;
        assert_eq!(
            block["index"], 1,
            "the call comes after the text, in its own block"
        );
        assert_eq!(
            block["content_block"],
            json!({ "type": "tool_use", "id": "call_a", "name": "lookup", "input": {} })
        );
        let arguments: String = events
            .iter()
            .filter_map(|(_, e)| e["delta"]["partial_json"].as_str())
            .collect();
        assert_eq!(arguments, r#"{"q":"x"}"#);
        assert_eq!(
            events[2].1["delta"],
            json!({ "type": "text_delta", "text": "Hel" })
        );
        assert_eq!(
            events[0].1["message"]["usage"]["input_tokens"], 0,
            "not known when the stream starts"
        );
        assert_eq!(events[9].1["delta"]["stop_reason"], "tool_use");
        assert_eq!(
            events[9].1["usage"],
            json!({ "input_tokens": 11, "output_tokens": 5 })
        );
    }

    #[test]
    fn a_stream_that_announces_its_calls_streams_them_live() {
        let mut stream = ToAnthropic::new();
        let events = testkit::events(&testkit::run(
            &mut stream,
            &testkit::responses_lines_from_openai(),
        ));
        assert_eq!(
            kinds(&events),
            [
                "message_start",
                "content_block_start",
                "content_block_delta",
                "content_block_delta",
                "content_block_stop",
                "content_block_start",
                "content_block_delta",
                "content_block_delta",
                "content_block_stop",
                "message_delta",
                "message_stop",
            ]
        );
        assert_eq!(
            events[5].1["content_block"]["name"], "lookup",
            "named before its arguments arrive"
        );
        let streamed: Vec<&str> = events[6..8]
            .iter()
            .map(|(_, data)| data["delta"]["partial_json"].as_str().unwrap())
            .collect();
        assert_eq!(
            streamed,
            ["{\"q\":", "\"x\"}"],
            "streamed once, not repeated whole at the end"
        );
        // One block open at a time, numbered in the order they open.
        let mut open: Vec<u64> = Vec::new();
        for (_, data) in &events {
            match data["type"].as_str().unwrap_or("") {
                "content_block_start" => {
                    assert!(open.is_empty(), "a block was still open");
                    open.push(data["index"].as_u64().unwrap());
                }
                "content_block_stop" => {
                    assert_eq!(open.pop(), data["index"].as_u64(), "blocks close in order");
                }
                _ => {}
            }
            if data["type"] == "content_block_delta" {
                assert_eq!(
                    open.last(),
                    Some(&data["index"].as_u64().unwrap()),
                    "deltas go to the open block"
                );
            }
        }
        assert!(open.is_empty());
        assert_eq!(events[9].1["delta"]["stop_reason"], "tool_use");
        assert_eq!(events[9].1["usage"]["cache_read_input_tokens"], 3);
        assert_eq!(events[0].1["message"]["id"], "msg_1");
    }

    #[test]
    fn an_error_ends_a_messages_stream() {
        let lines = [
            "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\",\"model\":\"m\"}}".to_string(),
            "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"Hi\"}".to_string(),
            "event: error\ndata: {\"type\":\"error\",\"error\":{\"message\":\"Upstream unavailable\",\"type\":\"proxy_error\"}}".to_string(),
            "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"output\":[]}}".to_string(),
        ];
        let mut stream = ToAnthropic::new();
        let events = testkit::events(&testkit::run(&mut stream, &lines));
        assert_eq!(
            kinds(&events),
            [
                "message_start",
                "content_block_start",
                "content_block_delta",
                "error"
            ]
        );
        assert_eq!(events[3].1["error"]["message"], "Upstream unavailable");
    }

    #[test]
    fn a_text_only_answer_is_a_single_closed_block() {
        let lines = [
            "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\",\"model\":\"m\"}}".to_string(),
            "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"Hi\"}".to_string(),
            "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"model\":\"m\",\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"id\":\"msg_1\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"Hi\"}]}],\"usage\":{\"input_tokens\":2,\"output_tokens\":1}}}".to_string(),
            "data: [DONE]".to_string(),
        ];
        let mut stream = ToAnthropic::new();
        let events = testkit::events(&testkit::run(&mut stream, &lines));
        assert_eq!(
            kinds(&events),
            [
                "message_start",
                "content_block_start",
                "content_block_delta",
                "content_block_stop",
                "message_delta",
                "message_stop",
            ]
        );
        assert_eq!(events[4].1["delta"]["stop_reason"], "end_turn");
        assert_eq!(
            events[4].1["usage"],
            json!({ "input_tokens": 2, "output_tokens": 1 })
        );
    }

    #[test]
    fn errors_are_written_in_anthropics_shape() {
        assert_eq!(
            error(429, "slow down"),
            json!({ "type": "error", "error": { "type": "rate_limit_error", "message": "slow down" } })
        );
        assert_eq!(
            error(401, "bad key")["error"]["type"],
            "authentication_error"
        );
        assert_eq!(error(404, "no route")["error"]["type"], "not_found_error");
        assert_eq!(
            error(400, "bad request")["error"]["type"],
            "invalid_request_error"
        );
        assert_eq!(error(503, "down")["error"]["type"], "api_error");
    }
}
