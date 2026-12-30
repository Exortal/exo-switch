//! Gemini's `generateContent`, in both directions.
//!
//! Gemini CLI and Antigravity speak it on the way in; Google's API and the
//! relays built for it speak it on the way out. Inside the proxy a request
//! and its answer are Responses, so both directions pass through here.
//!
//! Two things Gemini does differently are worth knowing. A call carries no id
//! of its own unless the model gives it one, so a result is matched to its
//! call by tool name, in order. And a part flagged `thought` is the model's
//! reasoning, which has no Responses counterpart: it is left out here.

use super::{arr, data_of, now, num, s, signatures, split_data_url, sse, text_of, uid};
use crate::features::{numbered_event, responses_usage};
use bytes::Bytes;
use serde_json::{json, Map, Value};
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, VecDeque};

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

/// A `models/{model}:generateContent` call, which is also how
/// `:streamGenerateContent` arrives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeminiCall {
    pub model: String,
    pub stream: bool,
}

/// The last colon separates the action. Qualified model IDs can themselves
/// contain slashes and colons (e.g. `exo/relay/org/model:free`).
pub(crate) fn model_action(subpath: &str) -> Option<(&str, &str)> {
    // Also recognize project-scoped paths for metering and Privacy Guard.
    // Only the standard resource form is rewritten by the generation adapter.
    let mut tail = subpath.trim_matches('/');
    loop {
        let (segment, rest) = tail.split_once('/')?;
        tail = rest;
        if segment.eq_ignore_ascii_case("models") {
            break;
        }
    }
    let (model, action) = tail.rsplit_once(':')?;
    let model = model.strip_prefix("models/").unwrap_or(model).trim();
    if model.is_empty()
        || !["generateContent", "streamGenerateContent", "countTokens"]
            .iter()
            .any(|known| action.eq_ignore_ascii_case(known))
    {
        return None;
    }
    Some((model, action))
}

pub fn parse_call(subpath: &str) -> Option<GeminiCall> {
    let (model, action) = model_action(subpath)?;
    if action.eq_ignore_ascii_case("countTokens") {
        return None;
    }
    Some(GeminiCall {
        model: model.to_owned(),
        stream: action.eq_ignore_ascii_case("streamGenerateContent"),
    })
}

/// Whether a path is Gemini's model listing, `GET …/v1beta/models`.
pub fn is_model_list(subpath: &str) -> bool {
    matches!(
        subpath.trim_matches('/').to_ascii_lowercase().as_str(),
        "models" | "v1/models" | "v1beta/models" | "v1alpha/models"
    )
}

/// Whether a path is Gemini's `:countTokens`.
pub fn is_count_tokens(subpath: &str) -> bool {
    model_action(subpath).is_some_and(|(_, action)| action.eq_ignore_ascii_case("countTokens"))
}

/// Vertex-style resource paths carry project/location/publisher segments before
/// `models/`; standard Gemini requests start directly at `models/`.
pub fn is_project_resource_path(subpath: &str) -> bool {
    model_action(subpath).is_some_and(|_| {
        !subpath
            .trim_matches('/')
            .split('/')
            .next()
            .is_some_and(|first| first.eq_ignore_ascii_case("models"))
    })
}

/// `models/gemini-2.5-pro` -> `gemini-2.5-pro`: the resource name clients
/// often use, which must not end up in a URL twice.
pub fn bare_model(model: &str) -> String {
    let trimmed = model.trim().trim_start_matches('/');
    trimmed
        .strip_prefix("models/")
        .unwrap_or(trimmed)
        .to_string()
}

// ---------------------------------------------------------------------------
// URLs
// ---------------------------------------------------------------------------

/// `https://host/v1beta` and `gemini-2.5-pro` ->
/// `…/v1beta/models/gemini-2.5-pro:generateContent`. A streaming call asks
/// for SSE, the form the bridge reads.
pub fn generate_url(base: &str, model: &str, stream: bool) -> String {
    let action = if stream {
        "streamGenerateContent?alt=sse"
    } else {
        "generateContent"
    };
    format!(
        "{}/models/{}:{}",
        base.trim_end_matches('/'),
        encode_segment(&bare_model(model)),
        action
    )
}

pub fn count_url(base: &str, model: &str) -> String {
    format!(
        "{}/models/{}:countTokens",
        base.trim_end_matches('/'),
        encode_segment(&bare_model(model))
    )
}

/// Percent-encodes a path segment, leaving unreserved characters alone.
fn encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Google's OpenAI compatibility path expects Chat Completions and bearer
/// auth, even though it is on the same host as native Gemini.
pub(crate) fn is_openai_compat(url: &str) -> bool {
    url.trim_end_matches('/')
        .to_ascii_lowercase()
        .ends_with("/v1beta/openai")
}

pub fn is_gemini_endpoint(url: &str) -> bool {
    if is_openai_compat(url) {
        return false;
    }
    let host = crate::config::extract_host(url);
    let lower = url.trim_end_matches('/').to_ascii_lowercase();
    host == "generativelanguage.googleapis.com"
        || host == "ai.google.dev"
        || lower.ends_with("/v1beta")
        || lower.ends_with("/v1alpha")
}

// ---------------------------------------------------------------------------
// Request: Gemini -> Responses
// ---------------------------------------------------------------------------

fn message(role: &str, content: Value) -> Value {
    json!({ "type": "message", "role": role, "content": content })
}

/// A message's text and images as Responses content parts. A text part of an
/// assistant turn is `output_text`; anything else is input.
fn content_parts(role: &str, content: &Value) -> Vec<Value> {
    let mut parts = Vec::new();
    match content {
        Value::String(text) => {
            if !text.is_empty() {
                parts.push(json!({ "type": "input_text", "text": text }));
            }
        }
        Value::Array(blocks) => {
            for block in blocks {
                if let Some(text) = text_of(block.get("text")) {
                    parts.push(json!({
                        "type": if role == "assistant" { "output_text" } else { "input_text" },
                        "text": text
                    }));
                    continue;
                }
                let url = block
                    .get("image_url")
                    .and_then(|u| u.as_str().or_else(|| u.get("url").and_then(Value::as_str)))
                    .or_else(|| block.get("url").and_then(Value::as_str));
                if let Some(url) = url {
                    parts.push(json!({ "type": "input_image", "image_url": url }));
                }
            }
        }
        _ => {}
    }
    parts
}

/// The image a Gemini part holds, as a Responses content part, if it holds one.
fn image_part(part: &Value) -> Option<Value> {
    if let Some(data) = part.get("inlineData") {
        return Some(json!({
            "type": "input_image",
            "image_url": format!(
                "data:{};base64,{}",
                s(data.get("mimeType")).unwrap_or("image/png"),
                text_of(data.get("data")).unwrap_or("")
            )
        }));
    }
    let file = part.get("fileData")?;
    let is_image = match file.get("mimeType").and_then(Value::as_str) {
        Some(mime) => mime.starts_with("image/"),
        None => true,
    };
    (is_image && s(file.get("fileUri")).is_some())
        .then(|| json!({ "type": "input_image", "image_url": file.get("fileUri") }))
}

/// `thinkingConfig` as the effort ladder Responses uses. Budgets are the
/// documented Gemini 2.5 ones; 3 and later say the level outright.
fn thinking_effort(config: Option<&Value>) -> Option<&'static str> {
    let config = config?;
    if let Some(level) = s(config.get("thinkingLevel")) {
        return Some(match level.to_ascii_lowercase().as_str() {
            "minimal" => "minimal",
            "low" => "low",
            "medium" => "medium",
            _ => "high",
        });
    }
    Some(match num(config.get("thinkingBudget"))? {
        0 => "none",
        1..=1024 => "low",
        1025..=8192 => "medium",
        _ => "high",
    })
}

/// How tools may be called, in Responses' words.
fn tool_choice(src: Option<&Value>) -> Option<Value> {
    let mode = src
        .and_then(|c| c.pointer("/functionCallingConfig/mode"))
        .and_then(Value::as_str)?;
    let only = src
        .and_then(|c| c.pointer("/functionCallingConfig/allowedFunctionNames"))
        .and_then(Value::as_array)
        .and_then(|names| names.first())
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .map(|name| json!({ "type": "function", "name": name }));
    Some(match mode.to_ascii_uppercase().as_str() {
        "NONE" => json!("none"),
        "ANY" => only.unwrap_or(json!("required")),
        _ => json!("auto"),
    })
}

// Gemini's OpenAPI dialect uses uppercase type names and nullable: true.
// Walk only schema positions: properties named "nullable", examples, enum
// values and default objects are user data, not schema keywords.
fn json_schema(mut schema: Value) -> Value {
    fn normalize(schema: &mut Value) {
        let Some(obj) = schema.as_object_mut() else {
            return;
        };
        for key in [
            "properties",
            "patternProperties",
            "definitions",
            "$defs",
            "dependentSchemas",
        ] {
            if let Some(fields) = obj.get_mut(key).and_then(Value::as_object_mut) {
                for field in fields.values_mut() {
                    normalize(field);
                }
            }
        }
        for key in [
            "items",
            "prefixItems",
            "contains",
            "additionalProperties",
            "propertyNames",
            "allOf",
            "anyOf",
            "oneOf",
            "not",
            "if",
            "then",
            "else",
            "unevaluatedProperties",
        ] {
            if let Some(child) = obj.get_mut(key) {
                if let Some(list) = child.as_array_mut() {
                    for sub in list {
                        normalize(sub);
                    }
                } else {
                    normalize(child);
                }
            }
        }
        match obj.get_mut("type") {
            Some(Value::String(s)) => s.make_ascii_lowercase(),
            Some(Value::Array(types)) => {
                for ty in types {
                    if let Value::String(s) = ty {
                        s.make_ascii_lowercase();
                    }
                }
            }
            _ => {}
        }
        if obj.remove("nullable") == Some(Value::Bool(true)) {
            // Adding "null" to type alone would still exclude it via enum,
            // const, references or combinators.
            let non_null = schema.take();
            *schema = json!({"anyOf":[non_null, {"type":"null"}]});
        }
    }
    normalize(&mut schema);
    schema
}

fn parameters(declaration: &Value) -> Value {
    ["parameters", "parametersJsonSchema"]
        .into_iter()
        .find_map(|k| declaration.get(k).filter(|v| v.is_object()).cloned())
        .map(json_schema)
        .unwrap_or_else(|| json!({ "type":"object", "properties":{} }))
}

/// Translates a `generateContent` request into a Responses request.
pub fn to_responses(body: &[u8], model: &str, stream: bool) -> Option<Bytes> {
    let req: Value = serde_json::from_slice(body).ok()?;
    let src = req.as_object()?;
    let mut out = Map::new();
    out.insert("model".to_string(), json!(model));
    out.insert("stream".to_string(), json!(stream));

    // The system prompt is text parts, or sometimes a bare string.
    let system: String = match src.get("systemInstruction") {
        Some(Value::String(s)) => s.clone(),
        Some(instruction) => arr(instruction.get("parts"))
            .iter()
            .filter_map(|p| text_of(p.get("text")))
            .collect::<Vec<_>>()
            .join("\n\n"),
        None => String::new(),
    };
    if !system.trim().is_empty() {
        out.insert("instructions".to_string(), json!(system));
    }

    let mut input: Vec<Value> = Vec::new();
    // A result without an id answers the oldest unanswered call of its tool.
    let mut unanswered: HashMap<String, VecDeque<String>> = HashMap::new();
    let mut made_up = 0usize;
    for content in arr(src.get("contents")) {
        let role = if content.get("role").and_then(Value::as_str) == Some("model") {
            "assistant"
        } else {
            "user"
        };
        let mut held: Vec<Value> = Vec::new();
        for part in arr(content.get("parts")) {
            // The model's reasoning stays the model's.
            if part.get("thought").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let call = part.get("functionCall");
            let result = if call.is_some() {
                None
            } else {
                part.get("functionResponse")
            };
            if call.is_some() || result.is_some() {
                let is_call = call.is_some();
                let block = call.or(result).unwrap();
                if !held.is_empty() {
                    input.push(message(role, Value::Array(std::mem::take(&mut held))));
                }
                let name = s(block.get("name")).unwrap_or("tool").to_string();
                let given = block
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty());
                let id = if is_call {
                    let id = given.map(str::to_string).unwrap_or_else(|| {
                        made_up += 1;
                        format!("call_{made_up}")
                    });
                    unanswered
                        .entry(name.clone())
                        .or_default()
                        .push_back(id.clone());
                    id
                } else {
                    match given
                        .map(str::to_string)
                        .or_else(|| unanswered.get_mut(&name).and_then(VecDeque::pop_front))
                    {
                        Some(id) => id,
                        None => {
                            made_up += 1;
                            format!("call_{made_up}")
                        }
                    }
                };
                if is_call {
                    let args = block
                        .get("args")
                        .filter(|a| a.is_object())
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    input.push(json!({
                        "type": "function_call",
                        "call_id": id,
                        "name": name,
                        "arguments": args.to_string()
                    }));
                } else {
                    // A result is an object; a bare string is wrapped.
                    let response = match block.get("response") {
                        Some(v) if v.is_object() => v.clone(),
                        Some(Value::String(s)) => json!({ "result": s }),
                        _ => json!({}),
                    };
                    input.push(json!({
                        "type": "function_call_output",
                        "call_id": id,
                        "output": response.to_string()
                    }));
                }
                continue;
            }
            if let Some(image) = image_part(part) {
                if role == "user" {
                    held.push(image);
                }
            } else {
                held.extend(content_parts(role, &json!([part])));
            }
        }
        if !held.is_empty() {
            input.push(message(role, Value::Array(held)));
        }
    }
    if !input.is_empty() {
        out.insert("input".to_string(), Value::Array(input));
    }

    let mut tools = Vec::new();
    for tool in arr(src.get("tools")) {
        // Google's own tools (search, URL context, code execution) have no
        // counterpart on another provider.
        for declaration in arr(tool.get("functionDeclarations")) {
            if let Some(name) = s(declaration.get("name")) {
                tools.push(json!({
                    "type": "function",
                    "name": name,
                    "description": declaration.get("description").cloned().unwrap_or(json!("")),
                    "parameters": parameters(declaration)
                }));
            }
        }
    }
    if !tools.is_empty() {
        out.insert("tools".to_string(), Value::Array(tools));
    }
    if let Some(choice) = tool_choice(src.get("toolConfig")) {
        out.insert("tool_choice".to_string(), choice);
    }

    if let Some(cfg) = src.get("generationConfig").and_then(Value::as_object) {
        for (theirs, ours) in [
            ("temperature", "temperature"),
            ("topP", "top_p"),
            ("maxOutputTokens", "max_output_tokens"),
            ("frequencyPenalty", "frequency_penalty"),
            ("presencePenalty", "presence_penalty"),
        ] {
            if let Some(v) = cfg.get(theirs).filter(|v| v.is_number()) {
                out.insert(ours.to_string(), v.clone());
            }
        }
        if let Some(effort) = thinking_effort(cfg.get("thinkingConfig")) {
            out.insert("reasoning".to_string(), json!({ "effort": effort }));
        }
        // A schema the answer has to fit.
        let json_wanted = s(cfg.get("responseMimeType")).is_some_and(|m| m.contains("json"));
        match cfg
            .get("responseJsonSchema")
            .filter(|v| v.is_object())
            .or_else(|| cfg.get("responseSchema").filter(|v| v.is_object()))
        {
            Some(schema) => {
                out.insert(
                    "text".to_string(),
                    json!({
                        "format": { "type": "json_schema", "name": "response", "schema": json_schema(schema.clone()) }
                    }),
                );
            }
            None if json_wanted => {
                out.insert(
                    "text".to_string(),
                    json!({ "format": { "type": "json_object" } }),
                );
            }
            None => {}
        }
    }
    serde_json::to_vec(&Value::Object(out))
        .ok()
        .map(Bytes::from)
}

// ---------------------------------------------------------------------------
// Request: Responses -> Gemini
// ---------------------------------------------------------------------------

/// Which generation of Gemini a model is, for the settings they disagree on.
fn gemini_generation(model: &str) -> Option<u32> {
    let bare = bare_model(model);
    let rest = bare.strip_prefix("gemini-")?;
    rest.chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .ok()
}

/// The reasoning setting for a Gemini model: 2.5 takes a token budget, and
/// 3 and later a level. Sending both is an error.
pub fn thinking_config(model: &str, effort: &str) -> Value {
    if gemini_generation(model).is_some_and(|generation| generation >= 3) {
        let level = match effort {
            "none" | "minimal" => "minimal",
            "low" => "low",
            "medium" => "medium",
            _ => "high",
        };
        json!({ "thinkingConfig": { "thinkingLevel": level } })
    } else {
        let budget = match effort {
            "none" | "minimal" => 0,
            "low" => 1024,
            "medium" => 8192,
            _ => 24576,
        };
        json!({ "thinkingConfig": { "thinkingBudget": budget } })
    }
}

/// A Gemini part for an image: inline bytes when there are any, else a URI.
fn image_gemini_part(url: &str) -> Value {
    match split_data_url(url) {
        Some((mime, data)) => json!({ "inlineData": { "mimeType": mime, "data": data } }),
        None => json!({ "fileData": { "fileUri": url } }),
    }
}

/// A Responses tool result as Gemini's `response` object: the JSON it holds,
/// or its text under `result`.
fn result_response(output: &Value) -> Value {
    let text = match output {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| text_of(b.get("text")))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(v @ Value::Object(_)) => v,
        _ => json!({ "result": text }),
    }
}

/// Gemini keeps adjacent parts of the same role in one content turn. Responses
/// can represent each item separately, so join those turns before sending the
/// request upstream.
fn merge_turns(contents: Vec<Value>) -> Vec<Value> {
    let mut merged: Vec<Value> = Vec::with_capacity(contents.len());
    for content in contents {
        let role = content.get("role").and_then(Value::as_str);
        let can_merge = role.is_some_and(|role| {
            merged
                .last()
                .and_then(|previous| previous.get("role"))
                .and_then(Value::as_str)
                == Some(role)
        });
        if can_merge {
            if let Some(parts) = content.get("parts").and_then(Value::as_array) {
                if let Some(previous_parts) = merged
                    .last_mut()
                    .and_then(|previous| previous.get_mut("parts"))
                    .and_then(Value::as_array_mut)
                {
                    previous_parts.extend(parts.iter().cloned());
                    continue;
                }
            }
        }
        merged.push(content);
    }
    merged
}

/// Translates a Responses request into a `generateContent` request.
pub fn from_responses(body: &[u8], model: &str) -> Option<Bytes> {
    let req: Value = serde_json::from_slice(body).ok()?;
    let req = crate::codex_tools::with_plain_tools(req);
    let src = req.as_object()?;
    let mut out = Map::new();

    let mut system: Vec<Value> = Vec::new();
    if let Some(instructions) = text_of(src.get("instructions")) {
        system.push(json!({ "text": instructions }));
    }
    let mut contents: Vec<Value> = Vec::new();
    // A result names its tool by the id of the call it answers.
    let mut names: HashMap<String, String> = HashMap::new();
    let items: Vec<Value> = match src.get("input") {
        Some(Value::Array(items)) => items.clone(),
        Some(Value::String(text)) => vec![message("user", json!(text))],
        _ => Vec::new(),
    };
    for item in &items {
        match item.get("type").and_then(Value::as_str).unwrap_or_else(|| {
            if item.get("role").is_some() {
                "message"
            } else {
                ""
            }
        }) {
            "message" => {
                let role = item.get("role").and_then(Value::as_str).unwrap_or("user");
                let content = item.get("content").unwrap_or(&Value::Null);
                if matches!(role, "system" | "developer") {
                    system.extend(
                        content_parts("user", content)
                            .iter()
                            .filter_map(|p| p.get("text").cloned())
                            .map(|text| json!({ "text": text })),
                    );
                    continue;
                }
                let mut parts: Vec<Value> = Vec::new();
                for part in content_parts(role, content) {
                    if let Some(url) = part
                        .get("image_url")
                        .and_then(|u| u.as_str())
                        .or_else(|| part.get("url").and_then(Value::as_str))
                    {
                        parts.push(image_gemini_part(url));
                    } else if let Some(text) = part.get("text").and_then(Value::as_str) {
                        parts.push(json!({ "text": text }));
                    }
                }
                if !parts.is_empty() {
                    contents.push(json!({
                        "role": if role == "assistant" { "model" } else { "user" },
                        "parts": parts
                    }));
                }
            }
            "function_call" => {
                let name = s(item.get("name")).unwrap_or("tool").to_string();
                if let Some(call_id) = s(item.get("call_id")) {
                    names.insert(call_id.to_string(), name.clone());
                }
                let args = item
                    .get("arguments")
                    .and_then(Value::as_str)
                    .and_then(|a| serde_json::from_str::<Value>(a).ok())
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                let mut part = json!({ "functionCall": { "name": name, "args": args } });
                signatures::add_to_part(s(item.get("call_id")).unwrap_or(""), &mut part);
                contents.push(json!({ "role": "model", "parts": [part] }));
            }
            "function_call_output" => {
                let call_id = s(item.get("call_id")).unwrap_or("");
                let name = names
                    .get(call_id)
                    .cloned()
                    .unwrap_or_else(|| "tool".to_string());
                contents.push(json!({
                    "role": "user",
                    "parts": [{ "functionResponse": { "name": name, "response": result_response(item.get("output").unwrap_or(&Value::Null)) } }]
                }));
            }
            // Reasoning is OpenAI's own, and opaque here.
            _ => {}
        }
    }
    if contents.is_empty() {
        return None; // Do not substitute a fabricated prompt for unsupported input.
    }
    contents = merge_turns(contents);
    signatures::fill_gaps(model, &mut contents);
    out.insert("contents".to_string(), Value::Array(contents));
    if !system.is_empty() {
        out.insert("systemInstruction".to_string(), json!({ "parts": system }));
    }

    let mut generation = Map::new();
    for (ours, theirs) in [
        ("temperature", "temperature"),
        ("top_p", "topP"),
        ("max_output_tokens", "maxOutputTokens"),
        ("frequency_penalty", "frequencyPenalty"),
        ("presence_penalty", "presencePenalty"),
    ] {
        if let Some(v) = src.get(ours).filter(|v| v.is_number()) {
            generation.insert(theirs.to_string(), v.clone());
        }
    }
    let effort = req
        .pointer("/reasoning/effort")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !effort.is_empty() {
        generation.extend(
            thinking_config(model, effort)
                .as_object()
                .cloned()
                .unwrap_or_default(),
        );
    }
    match req.pointer("/text/format/type").and_then(Value::as_str) {
        Some("json_schema") => {
            if let Some(schema) = req.pointer("/text/format/schema").filter(|s| s.is_object()) {
                generation.insert("responseMimeType".into(), json!("application/json"));
                generation.insert("responseJsonSchema".into(), schema.clone());
            }
        }
        Some("json_object") => {
            generation.insert("responseMimeType".into(), json!("application/json"));
        }
        _ => {}
    }
    if !generation.is_empty() {
        out.insert("generationConfig".to_string(), Value::Object(generation));
    }

    let mut tools: Vec<Value> = Vec::new();
    for tool in arr(src.get("tools")) {
        // Responses writes a tool flat, or under `function`.
        let declaration = match tool.get("name").and_then(Value::as_str) {
            Some(_) => Some(tool.clone()),
            None => tool.get("function").cloned(),
        };
        let Some(declaration) = declaration else {
            continue;
        };
        if let Some(name) = s(declaration.get("name")) {
            tools.push(json!({
                "name": name,
                "description": declaration.get("description").cloned().unwrap_or(json!("")),
                "parametersJsonSchema": parameters(&declaration)
            }));
        }
    }
    if !tools.is_empty() {
        out.insert(
            "tools".to_string(),
            json!([{ "functionDeclarations": tools }]),
        );
        let choice = src.get("tool_choice");
        let mode_name = choice
            .and_then(|value| {
                value
                    .as_str()
                    .or_else(|| value.get("type").and_then(Value::as_str))
            })
            .unwrap_or("");
        let mode = match mode_name {
            "none" => json!({ "mode": "NONE" }),
            "required" => json!({ "mode": "ANY" }),
            "function" => json!({
                "mode": "ANY",
                "allowedFunctionNames": [s(choice.and_then(|value| value.get("name"))).unwrap_or("")]
            }),
            _ => json!({ "mode": "AUTO" }),
        };
        out.insert(
            "toolConfig".to_string(),
            json!({ "functionCallingConfig": mode }),
        );
    }
    serde_json::to_vec(&Value::Object(out))
        .ok()
        .map(Bytes::from)
}

// ---------------------------------------------------------------------------
// Answer: Gemini -> Responses
// ---------------------------------------------------------------------------

/// The candidate an answer holds, when it holds one.
fn candidate(answer: &Value) -> Option<&Value> {
    arr(answer.get("candidates")).first()
}

/// The parts of an answer's content, with the model's reasoning left out.
fn visible_parts(answer: &Value) -> Vec<&Value> {
    candidate(answer)
        .and_then(|c| c.pointer("/content/parts"))
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter(|p| p.get("thought").and_then(Value::as_bool) != Some(true))
                .collect()
        })
        .unwrap_or_default()
}

/// A call part as a Responses `function_call` item. Gemini gives a call an
/// id only sometimes, so one that no other answer uses is made up for the rest.
fn call_item(part: &Value, status: &str) -> (String, Value) {
    let call = part.get("functionCall").cloned().unwrap_or_default();
    let call_id = call
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("call_{}", uid()));
    signatures::keep_from_part(&call_id, part);
    let args = call
        .get("args")
        .filter(|a| a.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));
    let item = json!({
        "type": "function_call",
        "id": format!("fc_{call_id}"),
        "call_id": call_id,
        "name": s(call.get("name")).unwrap_or("tool"),
        "arguments": args.to_string(),
        "status": status
    });
    (call_id, item)
}

/// Usage as Gemini reports it: input, output and cached tokens. The prompt
/// count already includes cache hits, and the total counts the reasoning.
pub(crate) fn usage_of(answer: &Value) -> (u64, u64, u64) {
    let usage = answer.get("usageMetadata");
    let input = num(usage.and_then(|u| u.get("promptTokenCount"))).unwrap_or(0);
    let cached = num(usage.and_then(|u| u.get("cachedContentTokenCount"))).unwrap_or(0);
    let total = num(usage.and_then(|u| u.get("totalTokenCount"))).unwrap_or(0);
    let output = num(usage.and_then(|u| u.get("candidatesTokenCount")))
        .unwrap_or(0)
        .max(total.saturating_sub(input));
    (input, output, cached)
}

/// Whether the answer is whole for a `finishReason`, and if not, why.
fn completeness(reason: Option<&str>, blocked: bool) -> (&'static str, Option<&'static str>) {
    match reason {
        _ if blocked => ("incomplete", Some("content_filter")),
        Some("MAX_TOKENS") => ("incomplete", Some("max_output_tokens")),
        Some("STOP") | Some("FINISH_REASON_UNSPECIFIED") | None => ("completed", None),
        Some(_) => ("incomplete", Some("content_filter")),
    }
}

/// A Responses answer from what a `generateContent` answer said.
fn response_body(
    id: String,
    model: String,
    output: Vec<Value>,
    text: &str,
    answer: Option<&Value>,
    reason: Option<&str>,
) -> Value {
    let blocked = answer.is_some_and(|a| a.pointer("/promptFeedback/blockReason").is_some());
    let (status, why) = completeness(reason, blocked);
    let (input, output_tokens, cached) = answer.map(usage_of).unwrap_or_default();
    let mut resp = json!({
        "id": id,
        "object": "response",
        "created_at": now(),
        "status": status,
        "model": model,
        "output": output,
        "output_text": text,
        "usage": responses_usage(input, output_tokens, cached),
        "error": null
    });
    if let Some(why) = why {
        resp["incomplete_details"] = json!({ "reason": why });
    }
    resp
}

/// Translates a `generateContent` answer into a Responses answer.
pub fn answer_to_responses(answer: &Value, requested_model: &str) -> Value {
    let mut output: Vec<Value> = Vec::new();
    let mut text = String::new();
    for part in visible_parts(answer) {
        if let Some(t) = text_of(part.get("text")) {
            text.push_str(t);
        }
        if part.get("functionCall").is_some() {
            output.push(call_item(part, "completed").1);
        }
    }
    if !text.is_empty() || output.is_empty() {
        output.insert(
            0,
            json!({
                "type": "message",
                "id": format!("msg_{}", uid()),
                "status": "completed",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": text, "annotations": [] }]
            }),
        );
    }
    let reason = candidate(answer).and_then(|c| s(c.get("finishReason")));
    response_body(
        format!("resp_{}", uid()),
        s(answer.get("modelVersion"))
            .unwrap_or(requested_model)
            .to_string(),
        output,
        &text,
        Some(answer),
        reason,
    )
}

/// The message item of a stream, at whichever stage it is.
fn message_item(id: &str, status: &str, text: &str) -> Value {
    let mut item = json!({
        "type": "message",
        "id": id,
        "status": status,
        "role": "assistant",
        "content": []
    });
    if status == "completed" {
        item["content"] = json!([{ "type": "output_text", "text": text, "annotations": [] }]);
    }
    item
}

/// Translates a `generateContent` event stream into a Responses event stream.
/// This is the bridge a Gemini-only provider's answers come back through.
pub struct FromGemini {
    id: String,
    msg_id: String,
    /// The model that answered, as its answers name it.
    pub model: String,
    started: bool,
    finished: bool,
    text: String,
    text_open: bool,
    calls: Vec<Value>,
    /// Input, output and cached tokens, as far as the answers have said.
    pub usage: (u64, u64, u64),
    reason: Option<String>,
    sequence: Cell<u64>,
}

/// Adds one numbered event of a Responses stream.
fn add_event(sequence: &Cell<u64>, out: &mut Vec<u8>, event: &str, data: &Value) {
    out.extend_from_slice(numbered_event(sequence, event, data).as_bytes());
}

impl FromGemini {
    pub fn new(requested_model: &str) -> Self {
        Self {
            id: format!("resp_{}", uid()),
            msg_id: format!("msg_{}", uid()),
            model: requested_model.to_string(),
            started: false,
            finished: false,
            text: String::new(),
            text_open: false,
            calls: Vec::new(),
            usage: (0, 0, 0),
            reason: None,
            sequence: Cell::new(0),
        }
    }

    fn start(&mut self, out: &mut Vec<u8>) {
        if self.started {
            return;
        }
        self.started = true;
        add_event(
            &self.sequence,
            out,
            "response.created",
            &json!({
                "type": "response.created",
                "response": {
                    "id": self.id,
                    "object": "response",
                    "created_at": now(),
                    "status": "in_progress",
                    "model": self.model,
                    "output": []
                }
            }),
        );
    }

    /// Reserve index 0 for text message if/when text arrives; calls occupy 1..
    /// so a functionCall arriving before text never collides with output_index 0.
    fn call_index(&self, position: usize) -> usize {
        position + 1
    }

    pub fn push_line(&mut self, line: &str) -> Vec<u8> {
        if self.finished {
            return Vec::new();
        }
        let Some(data) = data_of(line) else {
            return Vec::new();
        };
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        // An error arrives as a chunk of its own, with the 200 already sent.
        if let Some(error) = v.get("error").filter(|e| !e.is_null()) {
            self.start(&mut out);
            add_event(
                &self.sequence,
                &mut out,
                "error",
                &json!({ "type": "error", "error": error }),
            );
            self.finished = true;
            return out;
        }
        if let Some(model) = s(v.get("modelVersion")) {
            self.model = model.to_string();
        }
        let usage = usage_of(&v);
        self.usage = (
            self.usage.0.max(usage.0),
            self.usage.1.max(usage.1),
            self.usage.2.max(usage.2),
        );
        self.start(&mut out);

        for part in visible_parts(&v) {
            if let Some(text) = text_of(part.get("text")) {
                if !self.text_open {
                    self.text_open = true;
                    add_event(
                        &self.sequence,
                        &mut out,
                        "response.output_item.added",
                        &json!({
                            "type": "response.output_item.added",
                            "output_index": 0,
                            "item": message_item(&self.msg_id, "in_progress", "")
                        }),
                    );
                    add_event(
                        &self.sequence,
                        &mut out,
                        "response.content_part.added",
                        &json!({
                            "type": "response.content_part.added",
                            "item_id": self.msg_id,
                            "output_index": 0,
                            "content_index": 0,
                            "part": { "type": "output_text", "text": "", "annotations": [] }
                        }),
                    );
                }
                self.text.push_str(text);
                add_event(
                    &self.sequence,
                    &mut out,
                    "response.output_text.delta",
                    &json!({
                        "type": "response.output_text.delta",
                        "item_id": self.msg_id,
                        "output_index": 0,
                        "content_index": 0,
                        "delta": text
                    }),
                );
            }
            if part.get("functionCall").is_some() {
                let index = self.call_index(self.calls.len());
                let (call_id, _) = call_item(part, "completed");
                let args = part
                    .pointer("/functionCall/args")
                    .filter(|a| a.is_object())
                    .map(|a| a.to_string())
                    .unwrap_or_else(|| "{}".to_string());
                let name = s(part.pointer("/functionCall/name")).unwrap_or("tool");
                let mut item = json!({
                    "type": "function_call",
                    "id": format!("fc_{call_id}"),
                    "call_id": call_id,
                    "name": name,
                    "arguments": "",
                    "status": "in_progress"
                });
                add_event(
                    &self.sequence,
                    &mut out,
                    "response.output_item.added",
                    &json!({
                        "type": "response.output_item.added",
                        "output_index": index,
                        "item": item
                    }),
                );
                add_event(
                    &self.sequence,
                    &mut out,
                    "response.function_call_arguments.delta",
                    &json!({
                        "type": "response.function_call_arguments.delta",
                        "item_id": format!("fc_{call_id}"),
                        "output_index": index,
                        "delta": args
                    }),
                );
                item["arguments"] = json!(args);
                item["status"] = json!("completed");
                add_event(
                    &self.sequence,
                    &mut out,
                    "response.function_call_arguments.done",
                    &json!({
                        "type": "response.function_call_arguments.done",
                        "item_id": format!("fc_{call_id}"),
                        "output_index": index,
                        "arguments": args
                    }),
                );
                add_event(
                    &self.sequence,
                    &mut out,
                    "response.output_item.done",
                    &json!({
                        "type": "response.output_item.done",
                        "output_index": index,
                        "item": item
                    }),
                );
                self.calls.push(item);
            }
        }
        if let Some(reason) = candidate(&v).and_then(|c| s(c.get("finishReason"))) {
            self.reason = Some(reason.to_string());
        }
        out
    }

    pub fn fail(&mut self, message: &str) -> Vec<u8> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        let mut out = Vec::new();
        let response = json!({
            "id": self.id, "object": "response", "created_at": now(), "model": self.model,
            "status": "failed", "output": [],
            "error": { "code": "upstream_error", "message": message }
        });
        let event = json!({ "type": "response.failed", "response": response });
        add_event(&self.sequence, &mut out, "response.failed", &event);
        out
    }

    pub fn finish(&mut self) -> Vec<u8> {
        if self.finished {
            return Vec::new();
        }
        let mut out = Vec::new();
        self.start(&mut out);
        let mut output: Vec<Value> = Vec::new();
        if self.text_open {
            let done = message_item(&self.msg_id, "completed", &self.text);
            add_event(
                &self.sequence,
                &mut out,
                "response.output_text.done",
                &json!({
                    "type": "response.output_text.done",
                    "item_id": self.msg_id,
                    "output_index": 0,
                    "content_index": 0,
                    "text": self.text
                }),
            );
            add_event(
                &self.sequence,
                &mut out,
                "response.output_item.done",
                &json!({
                    "type": "response.output_item.done",
                    "output_index": 0,
                    "item": done
                }),
            );
            output.push(done);
        }
        output.extend(self.calls.iter().cloned());
        let mut resp = response_body(
            self.id.clone(),
            self.model.clone(),
            output,
            &self.text,
            None,
            self.reason.as_deref(),
        );
        resp["usage"] = responses_usage(self.usage.0, self.usage.1, self.usage.2);
        let status = resp["status"].as_str().unwrap_or("completed").to_string();
        add_event(
            &self.sequence,
            &mut out,
            &format!("response.{status}"),
            &json!({
                "type": format!("response.{status}"),
                "response": resp
            }),
        );
        out.extend_from_slice(b"data: [DONE]\n\n");
        self.finished = true;
        out
    }
}

// ---------------------------------------------------------------------------
// Answer: Responses -> Gemini
// ---------------------------------------------------------------------------

/// Why the model stopped, in Gemini's words.
fn finish_reason(resp: &Value) -> &'static str {
    if resp.get("status").and_then(Value::as_str) == Some("incomplete") {
        return if s(resp.pointer("/incomplete_details/reason")) == Some("max_output_tokens") {
            "MAX_TOKENS"
        } else {
            "SAFETY"
        };
    }
    "STOP"
}

/// Usage in Gemini's shape; the prompt count includes cache hits.
fn usage_metadata(resp: &Value) -> Value {
    let input = num(resp.pointer("/usage/input_tokens")).unwrap_or(0);
    let output = num(resp.pointer("/usage/output_tokens")).unwrap_or(0);
    let cached = num(resp.pointer("/usage/input_tokens_details/cached_tokens")).unwrap_or(0);
    let mut usage = json!({
        "promptTokenCount": input,
        "candidatesTokenCount": output,
        "totalTokenCount": input + output
    });
    if cached > 0 {
        usage["cachedContentTokenCount"] = json!(cached);
    }
    usage
}

/// The calls of an answer, in order, as Gemini `functionCall` parts.
fn call_parts(resp: &Value) -> (Vec<Value>, bool) {
    let mut made_up = 0usize;
    let mut parts = Vec::new();
    let mut tool_use = false;
    for item in arr(resp.get("output")) {
        if item.get("type").and_then(Value::as_str) != Some("function_call") {
            continue;
        }
        tool_use = true;
        made_up += 1;
        let call_id = s(item.get("call_id"))
            .map(str::to_string)
            .unwrap_or_else(|| format!("call_{made_up}"));
        let args = item
            .get("arguments")
            .and_then(Value::as_str)
            .and_then(|a| serde_json::from_str::<Value>(a).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        parts.push(json!({
            "functionCall": {
                "id": call_id,
                "name": s(item.get("name")).unwrap_or("tool"),
                "args": args
            }
        }));
    }
    (parts, tool_use)
}

/// Translates a Responses answer into a `generateContent` answer.
pub fn answer_from_responses(resp: &Value) -> Value {
    let mut text = String::new();
    for item in arr(resp.get("output")) {
        if item.get("type").and_then(Value::as_str) == Some("message") {
            for part in arr(item.get("content")) {
                if let Some(t) = text_of(part.get("text")) {
                    text.push_str(t);
                }
            }
        }
    }
    let (calls, _) = call_parts(resp);
    let mut parts = Vec::new();
    if !text.is_empty() {
        parts.push(json!({ "text": text }));
    }
    parts.extend(calls);
    let mut content = json!({ "role": "model" });
    if !parts.is_empty() {
        content["parts"] = Value::Array(parts);
    }
    json!({
        "candidates": [{ "content": content, "finishReason": finish_reason(resp), "index": 0 }],
        "usageMetadata": usage_metadata(resp),
        "modelVersion": s(resp.get("model")).unwrap_or(""),
        "responseId": s(resp.get("id")).map(|id| id.trim_start_matches("resp_")).unwrap_or("")
    })
}

/// A function call on its way to the client. Gemini sends a call whole, so it
/// is held until the stream has said all of it.
struct Tool {
    call_id: String,
    name: Option<String>,
    args: String,
    done: bool,
}

/// Translates a Responses event stream into a `generateContent` stream.
///
/// Gemini streams either SSE frames or a JSON array of chunks, by whether the
/// client asked for `alt=sse`; a client that did not gets the array.
pub struct ToGemini {
    array: bool,
    model: String,
    started: bool,
    finished: bool,
    tools: BTreeMap<u64, Tool>,
    usage: Value,
    status: Option<(&'static str, Option<&'static str>)>,
}

impl ToGemini {
    pub fn new(sse: bool) -> Self {
        Self {
            array: !sse,
            model: String::new(),
            started: false,
            finished: false,
            tools: BTreeMap::new(),
            usage: json!({ "promptTokenCount": 0, "candidatesTokenCount": 0, "totalTokenCount": 0 }),
            status: None,
        }
    }

    /// One chunk on the wire.
    fn chunk(&mut self, out: &mut Vec<u8>, chunk: &Value) {
        if self.array {
            out.extend_from_slice(if self.started { b",\n" } else { b"[" });
            out.extend_from_slice(chunk.to_string().as_bytes());
        } else {
            out.extend(sse(None, chunk));
        }
        self.started = true;
    }

    fn content(&mut self, out: &mut Vec<u8>, parts: Value) {
        self.chunk(out, &json!({ "candidates": [{ "content": { "role": "model", "parts": parts }, "index": 0 }] }));
    }

    fn tool(&mut self, index: u64, item_id: Option<&str>) -> &mut Tool {
        self.tools.entry(index).or_insert_with(|| Tool {
            call_id: item_id
                .and_then(|id| id.strip_prefix("fc_"))
                .filter(|id| !id.is_empty())
                .unwrap_or("call")
                .to_string(),
            name: None,
            args: String::new(),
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

    fn describe(&mut self, index: u64, item_id: Option<&str>, item: &Value) {
        let tool = self.tool(index, item_id);
        if let Some(call_id) = s(item.get("call_id")) {
            tool.call_id = call_id.to_string();
        }
        if item
            .get("arguments")
            .and_then(Value::as_str)
            .is_some_and(|a| !a.is_empty())
        {
            tool.args = item
                .get("arguments")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
        }
        if let Some(name) = s(item.get("name")) {
            tool.name = Some(name.to_string());
        }
    }

    /// Sends a call once the stream has said all of it.
    fn send_tool(&mut self, index: u64, out: &mut Vec<u8>) {
        let Some(tool) = self.tools.get(&index) else {
            return;
        };
        if tool.done || tool.name.is_none() {
            return;
        }
        let call_id = tool.call_id.clone();
        let name = tool.name.clone().unwrap_or_default();
        let args = if tool.args.trim().is_empty() {
            "{}"
        } else {
            tool.args.as_str()
        };
        let args = serde_json::from_str::<Value>(args).unwrap_or_else(|_| json!({ "input": args }));
        self.content(
            out,
            json!([{ "functionCall": { "id": call_id, "name": name, "args": args } }]),
        );
        self.tools.get_mut(&index).unwrap().done = true;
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
        let item_id = s(v.get("item_id"));
        match v.get("type").and_then(Value::as_str).unwrap_or("") {
            "response.created" | "response.in_progress" => {
                if let Some(resp) = v.get("response") {
                    if let Some(model) = s(resp.get("model")) {
                        self.model = model.to_string();
                    }
                    self.chunk(&mut out, &json!({
                        "candidates": [{ "content": { "role": "model", "parts": [] }, "index": 0 }],
                        "modelVersion": self.model,
                        "responseId": s(resp.get("id")).map(|id| id.trim_start_matches("resp_")).unwrap_or("")
                    }));
                }
            }
            "response.output_item.added" if item_type == "function_call" => {
                self.describe(index, item_id, item.unwrap_or(&Value::Null));
            }
            "response.output_text.delta" => {
                let text = v.get("delta").and_then(Value::as_str).unwrap_or("");
                if !text.is_empty() {
                    self.content(&mut out, json!([{ "text": text }]));
                }
            }
            "response.function_call_arguments.delta" => {
                self.tool(index, item_id)
                    .args
                    .push_str(v.get("delta").and_then(Value::as_str).unwrap_or(""));
            }
            "response.function_call_arguments.done" => {
                self.tool(index, item_id).args = v
                    .get("arguments")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
            }
            "response.output_item.done" if item_type == "function_call" => {
                self.describe(index, item_id, item.unwrap_or(&Value::Null));
                self.send_tool(index, &mut out);
            }
            "response.completed" | "response.incomplete" => {
                if let Some(resp) = v.get("response") {
                    if let Some(model) = s(resp.get("model")) {
                        self.model = model.to_string();
                    }
                    self.usage = usage_metadata(resp);
                    self.status = Some(completeness(
                        if resp.get("status").and_then(Value::as_str) == Some("incomplete") {
                            Some(
                                if s(resp.pointer("/incomplete_details/reason"))
                                    == Some("max_output_tokens")
                                {
                                    "MAX_TOKENS"
                                } else {
                                    "SAFETY"
                                },
                            )
                        } else {
                            None
                        },
                        false,
                    ));
                    // The final output names every call, in `output_index` order.
                    let output = arr(resp.get("output")).to_vec();
                    for (i, item) in output.iter().enumerate() {
                        if item.get("type").and_then(Value::as_str) == Some("function_call") {
                            self.describe(self.place_of(i, item), None, item);
                        }
                    }
                }
                out.extend(self.finish());
            }
            "response.failed" => {
                let message = v
                    .pointer("/response/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("The upstream response failed.");
                let err = json!({ "error": { "code": 502, "message": message, "status": "UNAVAILABLE" } });
                self.chunk(&mut out, &err);
                self.finished = true;
                if self.array {
                    out.push(b']');
                }
            }
            "error" => {
                let error = v.get("error").cloned().unwrap_or_else(
                    || json!({ "message": "Upstream error", "status": "INTERNAL" }),
                );
                self.chunk(&mut out, &json!({ "error": error }));
                self.finished = true;
                if self.array {
                    out.push(b']');
                }
            }
            _ => {}
        }
        out
    }

    /// The last chunk: why the model stopped, and what it used.
    pub fn finish(&mut self) -> Vec<u8> {
        if self.finished {
            return Vec::new();
        }
        let mut out = Vec::new();
        for index in self.tools.keys().copied().collect::<Vec<_>>() {
            self.send_tool(index, &mut out);
        }
        let reason = match self.status {
            Some((_, Some("max_output_tokens"))) => "MAX_TOKENS",
            Some((_, Some(_))) => "SAFETY",
            _ => "STOP",
        };
        self.chunk(&mut out, &json!({
            "candidates": [{ "content": { "role": "model" }, "finishReason": reason, "index": 0 }],
            "usageMetadata": self.usage,
            "modelVersion": self.model
        }));
        if self.array {
            out.push(b']');
        }
        self.finished = true;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::testkit;

    /// What Gemini CLI sends: a system prompt, a turn that calls a tool, and
    /// the tool's result, with the model's reasoning in between.
    fn gemini_request() -> Value {
        serde_json::from_str(include_str!("testdata/gemini_request.json")).unwrap()
    }

    fn bytes(value: &Value) -> Vec<u8> {
        serde_json::to_vec(value).unwrap()
    }

    fn parse(bytes: Bytes) -> Value {
        serde_json::from_slice(&bytes).unwrap()
    }

    #[test]
    fn a_gemini_request_becomes_a_responses_request() {
        let out = parse(to_responses(&bytes(&gemini_request()), "gemini-2.5-pro", true).unwrap());
        assert_eq!(out["model"], "gemini-2.5-pro");
        assert_eq!(out["stream"], true);
        assert_eq!(out["instructions"], "You are terse.");

        let input = out["input"].as_array().unwrap();
        assert_eq!(input.len(), 5, "the reasoning part stays the model's");
        assert_eq!(
            input[0],
            json!({ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "Book a table." }] })
        );
        assert_eq!(
            input[1],
            json!({ "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "Sure." }] })
        );
        assert_eq!(input[2]["type"], "function_call");
        assert_eq!(input[2]["name"], "book_table");
        assert_eq!(input[2]["arguments"], "{\"people\":4}");
        let call_id = input[2]["call_id"].as_str().unwrap().to_string();
        assert_eq!(
            input[3],
            json!({ "type": "function_call_output", "call_id": call_id, "output": "{\"ok\":true}" })
        );
        assert_eq!(
            input[4],
            json!({ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "Thanks!" }] })
        );

        // Google's own search tool has no counterpart and is left out.
        assert_eq!(
            out["tools"],
            json!([{
                "type": "function",
                "name": "book_table",
                "description": "Books a table",
                "parameters": { "type": "object", "properties": { "people": { "type": "number" } } }
            }])
        );
        assert_eq!(out["tool_choice"], "auto");
        assert_eq!(out["temperature"], 0.2);
        assert_eq!(out["top_p"], 0.9);
        assert_eq!(out["max_output_tokens"], 256);
        assert_eq!(out["reasoning"]["effort"], "low");
    }

    #[test]
    fn json_schema_fallback_and_nullable_survive_both_directions() {
        let schema = json!({"type":"OBJECT","properties":{
            "nullable":{"type":"ARRAY","items":{"type":"STRING","nullable":true,"enum":["yes"]}},
            "type":{"type":["NUMBER","NULL"],"nullable":false},
            "other":{"anyOf":[{"type":"BOOLEAN","nullable":true}],"default":{"nullable":true}}
        }});
        let request = json!({
            "contents":[{"role":"user","parts":[{"text":"pick"}]}],
            "tools":[{"functionDeclarations":[
                {"name":"pick", "parameters":null, "parametersJsonSchema":schema},
                {"name":"preferred","parameters":{"type":"OBJECT"},"parametersJsonSchema":schema}
            ]}],
            "generationConfig":{"responseSchema":schema}
        });
        let converted = to_responses(&bytes(&request), "m", false).unwrap();
        let out = parse(converted.clone());
        let params = &out["tools"][0]["parameters"];
        let props = &params["properties"];
        assert_eq!(
            props["nullable"]["items"],
            json!({"anyOf":[{"type":"string","enum":["yes"]},{"type":"null"}]})
        );
        assert_eq!(props["type"], json!({"type":["number","null"]}));
        assert_eq!(props["other"]["default"], json!({"nullable":true}));
        assert_eq!(props["other"]["anyOf"][0]["anyOf"][1]["type"], "null");
        assert_eq!(out["text"]["format"]["schema"], *params);
        assert_eq!(out["tools"][1]["parameters"], json!({"type":"object"}));
        let back = from_responses(&converted, "m").unwrap();
        let again = parse(to_responses(&back, "m", false).unwrap());
        assert_eq!(out["tools"], again["tools"]);
    }

    #[test]
    fn results_find_their_calls_in_order_when_they_carry_no_id() {
        let unnamed = json!({ "contents": [
            { "role": "model", "parts": [
                { "functionCall": { "name": "lookup", "args": { "q": "a" } } },
                { "functionCall": { "name": "lookup", "args": { "q": "b" } } }
            ] },
            { "role": "user", "parts": [
                { "functionResponse": { "name": "lookup", "response": { "result": "A" } } },
                { "functionResponse": { "name": "lookup", "response": { "result": "B" } } }
            ] }
        ] });
        let out = parse(to_responses(&bytes(&unnamed), "m", false).unwrap());
        let ids: Vec<&str> = out["input"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["call_id"].as_str().unwrap())
            .collect();
        // Responses keeps the two calls together, then the two results. Each
        // result still answers the oldest outstanding call of that tool.
        assert_eq!(ids, ["call_1", "call_2", "call_1", "call_2"]);

        // With ids, a result answers the call that has the same one, in any order.
        let named = json!({ "contents": [
            { "role": "model", "parts": [
                { "functionCall": { "id": "c_a", "name": "lookup", "args": {} } },
                { "functionCall": { "id": "c_b", "name": "lookup", "args": {} } }
            ] },
            { "role": "user", "parts": [
                { "functionResponse": { "id": "c_b", "name": "lookup", "response": {} } },
                { "functionResponse": { "id": "c_a", "name": "lookup", "response": {} } }
            ] }
        ] });
        let out = parse(to_responses(&bytes(&named), "m", false).unwrap());
        let ids: Vec<&str> = out["input"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["call_id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["c_a", "c_b", "c_b", "c_a"]);
        // A result whose call never came still gets an id of its own.
        let orphan = json!({ "contents": [{ "role": "user", "parts": [
            { "functionResponse": { "name": "lookup", "response": "plain" } }
        ] }] });
        let out = parse(to_responses(&bytes(&orphan), "m", false).unwrap());
        assert_eq!(out["input"][0]["call_id"], "call_1");
        assert_eq!(out["input"][0]["output"], "{\"result\":\"plain\"}");
    }

    #[test]
    fn a_responses_request_goes_to_gemini_and_comes_back() {
        // Exactly what a Gemini CLI client on a Gemini provider does.
        let original = gemini_request();
        let responses = to_responses(&bytes(&original), "gemini-2.5-pro", true).unwrap();
        let back = parse(from_responses(&responses, "gemini-2.5-pro").unwrap());

        assert_eq!(
            back["systemInstruction"],
            json!({ "parts": [{ "text": "You are terse." }] })
        );
        let contents = back["contents"].as_array().unwrap();
        assert_eq!(contents.len(), 3);
        assert_eq!(
            contents[0],
            json!({ "role": "user", "parts": [{ "text": "Book a table." }] })
        );
        assert_eq!(contents[1]["role"], "model");
        assert_eq!(
            contents[1]["parts"],
            json!([{ "text": "Sure." }, { "functionCall": { "name": "book_table", "args": { "people": 4 } } }])
        );
        assert_eq!(
            contents[2]["parts"],
            json!([
                { "functionResponse": { "name": "book_table", "response": { "ok": true } } },
                { "text": "Thanks!" }
            ])
        );
        assert_eq!(
            back["tools"][0]["functionDeclarations"][0]["name"],
            "book_table"
        );
        assert_eq!(back["toolConfig"]["functionCallingConfig"]["mode"], "AUTO");
        let generation = &back["generationConfig"];
        assert_eq!(generation["temperature"], 0.2);
        assert_eq!(generation["topP"], 0.9);
        assert_eq!(generation["maxOutputTokens"], 256);
        assert_eq!(
            generation["thinkingConfig"],
            json!({ "thinkingBudget": 1024 })
        );
    }

    #[test]
    fn gemini_3_takes_a_thinking_level_and_tools_can_be_forced() {
        let mut request = gemini_request();
        request["generationConfig"]["thinkingConfig"] = json!({ "thinkingLevel": "high" });
        request["toolConfig"]["functionCallingConfig"] =
            json!({ "mode": "ANY", "allowedFunctionNames": ["book_table"] });
        let responses = to_responses(&bytes(&request), "gemini-3-pro", false).unwrap();
        let out = parse(Bytes::clone(&responses));
        assert_eq!(out["reasoning"]["effort"], "high");
        assert_eq!(
            out["tool_choice"],
            json!({ "type": "function", "name": "book_table" })
        );

        let back = parse(from_responses(&responses, "gemini-3-pro").unwrap());
        assert_eq!(
            back["generationConfig"]["thinkingConfig"],
            json!({ "thinkingLevel": "high" })
        );
        assert_eq!(
            back["toolConfig"]["functionCallingConfig"],
            json!({ "mode": "ANY", "allowedFunctionNames": ["book_table"] })
        );

        // Off is a zero budget on 2.5, and no tools at all means none may be called.
        let mut off =
            parse(to_responses(&bytes(&gemini_request()), "gemini-2.5-flash", false).unwrap());
        off["reasoning"]["effort"] = json!("none");
        let back = parse(from_responses(&bytes(&off), "gemini-2.5-flash").unwrap());
        assert_eq!(
            back["generationConfig"]["thinkingConfig"],
            json!({ "thinkingBudget": 0 })
        );
        off["tool_choice"] = json!("none");
        let back = parse(from_responses(&bytes(&off), "gemini-2.5-flash").unwrap());
        assert_eq!(back["toolConfig"]["functionCallingConfig"]["mode"], "NONE");
    }

    #[test]
    fn images_cross_as_data_urls() {
        let request = json!({ "contents": [{ "role": "user", "parts": [
            { "text": "What is this?" },
            { "inlineData": { "mimeType": "image/png", "data": "AAAA" } },
            { "fileData": { "mimeType": "image/jpeg", "fileUri": "https://img.example.com/a.jpg" } },
            { "fileData": { "mimeType": "application/pdf", "fileUri": "https://img.example.com/a.pdf" } }
        ] }] });
        let out = parse(to_responses(&bytes(&request), "m", false).unwrap());
        let content = &out["input"][0]["content"];
        assert_eq!(content[0]["type"], "input_text");
        assert_eq!(
            content[1],
            json!({ "type": "input_image", "image_url": "data:image/png;base64,AAAA" })
        );
        assert_eq!(
            content[2],
            json!({ "type": "input_image", "image_url": "https://img.example.com/a.jpg" })
        );
        assert_eq!(
            content.as_array().unwrap().len(),
            3,
            "a file is not an image"
        );

        let back = parse(from_responses(&bytes(&out), "m").unwrap());
        assert_eq!(
            back["contents"][0]["parts"],
            json!([
                { "text": "What is this?" },
                { "inlineData": { "mimeType": "image/png", "data": "AAAA" } },
                { "fileData": { "fileUri": "https://img.example.com/a.jpg" } }
            ])
        );
    }

    #[test]
    fn calls_are_read_off_paths_and_written_back_into_them() {
        assert_eq!(
            parse_call("v1beta/models/gemini-2.5-pro:streamGenerateContent"),
            Some(GeminiCall {
                model: "gemini-2.5-pro".into(),
                stream: true
            })
        );
        assert_eq!(
            parse_call("/models/gemini-2.5-pro:generateContent"),
            Some(GeminiCall {
                model: "gemini-2.5-pro".into(),
                stream: false
            })
        );
        // A resource name must not end up in a URL twice.
        assert_eq!(
            parse_call("models/models/gemini-2.5-pro:generateContent")
                .unwrap()
                .model,
            "gemini-2.5-pro"
        );
        assert_eq!(parse_call("models/gemini-2.5-pro:countTokens"), None);
        let alias = "v1beta/models/exo/relay/org/name:free:streamGenerateContent";
        assert_eq!(
            parse_call(alias),
            Some(GeminiCall {
                model: "exo/relay/org/name:free".into(),
                stream: true,
            })
        );
        assert_eq!(model_action("models/:generateContent"), None);
        assert_eq!(model_action("models/m:unknown"), None);
        let project = "projects/p/locations/us/publishers/google/models/m:generateContent";
        assert_eq!(model_action(project), Some(("m", "generateContent")));
        assert_eq!(
            parse_call(project),
            Some(GeminiCall {
                model: "m".into(),
                stream: false,
            })
        );
        assert_eq!(
            model_action("models/org/model:free:countTokens"),
            Some(("org/model:free", "countTokens"))
        );
        assert!(!is_project_resource_path("models/m:generateContent"));
        assert!(is_project_resource_path(project));
        assert_eq!(parse_call("v1beta/models"), None);
        assert_eq!(parse_call("v1/responses"), None);

        assert!(is_model_list("v1beta/models") && is_model_list("/v1/models/"));
        assert!(
            !is_model_list("v1beta/models/m:generateContent") && !is_model_list("models/other")
        );
        assert!(is_count_tokens("v1beta/models/gemini-2.5-pro:countTokens"));
        assert!(!is_count_tokens("v1beta/models") && !is_count_tokens("v1/messages/count_tokens"));

        assert_eq!(
            generate_url("https://generativelanguage.googleapis.com/v1beta/", "models/gemini-2.5-pro", false),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-pro:generateContent"
        );
        assert_eq!(
            generate_url("https://relay.example.com/v1beta", "gemini-2.5-pro", true),
            "https://relay.example.com/v1beta/models/gemini-2.5-pro:streamGenerateContent?alt=sse"
        );
        assert_eq!(
            generate_url("https://relay.example.com/v1beta", "openai/gpt x", false),
            "https://relay.example.com/v1beta/models/openai%2Fgpt%20x:generateContent"
        );

        assert!(is_gemini_endpoint(
            "https://generativelanguage.googleapis.com/v1beta"
        ));
        assert!(is_gemini_endpoint(
            "https://generativelanguage.googleapis.com"
        ));
        assert!(is_gemini_endpoint("https://relay.example.com/V1BETA"));
        assert!(!is_gemini_endpoint(
            "https://generativelanguage.googleapis.com/v1beta/openai/"
        ));
        assert!(!is_gemini_endpoint("https://relay.example.com/v1beta-test"));
        assert!(!is_gemini_endpoint("https://relay.example.com/v1"));
        assert!(!is_gemini_endpoint(
            "https://us-central1-aiplatform.googleapis.com/v1/projects/p"
        ));
    }

    fn gemini_answer() -> Value {
        json!({
            "candidates": [{
                "content": { "role": "model", "parts": [
                    { "text": "Hello ", "thoughtSignature": "sig" },
                    { "thought": true, "text": "private" },
                    { "text": "there" },
                    { "functionCall": { "id": "call_9", "name": "lookup", "args": { "q": "x" } } }
                ] },
                "finishReason": "STOP",
                "index": 0
            }],
            "usageMetadata": {
                "promptTokenCount": 11,
                "candidatesTokenCount": 5,
                "totalTokenCount": 16,
                "cachedContentTokenCount": 3
            },
            "modelVersion": "gemini-2.5-flash"
        })
    }

    #[test]
    fn a_gemini_answer_becomes_a_responses_answer() {
        let out = answer_to_responses(&gemini_answer(), "requested");
        assert_eq!(out["status"], "completed");
        assert_eq!(out["model"], "gemini-2.5-flash");
        assert_eq!(out["output_text"], "Hello there");
        assert_eq!(
            out["output"][0]["content"],
            json!([{ "type": "output_text", "text": "Hello there", "annotations": [] }])
        );
        assert_eq!(out["output"][1]["type"], "function_call");
        assert_eq!(out["output"][1]["call_id"], "call_9");
        assert_eq!(out["output"][1]["name"], "lookup");
        assert_eq!(out["output"][1]["arguments"], "{\"q\":\"x\"}");
        assert_eq!(out["usage"]["input_tokens"], 11);
        assert_eq!(out["usage"]["output_tokens"], 5);
        assert_eq!(out["usage"]["input_tokens_details"]["cached_tokens"], 3);

        // Cut short, or stopped for safety.
        let mut cut = gemini_answer();
        cut["candidates"][0]["finishReason"] = json!("MAX_TOKENS");
        let out = answer_to_responses(&cut, "requested");
        assert_eq!(out["status"], "incomplete");
        assert_eq!(out["incomplete_details"]["reason"], "max_output_tokens");
        cut["candidates"][0]["finishReason"] = json!("SAFETY");
        let out = answer_to_responses(&cut, "requested");
        assert_eq!(out["incomplete_details"]["reason"], "content_filter");

        // Blocked before the model said anything.
        let blocked = json!({ "promptFeedback": { "blockReason": "SAFETY" } });
        let out = answer_to_responses(&blocked, "requested");
        assert_eq!(out["status"], "incomplete");
        assert_eq!(out["incomplete_details"]["reason"], "content_filter");
        assert_eq!(out["output"].as_array().unwrap().len(), 1);
    }

    /// The Responses answer the same call adds up to, as the bridges write it.
    fn responses_answer() -> Value {
        json!({
            "id": "resp_1",
            "object": "response",
            "status": "completed",
            "model": "gpt-x",
            "output": [
                { "type": "message", "id": "msg_1", "role": "assistant",
                  "content": [{ "type": "output_text", "text": "Hello there", "annotations": [] }] },
                { "type": "function_call", "id": "fc_call_9", "call_id": "call_9",
                  "name": "lookup", "arguments": "{\"q\":\"x\"}", "status": "completed" }
            ],
            "usage": { "input_tokens": 11, "output_tokens": 5, "input_tokens_details": { "cached_tokens": 3 } }
        })
    }

    #[test]
    fn a_responses_answer_becomes_a_gemini_answer() {
        let out = answer_from_responses(&responses_answer());
        assert_eq!(out["candidates"][0]["content"]["role"], "model");
        assert_eq!(
            out["candidates"][0]["content"]["parts"],
            json!([
                { "text": "Hello there" },
                { "functionCall": { "id": "call_9", "name": "lookup", "args": { "q": "x" } } }
            ])
        );
        assert_eq!(out["candidates"][0]["finishReason"], "STOP");
        assert_eq!(out["candidates"][0]["index"], 0);
        assert_eq!(
            out["usageMetadata"],
            json!({ "promptTokenCount": 11, "candidatesTokenCount": 5, "totalTokenCount": 16, "cachedContentTokenCount": 3 })
        );
        assert_eq!(out["modelVersion"], "gpt-x");
        assert_eq!(out["responseId"], "1");

        let mut cut = responses_answer();
        cut["status"] = json!("incomplete");
        cut["incomplete_details"] = json!({ "reason": "max_output_tokens" });
        assert_eq!(
            answer_from_responses(&cut)["candidates"][0]["finishReason"],
            "MAX_TOKENS"
        );
        cut["incomplete_details"] = json!({ "reason": "content_filter" });
        assert_eq!(
            answer_from_responses(&cut)["candidates"][0]["finishReason"],
            "SAFETY"
        );

        // An answer with nothing to say is still an answer.
        let empty = json!({ "id": "resp_2", "model": "m", "status": "completed", "output": [], "usage": {} });
        assert_eq!(
            answer_from_responses(&empty)["candidates"][0]["content"],
            json!({ "role": "model" })
        );
    }

    #[test]
    fn a_gemini_stream_becomes_a_responses_stream() {
        let chunks = [
            json!({ "candidates": [{ "content": { "role": "model", "parts": [{ "text": "Hel" }] }, "index": 0 }], "modelVersion": "gemini-2.5-flash" }),
            json!({ "candidates": [{ "content": { "role": "model", "parts": [
                { "thought": true, "text": "private" },
                { "text": "lo" },
                { "functionCall": { "name": "lookup", "args": { "q": "x" } } }
            ] }, "index": 0 }] }),
            json!({ "candidates": [{ "content": { "role": "model" }, "finishReason": "STOP", "index": 0 }],
                    "usageMetadata": { "promptTokenCount": 11, "candidatesTokenCount": 5, "totalTokenCount": 16, "cachedContentTokenCount": 3 } }),
        ];
        let lines: Vec<String> = chunks
            .iter()
            .map(|chunk| format!("data: {chunk}"))
            .collect();
        let mut conv = FromGemini::new("requested");
        let events = testkit::events(&testkit::run(&mut conv, &lines));
        let kinds: Vec<&str> = events.iter().map(|(event, _)| event.as_str()).collect();
        assert_eq!(
            kinds,
            [
                "response.created",
                "response.output_item.added",
                "response.content_part.added",
                "response.output_text.delta",
                "response.output_text.delta",
                "response.output_item.added",
                "response.function_call_arguments.delta",
                "response.function_call_arguments.done",
                "response.output_item.done",
                "response.output_text.done",
                "response.output_item.done",
                "response.completed",
            ]
        );
        assert_eq!(events[3].1["delta"], "Hel");
        assert_eq!(events[4].1["delta"], "lo");
        assert_eq!(events[6].1["delta"], "{\"q\":\"x\"}");
        assert_eq!(
            events[6].1["output_index"], 1,
            "the call sits after the text"
        );

        let done = events.last().unwrap();
        let response = &done.1["response"];
        assert_eq!(response["model"], "gemini-2.5-flash");
        assert_eq!(response["status"], "completed");
        assert_eq!(
            response["output"][0]["content"][0]["text"], "Hello",
            "never the reasoning"
        );
        assert_eq!(response["output"][1]["type"], "function_call");
        assert_eq!(response["output"][1]["name"], "lookup");
        assert_eq!(response["usage"]["input_tokens"], 11);
        assert_eq!(response["usage"]["output_tokens"], 5);
        assert_eq!(
            response["usage"]["input_tokens_details"]["cached_tokens"],
            3
        );
    }

    #[test]
    fn a_gemini_error_chunk_ends_the_responses_stream() {
        let lines = ["data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"Hi\"}]},\"index\":0}]}"]
            .iter()
            .map(|l| l.to_string())
            .chain([
                "data: {\"error\":{\"code\":429,\"message\":\"Quota exceeded.\",\"status\":\"RESOURCE_EXHAUSTED\"}}".to_string(),
                "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"late\"}]},\"index\":0}]}".to_string(),
            ])
            .collect::<Vec<_>>();
        let mut conv = FromGemini::new("m");
        let events = testkit::events(&testkit::run(&mut conv, &lines));
        let error = events
            .iter()
            .find(|(event, _)| event == "error")
            .expect("an error event");
        assert_eq!(error.1["error"]["status"], "RESOURCE_EXHAUSTED");
        assert!(
            !events
                .iter()
                .any(|(_, data)| data.to_string().contains("late")),
            "nothing follows an error"
        );
    }

    #[test]
    fn a_responses_stream_becomes_gemini_frames() {
        // A stream the proxy synthesized, which never announces its call.
        let mut sse = ToGemini::new(true);
        let frames = testkit::gemini_frames(&testkit::run(
            &mut sse,
            &testkit::responses_lines_from_chat(),
        ));
        assert_eq!(
            frames.len(),
            5,
            "an opening chunk, two texts, the call, the end"
        );
        assert_eq!(frames[0]["candidates"][0]["content"]["role"], "model");
        assert_eq!(frames[0]["modelVersion"], "relay-model");
        assert_eq!(
            frames[1]["candidates"][0]["content"]["parts"],
            json!([{ "text": "Hel" }])
        );
        assert_eq!(
            frames[2]["candidates"][0]["content"]["parts"],
            json!([{ "text": "lo" }])
        );
        assert_eq!(
            frames[3]["candidates"][0]["content"]["parts"],
            json!([{ "functionCall": { "id": "call_a", "name": "lookup", "args": { "q": "x" } } }])
        );
        assert_eq!(frames[4]["candidates"][0]["finishReason"], "STOP");
        assert_eq!(frames[4]["usageMetadata"]["promptTokenCount"], 11);
        assert_eq!(frames[4]["usageMetadata"]["candidatesTokenCount"], 5);
        assert!(frames
            .iter()
            .all(|frame| frame["candidates"][0]["index"] == 0));

        // And one OpenAI sent itself, which announces it. The client sees the same.
        let mut sse = ToGemini::new(true);
        let own = testkit::gemini_frames(&testkit::run(
            &mut sse,
            &testkit::responses_lines_from_openai(),
        ));
        assert_eq!(
            own[3]["candidates"][0]["content"]["parts"],
            frames[3]["candidates"][0]["content"]["parts"]
        );
        assert_eq!(own[4]["candidates"][0]["finishReason"], "STOP");
        assert_eq!(own[4]["usageMetadata"]["cachedContentTokenCount"], 3);
    }

    #[test]
    fn a_client_that_did_not_ask_for_sse_gets_a_json_array() {
        let mut array = ToGemini::new(false);
        let wire = testkit::run(&mut array, &testkit::responses_lines_from_chat());
        assert!(wire.starts_with('[') && wire.ends_with(']'), "{wire}");
        let chunks: Vec<Value> = serde_json::from_str(&wire).expect("a JSON array of chunks");
        assert_eq!(chunks.len(), 5);
        assert_eq!(
            chunks[1]["candidates"][0]["content"]["parts"][0]["text"],
            "Hel"
        );

        // Whatever happens to the stream, the array is closed.
        let mut cut = ToGemini::new(false);
        let lines = [
            "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\",\"model\":\"m\"}}".to_string(),
            "event: error\ndata: {\"type\":\"error\",\"error\":{\"message\":\"Upstream unavailable\",\"type\":\"proxy_error\"}}".to_string(),
        ];
        let wire = testkit::run(&mut cut, &lines);
        let chunks: Vec<Value> = serde_json::from_str(&wire).expect("a JSON array of chunks");
        assert_eq!(chunks[1]["error"]["message"], "Upstream unavailable");
    }

    #[test]
    fn a_stream_cut_short_ends_with_max_tokens() {
        let mut lines = testkit::responses_lines_from_openai();
        let last = lines.len() - 2;
        lines[last] = "event: response.incomplete\ndata: {\"type\":\"response.incomplete\",\"response\":{\"id\":\"resp_1\",\"model\":\"m\",\"status\":\"incomplete\",\"incomplete_details\":{\"reason\":\"max_output_tokens\"},\"output\":[],\"usage\":{\"input_tokens\":4,\"output_tokens\":9}}}".to_string();
        let mut sse = ToGemini::new(true);
        let frames = testkit::gemini_frames(&testkit::run(&mut sse, &lines));
        assert_eq!(
            frames.last().unwrap()["candidates"][0]["finishReason"],
            "MAX_TOKENS"
        );
        assert_eq!(
            frames.last().unwrap()["usageMetadata"]["candidatesTokenCount"],
            9
        );
    }
}
