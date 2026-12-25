//! Preserve native Chat Completions as-is. This adapter is for Chat clients
//! pointed at a configured Responses, Gemini or Anthropic provider.
use super::{arr, data_of, s, sse, uid, LineTranslator};
use bytes::Bytes;
use serde_json::{json, Value};
use std::collections::HashSet;

pub fn to_responses(body: &[u8]) -> Option<Bytes> {
    let v: Value = serde_json::from_slice(body).ok()?;
    // These would change observable semantics if silently ignored.
    if v["n"].as_u64().unwrap_or(1) != 1
        || [
            "audio",
            "prediction",
            "stop",
            "logprobs",
            "top_logprobs",
            "logit_bias",
            "functions",
            "function_call",
        ]
        .iter()
        .any(|k| !v[k].is_null())
    {
        return None;
    }
    let mut input = Vec::new();
    for msg in v["messages"].as_array()? {
        let role = msg["role"].as_str()?;
        if role == "tool" {
            let output = match &msg["content"] {
                Value::String(s) => s.clone(),
                Value::Array(parts) => parts
                    .iter()
                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n"),
                Value::Null => String::new(),
                _ => return None,
            };
            input.push(json!({"type":"function_call_output","call_id":msg["tool_call_id"].as_str()?,"output":output}));
            continue;
        }
        if !matches!(role, "user" | "system" | "developer" | "assistant") {
            return None;
        }
        let content = match &msg["content"] {
            Value::Null => None,
            Value::String(_) => Some(msg["content"].clone()),
            Value::Array(parts) => {
                let mut out = Vec::new();
                for p in parts {
                    out.push(match p["type"].as_str()? {
                        "text" => json!({"type":if role == "assistant" {"output_text"} else {"input_text"},"text":p["text"].as_str()?}),
                        "image_url" => {
                            let mut image = json!({"type":"input_image","image_url":p["image_url"]["url"].as_str()?});
                            if let Some(detail) = p["image_url"].get("detail") { image["detail"] = detail.clone(); }
                            image
                        }
                        _ => return None,
                    });
                }
                Some(json!(out))
            }
            _ => return None,
        };
        if let Some(content) = content {
            input.push(json!({"type":"message","role":role,"content":content}));
        }
        for call in arr(msg.get("tool_calls")) {
            input.push(json!({"type":"function_call","call_id":call["id"].as_str()?,
                "name":call["function"]["name"].as_str()?,"arguments":call["function"]["arguments"].as_str()?}));
        }
    }
    let mut out = json!({"model":v["model"].as_str()?,"input":input});
    for name in [
        "stream",
        "temperature",
        "top_p",
        "parallel_tool_calls",
        "store",
        "metadata",
        "user",
    ] {
        if let Some(value) = v.get(name) {
            out[name] = value.clone();
        }
    }
    if let Some(n) = v
        .get("max_completion_tokens")
        .filter(|val| !val.is_null())
        .or_else(|| v.get("max_tokens").filter(|val| !val.is_null()))
    {
        out["max_output_tokens"] = n.clone();
    }
    if let Some(effort) = v.get("reasoning_effort").filter(|val| !val.is_null()) {
        out["reasoning"] = json!({"effort":effort});
    }
    if let Some(format) = v.get("response_format").filter(|val| !val.is_null()) {
        let mut format = format.clone();
        if format["type"] == "json_schema" {
            format = format.get("json_schema")?.clone();
            format["type"] = json!("json_schema");
        }
        out["text"] = json!({"format":format});
    }
    if let Some(tools) = v.get("tools").filter(|val| !val.is_null()) {
        let mut list = Vec::new();
        for tool in tools.as_array()? {
            if tool["type"] != "function" {
                return None;
            }
            let mut function = tool.get("function")?.as_object()?.clone();
            function.insert("type".into(), json!("function"));
            list.push(function);
        }
        out["tools"] = json!(list);
    }
    if let Some(choice) = v.get("tool_choice").filter(|val| !val.is_null()) {
        out["tool_choice"] = if choice.is_string() {
            choice.clone()
        } else {
            json!({"type":"function","name":choice["function"]["name"].as_str()?})
        };
    }
    Some(Bytes::from(out.to_string()))
}

fn tool(item: &Value) -> Value {
    json!({"type":"function","id":item["call_id"],"function":{"name":item["name"],"arguments":item["arguments"]}})
}
fn reason(r: &Value, calls: bool) -> &'static str {
    if r["status"] == "incomplete" {
        if r["incomplete_details"]["reason"] == "max_output_tokens" {
            "length"
        } else {
            "content_filter"
        }
    } else if calls {
        "tool_calls"
    } else {
        "stop"
    }
}
fn usage(r: &Value) -> Value {
    let u = &r["usage"];
    let input = u["input_tokens"].as_u64().unwrap_or(0);
    let output = u["output_tokens"].as_u64().unwrap_or(0);
    let total = u["total_tokens"].as_u64().unwrap_or(input + output);
    json!({"prompt_tokens":input,"completion_tokens":output,"total_tokens":total})
}

pub fn from_response(r: &Value) -> Value {
    let mut msg = json!({"role":"assistant","content":null});
    let mut text = String::new();
    let mut summary = String::new();
    let mut calls = Vec::new();
    for item in arr(r.get("output")) {
        match item["type"].as_str() {
            Some("message") => {
                for p in arr(item.get("content")) {
                    if let Some(t) = p["text"].as_str() {
                        text.push_str(t);
                    }
                    if let Some(t) = p["refusal"].as_str() {
                        msg["refusal"] = json!(t);
                    }
                }
            }
            Some("reasoning") => {
                for p in arr(item.get("summary")) {
                    if let Some(t) = p["text"].as_str() {
                        summary.push_str(t);
                    }
                }
            }
            Some("function_call") => calls.push(tool(item)),
            _ => (),
        }
    }
    if !text.is_empty() {
        msg["content"] = json!(text);
    }
    if !summary.is_empty() {
        msg["reasoning_content"] = json!(summary);
    }
    if !calls.is_empty() {
        msg["tool_calls"] = json!(calls);
    }
    json!({"object":"chat.completion","id":r["id"],"created":r["created_at"],"model":r["model"],"usage":usage(r),
        "choices":[{"index":0,"message":msg,"finish_reason":reason(r,!calls.is_empty())}]})
}

#[derive(Default)]
pub struct Stream {
    id: String,
    model: String,
    done: bool,
    calls: HashSet<String>,
}
impl Stream {
    fn chunk(&self, delta: Value, finish: Value) -> Value {
        json!({"object":"chat.completion.chunk","id":self.id,"created":super::now(),"model":self.model,
            "choices":[{"index":0,"delta":delta,"finish_reason":finish}]})
    }
    fn call(&mut self, item: &Value, out: &mut Vec<u8>) {
        let Some(id) = s(item.get("call_id")) else {
            return;
        };
        let n = self.calls.len();
        if self.calls.insert(id.to_string()) {
            let mut call = tool(item);
            call["index"] = json!(n);
            out.extend(sse(
                None,
                &self.chunk(json!({"tool_calls":[call]}), Value::Null),
            ));
        }
    }
}
impl LineTranslator for Stream {
    fn push_line(&mut self, line: &str) -> Vec<u8> {
        if self.done {
            return Vec::new();
        }
        let Some(v) = data_of(line).and_then(|s| serde_json::from_str::<Value>(s).ok()) else {
            return Vec::new();
        };
        let r = &v["response"];
        let mut out = Vec::new();
        match v["type"].as_str() {
            Some("response.created") => {
                self.id = s(r.get("id")).map(str::to_string).unwrap_or_else(uid);
                self.model = s(r.get("model")).unwrap_or("").to_owned();
                out.extend(sse(
                    None,
                    &self.chunk(json!({"role":"assistant","content":""}), Value::Null),
                ));
            }
            Some(
                kind @ ("response.output_text.delta"
                | "response.refusal.delta"
                | "response.reasoning_summary_text.delta"),
            ) => {
                let k = if kind == "response.output_text.delta" {
                    "content"
                } else if kind == "response.refusal.delta" {
                    "refusal"
                } else {
                    "reasoning_content"
                };
                out.extend(sse(None, &self.chunk(json!({k:v["delta"]}), Value::Null)));
            }
            Some("response.output_item.done") if v["item"]["type"] == "function_call" => {
                self.call(&v["item"], &mut out)
            }
            Some("response.completed" | "response.incomplete") => {
                for item in arr(r.get("output")) {
                    if item["type"] == "function_call" {
                        self.call(item, &mut out);
                    }
                }
                let mut end = self.chunk(json!({}), json!(reason(r, !self.calls.is_empty())));
                end["usage"] = usage(r);
                out.extend(sse(None, &end));
                out.extend(b"data: [DONE]\n\n");
                self.done = true;
            }
            Some("error" | "response.failed") => {
                out.extend(sse(
                    None,
                    &json!({"error":v.get("error").unwrap_or(&r["error"])}),
                ));
                out.extend(b"data: [DONE]\n\n");
                self.done = true;
            }
            _ => (),
        }
        out
    }
    fn finish(&mut self) -> Vec<u8> {
        if self.done {
            return Vec::new();
        }
        self.done = true;
        let mut out = sse(
            None,
            &json!({"error":{"message":"Upstream ended without a terminal Responses event."}}),
        );
        out.extend(b"data: [DONE]\n\n");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chat_tool_turn_survives_conversion() {
        let v = json!({"model":"m","reasoning_effort":"low","messages":[{"role":"assistant","tool_calls":[
            {"id":"one","function":{"name":"lookup","arguments":"{}"}}]},{"role":"tool","tool_call_id":"one","content":"OK"}]});
        let input: Value =
            serde_json::from_slice(&to_responses(v.to_string().as_bytes()).unwrap()).unwrap();
        assert_eq!(input["input"][1]["call_id"], "one");
        assert_eq!(input["reasoning"]["effort"], "low");
        assert!(to_responses(br#"{"model":"m","messages":[],"n":3}"#).is_none());
    }
    #[test]
    fn streamed_tool_is_published_once_and_usage_is_kept() {
        let wire = super::super::testkit::run(
            &mut Stream::default(),
            &super::super::testkit::responses_lines_from_openai(),
        );
        let chunks = super::super::testkit::gemini_frames(&wire);
        assert_eq!(
            chunks
                .iter()
                .filter(|v| v["choices"][0]["delta"]["tool_calls"].is_array())
                .count(),
            1
        );
        assert_eq!(chunks.last().unwrap()["usage"]["prompt_tokens"], 11);
        assert!(wire.ends_with("data: [DONE]\n\n"));
    }
}
