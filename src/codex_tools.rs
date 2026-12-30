//! Codex describes some tools in ways only OpenAI's own service understands:
//! listed inside the conversation, grouped in namespaces, or taking raw text.
//! For other providers they become ordinary functions, and the calls that come
//! back get the shape Codex gave the tool.

use bytes::Bytes;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

/// Tools in this namespace go by their plain name.
const MAIN_NAMESPACE: &str = "functions";

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

/// One name for a tool and the namespace it is in.
fn flat_name(namespace: &str, name: &str) -> String {
    match namespace {
        "" | MAIN_NAMESPACE => name.to_string(),
        ns if ns.ends_with("__") => format!("{ns}{name}"),
        ns => format!("{ns}__{name}"),
    }
}

/// Every tool of a request with its namespace, wherever the request lists it.
fn all_tools(request: &Value) -> Vec<(String, Value)> {
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let in_input = list(&request["input"])
        .into_iter()
        .filter(|item| text(item, "type") == "additional_tools")
        .flat_map(|item| list(&item["tools"]));
    list(&request["tools"])
        .into_iter()
        .chain(in_input)
        .flat_map(|tool| {
            if text(&tool, "type") != "namespace" {
                return vec![(String::new(), tool)];
            }
            let namespace = text(&tool, "name").to_string();
            list(&tool["tools"])
                .into_iter()
                .map(|t| (namespace.clone(), t))
                .collect()
        })
        .collect()
}

/// A tool that takes raw text, as a function with one text argument.
fn text_tool_as_function(tool: &Value) -> Value {
    let mut about = text(tool, "description").to_string();
    if let Some(grammar) = tool["format"]["definition"].as_str() {
        about = format!("{about}\n\nThe text in `input` must follow this grammar:\n{grammar}");
    }
    json!({
        "type": "function",
        "name": tool["name"],
        "description": about.trim(),
        "parameters": {
            "type": "object",
            "properties": { "input": { "type": "string", "description": "The tool's raw text input" } },
            "required": ["input"]
        }
    })
}

/// The request with every tool and tool call as an ordinary function.
pub fn with_plain_tools(mut request: Value) -> Value {
    let mut seen = HashSet::new();
    let tools: Vec<Value> = all_tools(&request)
        .into_iter()
        .filter_map(|(namespace, mut tool)| {
            if text(&tool, "type") == "custom" {
                tool = text_tool_as_function(&tool);
            }
            let Some(name) = tool["name"]
                .as_str()
                .map(|name| flat_name(&namespace, name))
            else {
                return Some(tool);
            };
            tool["name"] = json!(name);
            seen.insert(name).then_some(tool)
        })
        .collect();
    let choice = &request["tool_choice"];
    if let (Some(name), "function" | "custom") = (choice["name"].as_str(), text(choice, "type")) {
        let name = flat_name(text(choice, "namespace"), name);
        request["tool_choice"] = json!({ "type": "function", "name": name });
    }
    let Some(body) = request.as_object_mut() else {
        return request;
    };
    if !tools.is_empty() {
        body.insert("tools".into(), Value::Array(tools));
    }
    if let Some(items) = body.get_mut("input").and_then(Value::as_array_mut) {
        items.retain(|item| text(item, "type") != "additional_tools");
        for item in items {
            plain_item(item);
        }
    }
    request
}

fn plain_item(item: &mut Value) {
    let kind = text(item, "type").to_string();
    let Some(fields) = item.as_object_mut() else {
        return;
    };
    match kind.as_str() {
        "custom_tool_call" => {
            let input = fields.remove("input").unwrap_or_default();
            fields.insert("type".into(), json!("function_call"));
            fields.insert(
                "arguments".into(),
                json!(json!({ "input": input }).to_string()),
            );
        }
        "custom_tool_call_output" => {
            fields.insert("type".into(), json!("function_call_output"));
        }
        "function_call" => {}
        _ => return,
    }
    if let Some(namespace) = fields.remove("namespace") {
        let name = fields
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let name = flat_name(namespace.as_str().unwrap_or_default(), name);
        fields.insert("name".into(), json!(name));
    }
}

struct Shape {
    namespace: String,
    name: String,
    takes_text: bool,
}

/// How Codex described the tools whose calls need another shape than a function's.
#[derive(Default)]
pub struct CallShapes {
    by_name: HashMap<String, Shape>,
    text_calls: HashSet<String>,
}

impl CallShapes {
    pub fn of(request: &[u8]) -> Self {
        let request: Value = serde_json::from_slice(request).unwrap_or_default();
        let mut seen = HashSet::new();
        let by_name = all_tools(&request)
            .into_iter()
            .filter_map(|(namespace, tool)| {
                let takes_text = text(&tool, "type") == "custom";
                let name = tool["name"].as_str()?.to_string();
                let flat = flat_name(&namespace, &name);
                // Of two tools with one name, the provider only heard of the first.
                let first = seen.insert(flat.clone());
                (first && (takes_text || !namespace.is_empty())).then_some((
                    flat,
                    Shape {
                        namespace,
                        name,
                        takes_text,
                    },
                ))
            })
            .collect();
        Self {
            by_name,
            text_calls: HashSet::new(),
        }
    }

    fn restore_item(&mut self, item: &mut Value) {
        if text(item, "type") != "function_call" {
            return;
        }
        let Some(shape) = self.by_name.get(text(item, "name")) else {
            return;
        };
        let id = text(item, "id").to_string();
        let Some(fields) = item.as_object_mut() else {
            return;
        };
        fields.insert("name".into(), json!(shape.name));
        if !shape.namespace.is_empty() {
            fields.insert("namespace".into(), json!(shape.namespace));
        }
        if shape.takes_text {
            let arguments = fields.remove("arguments").unwrap_or_default();
            fields.insert("type".into(), json!("custom_tool_call"));
            fields.insert(
                "input".into(),
                json!(text_input(arguments.as_str().unwrap_or_default())),
            );
            fields.insert("id".into(), json!(id.replacen("fc_", "ctc_", 1)));
            self.text_calls.insert(id);
        }
    }

    /// A whole answer.
    pub fn restore_answer(&mut self, answer: &mut Value) {
        if self.by_name.is_empty() {
            return;
        }
        for item in answer["output"].as_array_mut().into_iter().flatten() {
            self.restore_item(item);
        }
    }

    /// Part of a stream, made of whole events.
    pub fn restore_events(&mut self, events: Bytes) -> Bytes {
        if self.by_name.is_empty() {
            return events;
        }
        let Ok(stream) = std::str::from_utf8(&events) else {
            return events;
        };
        if !stream.contains("function_call") {
            return events;
        }
        stream
            .split_inclusive("\n\n")
            .filter_map(|e| self.restore_event(e))
            .collect::<String>()
            .into()
    }

    /// `None` for the pieces of a function's arguments when the tool takes text:
    /// the finished call carries all of it.
    fn restore_event(&mut self, event: &str) -> Option<String> {
        let data = event.lines().find_map(|line| line.strip_prefix("data: "));
        let Some(mut value) = data.and_then(|d| serde_json::from_str::<Value>(d).ok()) else {
            return Some(event.to_string());
        };
        let kind = text(&value, "type").to_string();
        if kind.starts_with("response.function_call_arguments") {
            return (!self.text_calls.contains(text(&value, "item_id"))).then(|| event.to_string());
        }
        if value["item"].is_object() {
            self.restore_item(&mut value["item"]);
        }
        if value["response"].is_object() {
            self.restore_answer(&mut value["response"]);
        }
        Some(format!("event: {kind}\ndata: {value}\n\n"))
    }
}

/// The raw text a model put in the one argument `text_tool_as_function` offers.
fn text_input(arguments: &str) -> String {
    let fields: Map<String, Value> = serde_json::from_str(arguments).unwrap_or_default();
    match fields.get("input").and_then(Value::as_str) {
        Some(input) => input.to_string(),
        None if fields.is_empty() && arguments.trim() == "{}" => String::new(),
        None => arguments.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::{
        responses_to_anthropic_messages, responses_to_chat_completions, AnthropicToResponsesSse,
        ChatToResponsesSse,
    };

    /// The shape of a real Codex 0.180 request, shortened.
    fn request() -> Vec<u8> {
        let tool = |name: &str| json!({"type":"function","name":name,"description":"","strict":false,"parameters":{"type":"object","properties":{}}});
        json!({
            "model": "m", "stream": true, "tool_choice": "auto",
            "tools": [tool("plain"), {"type":"namespace","name":"mcp__files__","tools":[tool("read")]}],
            "input": [
                {"type":"additional_tools","id":"at_1","role":"developer","tools":[
                    {"type":"namespace","name":"functions","tools":[
                        {"type":"custom","name":"exec","description":"Run it","format":{"type":"grammar","syntax":"lark","definition":"start: X"}},
                        tool("wait")]},
                    {"type":"namespace","name":"clock","tools":[tool("sleep")]}]},
                {"type":"message","role":"user","content":[{"type":"input_text","text":"go"}]},
                {"type":"custom_tool_call","call_id":"c1","name":"exec","namespace":"functions","input":"a \"b\""},
                {"type":"custom_tool_call_output","call_id":"c1","output":[{"type":"input_text","text":"done"}]},
                {"type":"function_call","call_id":"c2","name":"sleep","namespace":"clock","arguments":"{}"},
                {"type":"function_call_output","call_id":"c2","output":"ok"}
            ]
        })
        .to_string()
        .into_bytes()
    }

    const NAMES: [&str; 5] = ["plain", "mcp__files__read", "exec", "wait", "clock__sleep"];

    #[test]
    fn every_codex_tool_and_past_call_reaches_every_kind_of_provider() {
        let read = |b: Bytes| serde_json::from_slice::<Value>(&b).unwrap();
        let names = |v: &Value, at: &str| -> Vec<String> {
            let tools = v.as_array().unwrap().iter();
            tools
                .map(|t| t.pointer(at).unwrap().as_str().unwrap().to_string())
                .collect()
        };
        let chat = read(responses_to_chat_completions(&request()).unwrap());
        assert_eq!(names(&chat["tools"], "/function/name"), NAMES);
        assert!(chat["tools"][2]["function"]["description"]
            .as_str()
            .unwrap()
            .contains("start: X"));
        let said = &chat["messages"];
        assert_eq!(
            said[1]["tool_calls"][0]["function"]["arguments"], r#"{"input":"a \"b\""}"#,
            "{said}"
        );
        assert_eq!(said[2]["content"], "done");
        assert_eq!(said[3]["tool_calls"][0]["function"]["name"], "clock__sleep");

        let claude = read(responses_to_anthropic_messages(&request()).unwrap());
        assert_eq!(names(&claude["tools"], "/name"), NAMES);
        assert_eq!(
            claude["messages"][1]["content"][0]["input"]["input"],
            "a \"b\""
        );

        let google = read(crate::wire::gemini::from_responses(&request(), "g").unwrap());
        assert_eq!(
            names(&google["tools"][0]["functionDeclarations"], "/name"),
            NAMES
        );
    }

    fn items(stream: Vec<u8>, shapes: &mut CallShapes) -> (Vec<Value>, String) {
        let text = String::from_utf8(shapes.restore_events(stream.into()).to_vec()).unwrap();
        let events = text
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l.strip_prefix("data: ")?).ok());
        let done = events
            .filter(|e| e["type"] == "response.output_item.done")
            .map(|e| e["item"].clone());
        (done.collect(), text)
    }

    #[test]
    fn calls_come_back_in_the_shape_codex_gave_the_tool() {
        let mut chat = ChatToResponsesSse::new("m");
        let mut stream = chat.push_line(r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"exec","arguments":"{\"input\":"}},{"index":1,"id":"b","function":{"name":"clock__sleep","arguments":"{}"}}]}}]}"#);
        stream.extend(chat.push_line(r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"x\\ny\"}"}},{"index":2,"id":"c","function":{"name":"plain","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}"#));
        stream.extend(chat.push_line("data: [DONE]"));
        let (calls, all) = items(stream, &mut CallShapes::of(&request()));
        assert_eq!(
            (&calls[0]["type"], &calls[0]["name"], &calls[0]["input"]),
            (&json!("custom_tool_call"), &json!("exec"), &json!("x\ny"))
        );
        assert!(
            calls[0]["arguments"].is_null() && !all.contains(r#""item_id":"fc_a""#),
            "{all}"
        );
        assert_eq!(
            (&calls[1]["type"], &calls[1]["name"], &calls[1]["namespace"]),
            (&json!("function_call"), &json!("sleep"), &json!("clock"))
        );
        assert_eq!(
            (&calls[2]["name"], &calls[2]["namespace"]),
            (&json!("plain"), &Value::Null)
        );
        assert!(
            all.contains(r#""item_id":"fc_b""#) && all.ends_with("data: [DONE]\n\n"),
            "{all}"
        );
        let last = all
            .lines()
            .rev()
            .find(|l| l.contains("response.completed\""))
            .unwrap();
        assert!(last.contains("custom_tool_call"), "{last}");

        let mut claude = AnthropicToResponsesSse::new("m");
        let mut stream = claude.push_line(r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"t","name":"exec","input":{}}}"#);
        stream.extend(claude.push_line(r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"input\":\"z\"}"}}"#));
        stream.extend(claude.push_line(r#"data: {"type":"message_stop"}"#));
        let (calls, _) = items(stream, &mut CallShapes::of(&request()));
        assert_eq!(
            (&calls[0]["type"], &calls[0]["input"]),
            (&json!("custom_tool_call"), &json!("z"))
        );
    }

    #[test]
    fn odd_provider_streams_still_give_whole_calls() {
        let run = |lines: &[&str]| -> Vec<Value> {
            let mut chat = ChatToResponsesSse::new("m");
            let mut stream: Vec<u8> = lines
                .iter()
                .flat_map(|l| chat.push_line(&format!("data: {l}")))
                .collect();
            stream.extend(chat.finish());
            let (calls, all) = items(stream, &mut CallShapes::default());
            for call in &calls {
                assert!(
                    all.contains(&format!(r#""item_id":{}"#, call["id"])),
                    "{all}"
                );
            }
            calls
        };
        let short = |calls: Vec<Value>| -> Vec<(String, String)> {
            calls
                .iter()
                .map(|c| (text(c, "name").into(), text(c, "arguments").into()))
                .collect()
        };
        let two = vec![
            ("f".to_string(), r#"{"a":1}"#.to_string()),
            ("g".to_string(), r#"{"b":2}"#.to_string()),
        ];
        // Google's own service gives every call the number 0. Others leave the number out.
        for number in [r#""index":0,"#, ""] {
            let call = |id: &str, name: &str, args: &str| {
                format!(
                    r#"{{{number}"id":"{id}","function":{{"name":"{name}","arguments":"{args}"}}}}"#
                )
            };
            let (f, g) = (
                call("x", "f", r#"{\"a\":1}"#),
                call("y", "g", r#"{\"b\":2}"#),
            );
            let delta =
                |calls: &str| format!(r#"{{"choices":[{{"delta":{{"tool_calls":[{calls}]}}}}]}}"#);
            assert_eq!(short(run(&[&delta(&format!("{f},{g}"))])), two);
            assert_eq!(short(run(&[&delta(&f), &delta(&g)])), two);
        }
        // The name again in every part, and the id only later.
        let calls = run(&[
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"f","arguments":"{\"a\""}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"late","function":{"name":"f","arguments":":1}"}}]}}]}"#,
        ]);
        assert_eq!(short(calls), two[..1]);
        // The id comes before anything else.
        let calls = run(&[
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"early"}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"f","arguments":"{\"a\":1}"}}]}}]}"#,
        ]);
        assert_eq!(calls[0]["call_id"], "early");
        assert_eq!(short(calls), two[..1]);
    }

    #[test]
    fn claude_answers_with_everything_at_once_lose_nothing() {
        let mut claude = AnthropicToResponsesSse::new("m");
        let mut stream = Vec::new();
        for line in [
            r#"data: {"type":"message_start","message":{"usage":{"input_tokens":0,"output_tokens":0}}}"#,
            r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"t","name":"f","input":{"a":1}}}"#,
            r#"data: {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"input_tokens":10,"cache_read_input_tokens":5,"output_tokens":7}}"#,
            r#"data: {"type":"message_stop"}"#,
        ] {
            stream.extend(claude.push_line(line));
        }
        let (calls, _) = items(stream, &mut CallShapes::default());
        assert_eq!(calls[0]["arguments"], r#"{"a":1}"#);
        assert_eq!(
            (
                claude.input_tokens,
                claude.cached_tokens,
                claude.output_tokens
            ),
            (15, 5, 7)
        );
    }

    #[test]
    fn claude_requests_are_ones_claude_accepts() {
        let ask = |request: Value| -> Value {
            serde_json::from_slice(
                &responses_to_anthropic_messages(request.to_string().as_bytes()).unwrap(),
            )
            .unwrap()
        };
        let mut request: Value = serde_json::from_slice(&request()).unwrap();
        request["model"] = json!("claude-opus-5-6");
        request["reasoning"] = json!({"effort":"high"});
        assert_eq!(
            (
                &ask(request.clone())["max_tokens"],
                &ask(request.clone())["thinking"]["type"]
            ),
            (&json!(32000), &json!("adaptive"))
        );
        // Claude can't think first when it has to use a tool.
        for (choice, name) in [
            (json!({"type":"custom","name":"exec"}), "exec"),
            (
                json!({"type":"function","namespace":"clock","name":"sleep"}),
                "clock__sleep",
            ),
        ] {
            request["tool_choice"] = choice;
            let out = ask(request.clone());
            assert_eq!(
                (&out["tool_choice"]["name"], &out["thinking"]),
                (&json!(name), &Value::Null)
            );
        }
        let past = |arguments: &str| {
            let call = json!({"model":"m","input":[{"type":"function_call","call_id":"c","name":"f","arguments":arguments}]});
            ask(call)["messages"][1]["content"][0]["input"].clone()
        };
        assert_eq!(
            (past(""), past("[1]"), past("{\"a\":1}")),
            (json!({}), json!({"raw":"[1]"}), json!({"a":1}))
        );
    }

    #[test]
    fn the_first_of_two_tools_with_one_name_counts() {
        let request =
            json!({"tools":[{"type":"function","name":"f"},{"type":"custom","name":"f"}]});
        assert_eq!(
            with_plain_tools(request.clone())["tools"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let mut answer =
            json!({"output":[{"type":"function_call","id":"fc_1","name":"f","arguments":"{}"}]});
        CallShapes::of(request.to_string().as_bytes()).restore_answer(&mut answer);
        assert_eq!(answer["output"][0]["type"], "function_call");
    }

    #[test]
    fn only_a_real_thinking_level_is_passed_on() {
        let ask = |effort: Value| -> Value {
            let request =
                json!({"model":"gpt-6.3-astra","input":"hi","reasoning":{"effort":effort}});
            serde_json::from_slice(
                &responses_to_chat_completions(request.to_string().as_bytes()).unwrap(),
            )
            .unwrap()
        };
        for level in ["none", "low", "medium", "high", "xhigh", "max"] {
            assert_eq!(ask(json!(level))["reasoning_effort"], level);
        }
        for wrong in [Value::Null, json!("  "), json!(false), json!(4)] {
            assert!(ask(wrong).get("reasoning_effort").is_none());
        }
    }

    #[test]
    fn ordinary_requests_and_answers_stay_as_they_are() {
        let request = json!({"model":"m","input":"hi","tools":[{"type":"function","name":"f","parameters":{}},{"type":"web_search"}]});
        assert_eq!(with_plain_tools(request.clone()), request);
        let mut shapes = CallShapes::of(request.to_string().as_bytes());
        let events = Bytes::from_static(
            b"event: x\ndata: {\"type\":\"response.function_call_arguments.delta\"}\n\n",
        );
        assert_eq!(shapes.restore_events(events.clone()), events);
    }
}
