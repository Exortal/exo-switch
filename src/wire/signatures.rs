//! Gemini signs its tool calls, and from version 3 on refuses a chat in which a call
//! comes back without its signature. No other format has a place for it, so Exo
//! remembers it by the id of the call.

use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock, PoisonError};

/// What Google accepts for a call that Gemini didn't make itself.
const STAND_IN: &str = "skip_thought_signature_validator";
const MOST: usize = 2_000;
const LONGEST: usize = 64 * 1024;

#[derive(Default)]
struct Kept {
    by_call: HashMap<String, String>,
    oldest_first: VecDeque<String>,
}

fn kept() -> &'static Mutex<Kept> {
    static KEPT: OnceLock<Mutex<Kept>> = OnceLock::new();
    KEPT.get_or_init(Default::default)
}

fn keep(call_id: &str, signature: Option<&str>) {
    kept()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .keep(call_id, signature);
}

impl Kept {
    fn keep(&mut self, call_id: &str, signature: Option<&str>) {
        let Some(signature) = signature.filter(|s| !s.is_empty() && s.len() <= LONGEST) else {
            return;
        };
        if self
            .by_call
            .insert(call_id.into(), signature.into())
            .is_none()
        {
            self.oldest_first.push_back(call_id.into());
        }
        if self.oldest_first.len() > MOST {
            if let Some(oldest) = self.oldest_first.pop_front() {
                self.by_call.remove(&oldest);
            }
        }
    }
}

fn of(call_id: &str) -> Option<String> {
    kept()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .by_call
        .get(call_id)
        .cloned()
}

/// Remembers the signature of a part of Gemini's own answer.
pub fn keep_from_part(call_id: &str, part: &Value) {
    let signature = part["thoughtSignature"]
        .as_str()
        .or_else(|| part["thought_signature"].as_str());
    keep(call_id, signature);
}

/// The same for Google's Chat Completions address.
pub fn keep_from_chat(call_id: &str, call: &Value) {
    keep(
        call_id,
        call["extra_content"]["google"]["thought_signature"].as_str(),
    );
}

pub fn add_to_part(call_id: &str, part: &mut Value) {
    if let Some(signature) = of(call_id) {
        part["thoughtSignature"] = json!(signature);
    }
}

/// Only for Gemini, as others may refuse a field they don't know.
pub fn add_to_chat(model: &str, call_id: &str, call: &mut Value) {
    if !model.to_ascii_lowercase().contains("gemini") {
        return;
    }
    if let Some(signature) = of(call_id) {
        call["extra_content"] = json!({ "google": { "thought_signature": signature } });
    }
}

/// The first call of every answer needs one, also when another model made it.
pub fn fill_gaps(model: &str, contents: &mut [Value]) {
    let model = model.to_ascii_lowercase();
    if model.contains("gemini-1") || model.contains("gemini-2") {
        return;
    }
    for content in contents.iter_mut().filter(|c| c["role"] == "model") {
        let parts = content["parts"].as_array_mut().into_iter().flatten();
        if let Some(first) = parts.into_iter().find(|p| p["functionCall"].is_object()) {
            if first["thoughtSignature"].is_null() {
                first["thoughtSignature"] = json!(STAND_IN);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::{
        chat_json_to_responses_json, responses_to_chat_completions, ChatToResponsesSse,
    };
    use crate::wire::gemini;

    fn events(stream: Vec<u8>) -> Vec<Value> {
        let text = String::from_utf8(stream).unwrap();
        text.lines()
            .filter_map(|l| serde_json::from_str(l.strip_prefix("data: ")?).ok())
            .collect()
    }

    fn calls(events: &[Value]) -> Vec<Value> {
        let done = events
            .iter()
            .filter(|e| e["type"] == "response.output_item.done");
        done.map(|e| e["item"].clone())
            .filter(|i| i["type"] == "function_call")
            .collect()
    }

    /// The next request of an app that got these calls.
    fn next(model: &str, calls: &[Value]) -> Vec<u8> {
        let outputs = calls
            .iter()
            .map(|c| json!({"type":"function_call_output","call_id":c["call_id"],"output":"ok"}));
        let user = json!({"type":"message","role":"user","content":"go"});
        let input: Vec<Value> = std::iter::once(user)
            .chain(calls.iter().cloned())
            .chain(outputs)
            .collect();
        json!({"model":model,"input":input})
            .to_string()
            .into_bytes()
    }

    #[test]
    fn gemini_gets_its_signatures_back() {
        let line = r#"data: {"candidates":[{"content":{"role":"model","parts":[{"functionCall":{"name":"f","args":{}},"thoughtSignature":"SIG-A"},{"functionCall":{"name":"g","args":{}}}]},"finishReason":"STOP"}]}"#;
        let answer = || {
            let mut google = gemini::FromGemini::new("m");
            calls(&events(google.push_line(line)))
        };
        let (first, second) = (answer(), answer());
        assert_eq!(first.len(), 2);
        assert_ne!(
            first[0]["call_id"], second[0]["call_id"],
            "ids never repeat in a chat"
        );
        let ask = |model: &str, calls: &[Value]| -> Value {
            serde_json::from_slice(&gemini::from_responses(&next(model, calls), model).unwrap())
                .unwrap()
        };
        let parts = &ask("gemini-3-pro", &first)["contents"][1]["parts"];
        assert_eq!(
            (&parts[0]["thoughtSignature"], &parts[1]["thoughtSignature"]),
            (&json!("SIG-A"), &Value::Null)
        );

        let whole: Value = serde_json::from_str(line.strip_prefix("data: ").unwrap()).unwrap();
        let output = gemini::answer_to_responses(&whole, "m")["output"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(
            ask("gemini-3-pro", &output)["contents"][1]["parts"][0]["thoughtSignature"],
            "SIG-A"
        );

        // Calls that another model made.
        let other =
            [json!({"type":"function_call","call_id":"toolu_x","name":"f","arguments":"{}"})];
        assert_eq!(
            ask("gemini-3-pro", &other)["contents"][1]["parts"][0]["thoughtSignature"],
            STAND_IN
        );
        assert!(
            ask("gemini-2.5-pro", &other)["contents"][1]["parts"][0]["thoughtSignature"].is_null()
        );
    }

    #[test]
    fn google_chat_address_gets_its_signatures_back_and_others_do_not() {
        let call = |id: &str| json!({"index":0,"id":id,"type":"function","function":{"name":"f","arguments":"{}"},"extra_content":{"google":{"thought_signature":"SIG-B"}}});
        let mut chat = ChatToResponsesSse::new("m");
        chat.push_line(&format!(
            "data: {}",
            json!({"choices":[{"delta":{"tool_calls":[call("sig-1")]}}]})
        ));
        let streamed = calls(&events(chat.finish()));
        let whole = chat_json_to_responses_json(
            &json!({"choices":[{"message":{"tool_calls":[call("sig-2")]}}]}),
            "m",
        );
        for calls in [streamed, whole["output"].as_array().unwrap().clone()] {
            let sent = |model: &str| -> Value {
                serde_json::from_slice(
                    &responses_to_chat_completions(&next(model, &calls)).unwrap(),
                )
                .unwrap()
            };
            let at = "/messages/1/tool_calls/0/extra_content";
            assert_eq!(
                sent("gemini-3-flash").pointer(at).unwrap()["google"]["thought_signature"],
                "SIG-B"
            );
            assert!(sent("deepseek-v4").pointer(at).is_none());
        }
    }

    #[test]
    fn only_so_many_are_kept() {
        let mut kept = Kept::default();
        for n in 0..MOST + 5 {
            kept.keep(&format!("many-{n}"), Some("s"));
        }
        assert!(kept.by_call.len() <= MOST);
        assert!(!kept.by_call.contains_key("many-0"));
        assert!(kept.by_call.contains_key(&format!("many-{}", MOST + 4)));
        kept.keep("empty", Some(""));
        kept.keep("large", Some(&"x".repeat(LONGEST + 1)));
        assert!(!kept.by_call.contains_key("empty"));
        assert!(!kept.by_call.contains_key("large"));
    }
}
