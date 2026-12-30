//! Provider and per-model notes, shipped ahead of a harness's own AGENTS.md.
//!
//! A harness tells the model how to work. These notes tell it what is special
//! about the route it is on: a relay that drops images over 1 MB or stops at
//! 100 turns, a model that keeps repeating one mistake. So they go in front of
//! everything else the harness sends, and the protocol bridges carry them along.

use crate::config::ProviderEntry;
use bytes::Bytes;
use serde_json::{json, Map, Value};

/// Largest note kept, in bytes of UTF-8.
pub const MAX_NOTE_BYTES: usize = 64 * 1024;
/// Most models one provider may carry a note for.
pub const MAX_MODELS: usize = 200;

/// The request formats the proxy can put a prompt in front of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireFormat {
    /// `/v1/responses`: the notes ride in `instructions`.
    Responses,
    /// `/v1/chat/completions`: the notes ride in the first system message.
    ChatCompletions,
    /// `/v1/messages`: the notes ride in the `system` prompt.
    AnthropicMessages,
    Gemini,
    /// Any other path: there is no prompt to put them in.
    Other,
}

impl WireFormat {
    pub fn from_subpath(subpath: &str) -> Self {
        match subpath.trim_matches('/').to_ascii_lowercase().as_str() {
            "responses" => WireFormat::Responses,
            "chat/completions" => WireFormat::ChatCompletions,
            "messages" => WireFormat::AnthropicMessages,
            path if crate::wire::gemini::parse_call(path).is_some() => WireFormat::Gemini,
            _ => WireFormat::Other,
        }
    }
}

/// The notes that apply to one request, ready to ship.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notes {
    pub text: String,
    /// Whether the provider-wide note is part of it.
    pub provider: bool,
    /// The model whose note is part of it, when one is.
    pub model: Option<String>,
}

/// Works out which notes apply to a request. `requested` is the model the
/// client asked for, `sent` the one the upstream will actually see.
pub fn compose(entry: &ProviderEntry, requested: &str, sent: &str) -> Option<Notes> {
    let provider = entry.agents_md.trim();
    let model = [sent, requested]
        .iter()
        .find_map(|model| find_model_note(entry, model));
    if provider.is_empty() && model.is_none() {
        return None;
    }
    let mut text = String::from("<exo-switch-notes>");
    if !provider.is_empty() {
        text.push_str("\n\n<provider>\n");
        text.push_str(provider);
        text.push_str("\n</provider>");
    }
    if let Some((id, note)) = &model {
        text.push_str("\n\n<model id=\"");
        text.push_str(&escape_attr(id));
        text.push_str("\">\n");
        text.push_str(note.trim());
        text.push_str("\n</model>");
    }
    text.push_str("\n</exo-switch-notes>");
    Some(Notes {
        text,
        provider: !provider.is_empty(),
        model: model.map(|(id, _)| id),
    })
}

/// A model's note, by exact id first and then case-insensitively, as
/// `(id as written, note)`.
fn find_model_note(entry: &ProviderEntry, model: &str) -> Option<(String, String)> {
    let wanted = model.trim();
    if wanted.is_empty() {
        return None;
    }
    let mut noted = entry
        .model_agents_md
        .iter()
        .filter(|(_, note)| !note.trim().is_empty());
    let hit = noted
        .clone()
        .find(|(id, _)| id.as_str() == wanted)
        .or_else(|| noted.find(|(id, _)| id.trim().eq_ignore_ascii_case(wanted)))?;
    Some((hit.0.clone(), hit.1.clone()))
}

/// The characters that would end an XML attribute early.
fn escape_attr(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Puts `notes` in front of whatever prompt `body` carries for its format.
/// `None` when the body is not a JSON object or the format has no prompt.
pub fn inject(body: &[u8], format: WireFormat, notes: &str) -> Option<Bytes> {
    if notes.trim().is_empty() {
        return None;
    }
    let mut value: Value = serde_json::from_slice(body).ok()?;
    let fields = value.as_object_mut()?;
    prepend(fields, format, notes)
        .then(|| serde_json::to_vec(&value).ok())
        .flatten()
        .map(Bytes::from)
}

/// Replaces an already-injected note block in place. A model fallback can
/// therefore swap provider/model notes without discarding a body that Silent
/// Compaction has folded, and a blank `next` removes the old block.
pub fn replace(
    body: &[u8],
    format: WireFormat,
    previous: Option<&str>,
    next: Option<&str>,
) -> Option<Bytes> {
    let previous = previous.map(str::trim).filter(|text| !text.is_empty());
    let next = next.map(str::trim).filter(|text| !text.is_empty());
    if previous.is_none() && next.is_none() {
        return Some(Bytes::copy_from_slice(body));
    }
    let mut value: Value = serde_json::from_slice(body).ok()?;
    let fields = value.as_object_mut()?;
    if let Some(previous) = previous {
        if !remove(fields, format, previous) {
            return None;
        }
    }
    if let Some(next) = next {
        if !prepend(fields, format, next) {
            return None;
        }
    }
    serde_json::to_vec(&value).ok().map(Bytes::from)
}

fn prepend(fields: &mut Map<String, Value>, format: WireFormat, notes: &str) -> bool {
    match format {
        // Harnesses put AGENTS.md in `input`; `instructions` always reads first.
        WireFormat::Responses => prepend_instructions(fields, notes),
        WireFormat::ChatCompletions => prepend_system_message(fields, notes),
        WireFormat::AnthropicMessages => prepend_system(fields, notes),
        WireFormat::Gemini => {
            let key = if fields.contains_key("system_instruction") {
                "system_instruction"
            } else {
                "systemInstruction"
            };
            let system = fields.entry(key).or_insert_with(|| json!({"parts": []}));
            let Some(system) = system.as_object_mut() else {
                return false;
            };
            let parts = system.entry("parts").or_insert_with(|| json!([]));
            let Some(parts) = parts.as_array_mut() else {
                return false;
            };
            parts.insert(0, json!({"text": notes}));
            true
        }
        WireFormat::Other => false,
    }
}

fn remove(fields: &mut Map<String, Value>, format: WireFormat, notes: &str) -> bool {
    match format {
        WireFormat::Responses => remove_string_note(fields, "instructions", notes),
        WireFormat::ChatCompletions => remove_chat_notes(fields, notes),
        WireFormat::AnthropicMessages => remove_anthropic_notes(fields, notes),
        WireFormat::Gemini => remove_gemini_notes(fields, notes),
        WireFormat::Other => false,
    }
}

fn remove_string_note(fields: &mut Map<String, Value>, key: &str, notes: &str) -> bool {
    let Some(current) = fields.get(key).and_then(Value::as_str).map(str::to_owned) else {
        return false;
    };
    let replacement = if current == notes {
        None
    } else if let Some(rest) = current
        .strip_prefix(notes)
        .and_then(|rest| rest.strip_prefix("\n\n"))
    {
        (!rest.is_empty()).then(|| rest.to_owned())
    } else {
        return false;
    };
    match replacement {
        Some(text) => {
            fields.insert(key.to_owned(), Value::String(text));
        }
        None => {
            fields.remove(key);
        }
    }
    true
}

fn remove_chat_notes(fields: &mut Map<String, Value>, notes: &str) -> bool {
    let Some(messages) = fields.get_mut("messages").and_then(Value::as_array_mut) else {
        return false;
    };
    let remove_message = {
        let Some(first) = messages.first_mut() else {
            return false;
        };
        if !matches!(
            first.get("role").and_then(Value::as_str),
            Some("system" | "developer")
        ) {
            return false;
        }
        match first.get_mut("content") {
            Some(Value::String(current)) if current == notes => true,
            Some(Value::String(current)) => {
                let Some(rest) = current
                    .strip_prefix(notes)
                    .and_then(|rest| rest.strip_prefix("\n\n"))
                else {
                    return false;
                };
                if rest.is_empty() {
                    true
                } else {
                    *current = rest.to_owned();
                    false
                }
            }
            Some(Value::Array(parts)) => {
                let matches = parts
                    .first()
                    .and_then(|part| part.get("text"))
                    .and_then(Value::as_str)
                    == Some(notes);
                if !matches {
                    return false;
                }
                parts.remove(0);
                parts.is_empty()
            }
            _ => return false,
        }
    };
    if remove_message {
        messages.remove(0);
    }
    true
}

fn remove_anthropic_notes(fields: &mut Map<String, Value>, notes: &str) -> bool {
    let remove_field = {
        let Some(system) = fields.get_mut("system") else {
            return false;
        };
        match system {
            Value::String(current) if current == notes => true,
            Value::String(current) => {
                let Some(rest) = current
                    .strip_prefix(notes)
                    .and_then(|rest| rest.strip_prefix("\n\n"))
                else {
                    return false;
                };
                if rest.is_empty() {
                    true
                } else {
                    *current = rest.to_owned();
                    false
                }
            }
            Value::Array(blocks) => {
                let matches = blocks
                    .first()
                    .and_then(|block| block.get("text"))
                    .and_then(Value::as_str)
                    == Some(notes);
                if !matches {
                    return false;
                }
                blocks.remove(0);
                blocks.is_empty()
            }
            _ => return false,
        }
    };
    if remove_field {
        fields.remove("system");
    }
    true
}

fn remove_gemini_notes(fields: &mut Map<String, Value>, notes: &str) -> bool {
    let key = if fields.contains_key("system_instruction") {
        "system_instruction"
    } else {
        "systemInstruction"
    };
    let remove_field = {
        let Some(parts) = fields
            .get_mut(key)
            .and_then(Value::as_object_mut)
            .and_then(|system| system.get_mut("parts"))
            .and_then(Value::as_array_mut)
        else {
            return false;
        };
        let matches = parts
            .first()
            .and_then(|part| part.get("text"))
            .and_then(Value::as_str)
            == Some(notes);
        if !matches {
            return false;
        }
        parts.remove(0);
        parts.is_empty()
    };
    if remove_field {
        fields.remove(key);
    }
    true
}

fn prepend_instructions(fields: &mut Map<String, Value>, notes: &str) -> bool {
    let joined = match fields.get("instructions").and_then(Value::as_str) {
        Some(current) if !current.trim().is_empty() => format!("{notes}\n\n{current}"),
        _ => notes.to_string(),
    };
    fields.insert("instructions".into(), Value::String(joined));
    true
}

/// Several strict upstreams take one system message only, so a prompt that is
/// already there is extended rather than preceded.
fn prepend_system_message(fields: &mut Map<String, Value>, notes: &str) -> bool {
    let Some(Value::Array(messages)) = fields.get_mut("messages") else {
        return false;
    };
    let is_prompt = |role: Option<&str>| matches!(role, Some("system") | Some("developer"));
    match messages.first_mut() {
        Some(first) if is_prompt(first.get("role").and_then(Value::as_str)) => {
            match first.get_mut("content") {
                Some(content @ Value::String(_)) => {
                    *content = Value::String(format!(
                        "{notes}\n\n{}",
                        content.as_str().unwrap_or_default()
                    ));
                }
                Some(Value::Array(parts)) => {
                    parts.insert(0, json!({ "type": "text", "text": notes }))
                }
                _ => {
                    if let Some(first) = first.as_object_mut() {
                        first.insert("content".into(), Value::String(notes.to_string()));
                    }
                }
            }
        }
        _ => messages.insert(0, json!({ "role": "system", "content": notes })),
    }
    true
}

fn prepend_system(fields: &mut Map<String, Value>, notes: &str) -> bool {
    match fields.get_mut("system") {
        // The blocks behind keep their cache breakpoints.
        Some(Value::Array(blocks)) => blocks.insert(0, json!({ "type": "text", "text": notes })),
        Some(current @ Value::String(_)) => {
            *current = Value::String(format!(
                "{notes}\n\n{}",
                current.as_str().unwrap_or_default()
            ));
        }
        _ => {
            fields.insert("system".into(), Value::String(notes.to_string()));
        }
    }
    true
}

/// A note as it is stored: trimmed. Blank means "no note".
pub fn clean_note(text: &str) -> Result<String, String> {
    let text = text.trim();
    if text.len() > MAX_NOTE_BYTES {
        return Err(format!(
            "That AGENTS.md note is {} bytes; {} at most.",
            text.len(),
            MAX_NOTE_BYTES
        ));
    }
    Ok(text.to_string())
}

/// Sets one note on a provider, or clears it when `text` is blank. With a
/// `model`, the note is that model's; without, the provider-wide one.
pub fn set_note(
    entry: &mut ProviderEntry,
    model: Option<&str>,
    text: &str,
) -> Result<bool, String> {
    let text = clean_note(text)?;
    let set = !text.is_empty();
    let Some(model) = model.map(str::trim).filter(|m| !m.is_empty()) else {
        entry.agents_md = text;
        return Ok(set);
    };
    if model.len() > 160 || model.chars().any(char::is_control) {
        return Err(
            "Model IDs must be at most 160 characters and cannot contain control characters."
                .into(),
        );
    }
    // A note keeps the id it was first written under when only the case differs.
    let known = entry
        .model_agents_md
        .keys()
        .find(|id| id.trim().eq_ignore_ascii_case(model))
        .cloned();
    match (known, text.is_empty()) {
        (Some(id), true) => {
            entry.model_agents_md.remove(&id);
        }
        (Some(id), false) => {
            entry.model_agents_md.insert(id, text);
        }
        (None, true) => {}
        (None, false) => {
            if entry.model_agents_md.len() >= MAX_MODELS {
                return Err(format!(
                    "A provider can carry notes for {MAX_MODELS} models at most."
                ));
            }
            entry.model_agents_md.insert(model.to_string(), text);
        }
    }
    Ok(set)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::{responses_to_anthropic_messages, responses_to_chat_completions};
    use std::collections::BTreeMap;

    fn provider(agents_md: &str, models: &[(&str, &str)]) -> ProviderEntry {
        ProviderEntry {
            name: "Relay".into(),
            sub: String::new(),
            base_url: "https://relay.example.com/v1".into(),
            env_key: String::new(),
            accent: String::new(),
            keys: vec!["k".into()],
            default_model: String::new(),
            fallback_model: String::new(),
            extra_headers: BTreeMap::new(),
            protocol: "auto".into(),
            mirror_urls: Vec::new(),
            stealth_mode: true,
            session_filter_mode: String::new(),
            decacher_mode: String::new(),
            stealth_pin_key: true,
            stealth_skip_probes: true,
            stealth_protocol_retry: false,
            user_agent: String::new(),
            agents_md: agents_md.into(),
            model_agents_md: models
                .iter()
                .map(|(model, note)| (model.to_string(), note.to_string()))
                .collect(),
        }
    }

    /// What Codex sends: its own prompt, then context, then AGENTS.md as a user turn.
    fn codex_request() -> Vec<u8> {
        serde_json::to_vec(&json!({
            "model": "gpt-5.4",
            "instructions": "You are Codex.",
            "input": [
                { "type": "message", "role": "user",
                  "content": [{ "type": "input_text", "text": "<environment_context>cwd=/repo</environment_context>" }] },
                { "type": "message", "role": "user",
                  "content": [{ "type": "input_text", "text": "<user_instructions># AGENTS.md\nRun cargo fmt.</user_instructions>" }] }
            ]
        }))
        .unwrap()
    }

    const AGENTS_MD_TURN: &str =
        "<user_instructions># AGENTS.md\nRun cargo fmt.</user_instructions>";

    #[test]
    fn without_notes_nothing_is_touched() {
        assert_eq!(compose(&provider("", &[]), "gpt-5.4", "gpt-5.4"), None);
        assert_eq!(
            compose(&provider("  \n", &[("gpt-5.4", " ")]), "gpt-5.4", "gpt-5.4"),
            None
        );
        assert_eq!(inject(&codex_request(), WireFormat::Responses, "  "), None);
        assert_eq!(inject(b"not json", WireFormat::Responses, "notes"), None);
        assert_eq!(inject(b"[1, 2]", WireFormat::Responses, "notes"), None);
        assert_eq!(inject(&codex_request(), WireFormat::Other, "notes"), None);
    }

    #[test]
    fn provider_and_model_notes_are_composed_with_the_wider_one_first() {
        let p = provider(
            "Stops at 100 turns.",
            &[("gpt-5.4", " Always run cargo fmt. ")],
        );
        let Notes {
            text,
            provider: has_provider,
            model,
        } = compose(&p, "gpt-5.4", "gpt-5.4").unwrap();
        assert!(has_provider && model.as_deref() == Some("gpt-5.4"));
        assert!(text.starts_with("<exo-switch-notes>") && text.ends_with("</exo-switch-notes>"));
        let provider_at = text
            .find("<provider>\nStops at 100 turns.\n</provider>")
            .unwrap();
        let model_at = text
            .find("<model id=\"gpt-5.4\">\nAlways run cargo fmt.\n</model>")
            .unwrap();
        assert!(provider_at < model_at, "the provider-wide note reads first");

        let only_model = compose(&provider("", &[("gpt-5.4", "note")]), "gpt-5.4", "").unwrap();
        assert!(!only_model.provider && !only_model.text.contains("<provider>"));
        let only_provider =
            compose(&provider("note", &[("gpt-5.4", "note")]), "other", "other").unwrap();
        assert_eq!((only_provider.provider, only_provider.model), (true, None));
    }

    #[test]
    fn model_notes_match_the_model_that_reaches_the_upstream() {
        let p = provider("", &[("GPT-5.4", "a"), ("gpt-6.3-astra:free", "b")]);
        // Case-insensitive, and reported as the operator wrote it.
        assert_eq!(
            compose(&p, "gpt-5.4", "gpt-5.4").unwrap().model.as_deref(),
            Some("GPT-5.4")
        );
        // Some relays get ":free" appended after the client named the plain model.
        assert_eq!(
            compose(&p, "gpt-6.3-astra", "gpt-6.3-astra:free"),
            compose(&p, "gpt-6.3-astra:free", "gpt-6.3-astra:free")
        );
        assert_eq!(compose(&p, "gpt-6.3-astra", "gpt-6.3-astra"), None);
    }

    #[test]
    fn a_model_id_cannot_break_out_of_its_tag() {
        let text = compose(&provider("", &[("a\"b<c>&d", "note")]), "a\"b<c>&d", "")
            .unwrap()
            .text;
        assert!(text.contains("<model id=\"a&quot;b&lt;c&gt;&amp;d\">"));
        assert_eq!(text.matches("</model>").count(), 1);
    }

    #[test]
    fn responses_notes_go_in_front_of_instructions_and_stay_ahead_of_agents_md() {
        let p = provider("Relay notes.", &[]);
        let notes = compose(&p, "", "").unwrap().text;
        let shipped = inject(&codex_request(), WireFormat::Responses, &notes).unwrap();
        let v: Value = serde_json::from_slice(&shipped).unwrap();
        let instructions = v["instructions"].as_str().unwrap();
        assert!(
            instructions.starts_with("<exo-switch-notes>")
                && instructions.ends_with("You are Codex."),
            "the harness prompt is kept, behind the notes"
        );
        assert_eq!(
            v["input"][1]["content"][0]["text"], AGENTS_MD_TURN,
            "harness-level AGENTS.md is left where the harness put it, after the notes"
        );
        // A request without an instructions field gets one.
        let bare = br#"{"model":"gpt-5.4","input":"hi"}"#;
        let v: Value =
            serde_json::from_slice(&inject(bare, WireFormat::Responses, &notes).unwrap()).unwrap();
        assert_eq!(v["instructions"], notes);
        assert_eq!(v["input"], "hi");
    }

    #[test]
    fn chat_completions_and_anthropic_bodies_get_a_leading_prompt() {
        let chat = |messages: Value| {
            serde_json::to_vec(&json!({ "model": "m", "messages": messages })).unwrap()
        };
        let with = |body: &[u8]| inject(body, WireFormat::ChatCompletions, "NOTES").unwrap();
        let first =
            |body: &[u8]| serde_json::from_slice::<Value>(body).unwrap()["messages"][0].clone();
        let system = |body: &[u8]| first(body)["content"].as_str().unwrap().to_string();

        // No prompt yet: one is added in front of the conversation.
        let added = first(&with(&chat(json!([{ "role": "user", "content": "hi" }]))));
        assert_eq!(added, json!({ "role": "system", "content": "NOTES" }));
        // A prompt that is there is extended, as several upstreams take only one.
        assert_eq!(
            system(&with(&chat(
                json!([{ "role": "system", "content": "Be terse." }, { "role": "user", "content": "hi" }])
            ))),
            "NOTES\n\nBe terse."
        );
        let parts = &first(&with(&chat(
            json!([{ "role": "developer", "content": [{ "type": "text", "text": "Be terse." }] }]),
        )))["content"];
        assert_eq!(
            (parts[0]["text"].as_str(), parts[1]["text"].as_str()),
            (Some("NOTES"), Some("Be terse."))
        );
        assert_eq!(
            inject(br#"{"model":"m"}"#, WireFormat::ChatCompletions, "NOTES"),
            None
        );

        let anthropic = |system: Value| {
            serde_json::to_vec(&json!({ "model": "c", "system": system, "messages": [{ "role": "user", "content": "hi" }] })).unwrap()
        };
        let top = |body: &[u8]| serde_json::from_slice::<Value>(body).unwrap()["system"].clone();
        let with = |body: &[u8]| inject(body, WireFormat::AnthropicMessages, "NOTES").unwrap();
        assert_eq!(
            top(&with(&anthropic(json!("Be terse.")))),
            json!("NOTES\n\nBe terse.")
        );
        assert_eq!(
            top(&with(&anthropic(json!([])))),
            json!([{ "type": "text", "text": "NOTES" }])
        );
        assert_eq!(
            top(&with(&anthropic(
                json!([{ "type": "text", "text": "Be terse." }])
            ))),
            json!([{ "type": "text", "text": "NOTES" }, { "type": "text", "text": "Be terse." }])
        );
        assert_eq!(top(&with(&anthropic(Value::Null))), json!("NOTES"));
    }

    #[test]
    fn the_bridges_carry_the_notes_and_keep_them_first() {
        let p = provider("Relay notes.", &[("gpt-5.4", "Model notes.")]);
        let notes = compose(&p, "gpt-5.4", "gpt-5.4").unwrap().text;
        let shipped = inject(&codex_request(), WireFormat::Responses, &notes).unwrap();

        let chat: Value =
            serde_json::from_slice(&responses_to_chat_completions(&shipped).unwrap()).unwrap();
        assert_eq!(chat["messages"][0]["role"], "system");
        assert!(chat["messages"][0]["content"]
            .as_str()
            .unwrap()
            .starts_with("<exo-switch-notes>"));
        let turn = chat["messages"]
            .as_array()
            .unwrap()
            .iter()
            .position(|m| m["content"].as_str().unwrap_or("").contains("AGENTS.md"))
            .unwrap();
        assert!(turn > 0, "harness-level AGENTS.md stays a later message");

        let claude: Value =
            serde_json::from_slice(&responses_to_anthropic_messages(&shipped).unwrap()).unwrap();
        let system = claude["system"][0]["text"].as_str().unwrap();
        assert!(system.starts_with("<exo-switch-notes>"));
        assert!(
            !system.contains("AGENTS.md"),
            "AGENTS.md never becomes part of the system prompt"
        );
        assert!(claude["messages"].to_string().contains("AGENTS.md"));
    }

    #[test]
    fn native_gemini_preserves_existing_system_parts() {
        for key in ["systemInstruction", "system_instruction"] {
            let body = json!({key:{"parts":[{"text":"harness"}]}});
            let route = WireFormat::from_subpath("v1beta/models/g:streamGenerateContent");
            let b = inject(body.to_string().as_bytes(), route, "provider").unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&b).unwrap()[key]["parts"],
                json!([{"text":"provider"},{"text":"harness"}])
            );
        }
    }

    #[test]
    fn replacing_notes_preserves_the_body_and_can_clear_them() {
        let cases = [
            (
                WireFormat::Responses,
                json!({"instructions": "harness", "input": "folded history"}),
            ),
            (
                WireFormat::ChatCompletions,
                json!({"messages": [{"role": "system", "content": "harness"},
                    {"role": "user", "content": "hi"}]}),
            ),
            (WireFormat::AnthropicMessages, json!({"system": "harness"})),
            (
                WireFormat::Gemini,
                json!({"systemInstruction": {"parts": [{"text": "harness"}]}}),
            ),
        ];
        for (format, value) in cases {
            let original = serde_json::to_vec(&value).unwrap();
            let injected = inject(&original, format, "OLD").unwrap();
            assert!(String::from_utf8_lossy(&injected).contains("OLD"));
            let replaced = replace(&injected, format, Some("OLD"), Some("NEW")).unwrap();
            let text = String::from_utf8_lossy(&replaced);
            assert!(text.contains("NEW") && !text.contains("OLD"));
            let cleared = replace(&replaced, format, Some("NEW"), None).unwrap();
            let text = String::from_utf8_lossy(&cleared);
            assert!(!text.contains("NEW") && text.contains("harness"));
            if format == WireFormat::Responses {
                assert!(text.contains("folded history"));
            }
        }
    }

    #[test]
    fn subpaths_pick_their_format() {
        // The proxy hands over the part after `/v1/`.
        assert_eq!(WireFormat::from_subpath("responses"), WireFormat::Responses);
        assert_eq!(
            WireFormat::from_subpath("chat/completions"),
            WireFormat::ChatCompletions
        );
        assert_eq!(
            WireFormat::from_subpath("/Messages/"),
            WireFormat::AnthropicMessages
        );
        assert_eq!(WireFormat::from_subpath("completions"), WireFormat::Other);
        assert_eq!(WireFormat::from_subpath("models"), WireFormat::Other);
    }

    #[test]
    fn notes_can_be_set_and_cleared() {
        let mut p = provider("", &[]);
        assert!(set_note(&mut p, None, "  Relay notes. ").unwrap());
        assert_eq!(p.agents_md, "Relay notes.");
        assert!(set_note(&mut p, Some(&"x".repeat(161)), "note").is_err());
        assert!(set_note(&mut p, Some("bad\nmodel"), "note").is_err());
        assert!(set_note(&mut p, Some("GPT-5.4"), "a").unwrap());
        // The same model, spelled differently, is the same note.
        assert!(set_note(&mut p, Some("gpt-5.4"), "b").unwrap());
        assert_eq!(
            p.model_agents_md,
            BTreeMap::from([("GPT-5.4".to_string(), "b".to_string())])
        );
        assert!(!set_note(&mut p, Some("gpt-5.4"), "").unwrap());
        assert!(p.model_agents_md.is_empty());
        assert!(!set_note(&mut p, None, "").unwrap());
        assert_eq!((p.agents_md.as_str(), p.model_agents_md.len()), ("", 0));

        let too_long = "x".repeat(MAX_NOTE_BYTES + 1);
        assert!(set_note(&mut p, None, &too_long).is_err());
        assert_eq!(p.agents_md, "", "a rejected note is not stored");
        for i in 0..MAX_MODELS {
            assert!(set_note(&mut p, Some(&format!("model-{i}")), "note").unwrap());
        }
        assert_eq!(
            set_note(&mut p, Some("one-too-many"), "note"),
            Err(format!(
                "A provider can carry notes for {MAX_MODELS} models at most."
            ))
        );
        assert!(!p.model_agents_md.contains_key("one-too-many"));
    }

    #[test]
    fn configs_written_before_notes_existed_load_without_them() {
        let entry: ProviderEntry = serde_json::from_value(json!({
            "name": "Relay", "base_url": "https://relay.example.com/v1", "keys": ["k"]
        }))
        .unwrap();
        assert_eq!(
            (entry.agents_md.as_str(), entry.model_agents_md.len()),
            ("", 0)
        );
        assert_eq!(compose(&entry, "gpt-5.4", "gpt-5.4"), None);
    }
}
