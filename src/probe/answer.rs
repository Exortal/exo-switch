//! Visible output and endpoint metadata for direct provider checks. Never treat
//! hidden reasoning, usage, tool arguments or an echoed request as an answer.
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Api {
    Responses,
    Chat,
    Messages,
    Gemini,
}

impl Api {
    pub(crate) fn endpoint(url: &str) -> Self {
        if url.ends_with("/responses") {
            Self::Responses
        } else if url.ends_with("/messages") {
            Self::Messages
        } else if url.ends_with("/chat/completions") {
            Self::Chat
        } else {
            Self::Gemini
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Chat => "Chat Completions",
            Self::Messages => "Messages",
            Self::Responses => "Responses",
            Self::Gemini => "Gemini",
        }
    }
}

pub(crate) fn model_key(model: &str) -> String {
    let lower = model
        .trim()
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_lowercase();
    let id = lower
        .trim_end_matches(":free")
        .trim_end_matches("[1m]")
        .trim_end_matches(":free")
        .trim();
    id.replace(['.', '_', ' '], "-")
}

/// Allow dated deployments, never arbitrary variants such as -mini or -pro.
pub(crate) fn matches_id(requested: &str, reported: &str) -> bool {
    let want = model_key(requested);
    let have = model_key(reported);
    !want.is_empty()
        && (want == have
            || have
                .strip_prefix(&want)
                .and_then(|s| s.strip_prefix('-'))
                .is_some_and(|suffix| {
                    let bytes = suffix.as_bytes();
                    (bytes.len() == 8 && bytes.iter().all(u8::is_ascii_digit))
                        || (bytes.len() == 10
                            && bytes.iter().enumerate().all(|(i, b)| {
                                if matches!(i, 4 | 7) {
                                    *b == b'-'
                                } else {
                                    b.is_ascii_digit()
                                }
                            }))
                }))
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub(crate) struct Usage {
    pub(crate) input: u64,
    pub(crate) output: u64,
    pub(crate) thinking: u64,
}

impl Usage {
    /// Takes whichever counts this piece holds; the four API styles name them differently.
    fn read(&mut self, u: &Value) {
        let n = |v: &Value| v.as_u64().filter(|n| *n > 0);
        self.input = n(&u["input_tokens"])
            .or(n(&u["prompt_tokens"]))
            .unwrap_or(self.input);
        self.output = n(&u["output_tokens"])
            .or(n(&u["completion_tokens"]))
            .unwrap_or(self.output);
        self.thinking = n(&u["output_tokens_details"]["reasoning_tokens"])
            .or(n(&u["completion_tokens_details"]["reasoning_tokens"]))
            .or(n(&u["output_tokens_details"]["thinking_tokens"]))
            .unwrap_or(self.thinking);
    }
}

#[derive(Default, Debug)]
pub(crate) struct Reply {
    pub(crate) text: String,
    pub(crate) thinking: String,
    pub(crate) usage: Usage,
    /// The provider refused the effort setting, so the model ran on its default.
    pub(crate) plain: bool,
    pub(crate) reported: String,
    pub(crate) first_ms: u64,
    // Chat usage may follow finish_reason but precede [DONE].
    pub(crate) finished_choice: bool,
    pub(crate) done: bool,
    pub(crate) api: Option<Api>,
    pub(crate) finish: String,
    pub(crate) problem: Option<&'static str>,
    pub(crate) fingerprint: String,
    pub(crate) foreign_fields: Vec<String>,
}

impl Reply {
    pub(crate) fn observe_headers(&mut self, headers: &reqwest::header::HeaderMap) {
        for name in ["openai-model", "x-model"] {
            for value in headers.get_all(name) {
                if let Ok(id) = value.to_str() {
                    self.observe_id(id);
                }
            }
        }
    }

    pub(crate) fn observe_id(&mut self, id: &str) {
        let id = id.trim();
        if id.is_empty() {
            return;
        }
        if id.len() > 256 || id.chars().any(char::is_control) {
            self.problem = Some("The provider sent an invalid model ID.");
        } else if self.reported.is_empty() || matches_id(&self.reported, id) {
            self.reported = id.to_string();
        } else if !matches_id(id, &self.reported) {
            self.problem = Some("The provider reported conflicting model IDs in one reply.");
        }
    }

    fn observe(&mut self, api: Api, v: &Value) {
        // A translator may preserve foreign metadata. Keep field names for
        // inspection without counting them as evidence of a model change.
        for (owner, field) in [
            (Api::Chat, "choices"),
            (Api::Responses, "output"),
            (Api::Messages, "stop_reason"),
            (Api::Gemini, "candidates"),
            (Api::Gemini, "usageMetadata"),
        ] {
            if api != owner
                && (!v[field].is_null()
                    || !v["response"][field].is_null()
                    || !v["message"][field].is_null())
                && !self.foreign_fields.iter().any(|key| key == field)
            {
                self.foreign_fields.push(field.into());
            }
        }
        for model in [
            &v["model"],
            &v["modelVersion"],
            &v["response"]["model"],
            &v["message"]["model"],
        ] {
            if let Some(id) = model.as_str() {
                self.observe_id(id);
            }
        }
        if let Some(fp) = v["system_fingerprint"].as_str() {
            self.fingerprint = fp.chars().take(128).collect();
        }
        self.usage.read(&v["usage"]);
        self.usage.read(&v["response"]["usage"]);
        self.usage.read(&v["message"]["usage"]);
        let kind = v["type"].as_str().unwrap_or_default();
        let finish = match api {
            Api::Chat => v["choices"][0]["finish_reason"].as_str(),
            Api::Messages => v["stop_reason"]
                .as_str()
                .or_else(|| v["delta"]["stop_reason"].as_str()),
            Api::Gemini => v["candidates"][0]["finishReason"].as_str(),
            Api::Responses => v["response"]["status"]
                .as_str()
                .or_else(|| v["status"].as_str()),
        };
        if let Some(reason) = finish {
            self.finish = reason.chars().take(48).collect();
        }
        if kind == "response.incomplete"
            || matches!(
                finish,
                Some(
                    "length"
                        | "max_tokens"
                        | "MAX_TOKENS"
                        | "incomplete"
                        | "model_context_window_exceeded"
                )
            )
        {
            self.problem = Some("The provider marked the answer incomplete.");
        }
        let choice = &v["choices"][0];
        if matches!(finish, Some("refusal" | "content_filter"))
            || kind.starts_with("response.refusal.")
            || v["promptFeedback"]["blockReason"].is_string()
            || (api == Api::Gemini
                && finish.is_some_and(|reason| !matches!(reason, "STOP" | "MAX_TOKENS")))
            || [&choice["message"], &choice["delta"]]
                .iter()
                .any(|m| m["refusal"].as_str().is_some_and(|s| !s.is_empty()))
            || [&v["part"], &v["content_block"]]
                .iter()
                .any(|part| part["type"] == "refusal")
        {
            self.problem = Some("The provider refused or filtered the answer.");
        }
    }

    pub(crate) fn validate(&self, stream: bool) -> Result<(), &'static str> {
        if let Some(reason) = self.problem {
            return Err(reason);
        }
        if stream && !self.done && !self.finished_choice {
            return Err("The provider stream stopped before completion.");
        }
        if self.text.trim().is_empty() {
            return Err("The provider returned no visible text.");
        }
        Ok(())
    }
}

fn message_text(message: &Value, out: &mut Reply, kind: &str) -> String {
    if message["role"]
        .as_str()
        .is_some_and(|role| role != "assistant")
    {
        return String::new();
    }
    let mut text = String::new();
    for part in message["content"].as_array().into_iter().flatten() {
        if part["type"] == "refusal" {
            out.problem = Some("The provider refused the answer.");
        } else if part["type"] == kind || part["type"].is_null() {
            text.push_str(part["text"].as_str().unwrap_or_default());
        }
    }
    text
}

fn response_text(v: &Value, out: &mut Reply) -> String {
    let mut text = String::new();
    for item in v["output"].as_array().into_iter().flatten() {
        if item["type"] == "message" {
            if item["status"] == "incomplete" {
                out.problem = Some("The output message was incomplete.");
            }
            text.push_str(&message_text(item, out, "output_text"));
        }
    }
    if text.is_empty() {
        text.push_str(v["output_text"].as_str().unwrap_or_default());
    }
    text
}

pub(crate) fn whole(api: Api, v: &Value, out: &mut Reply) -> Result<(), String> {
    if crate::proxy::streams::failed(v) {
        return Err("The provider reported a failure.".into());
    }
    out.observe(api, v);
    match api {
        Api::Gemini => gemini_piece(v, out),
        Api::Responses => {
            if v["status"].as_str().is_some_and(|s| s != "completed") {
                return Err("The provider did not complete the response.".into());
            }
            out.text = response_text(v, out);
        }
        Api::Chat => {
            let m = &v["choices"][0]["message"];
            if m["role"].as_str().is_none_or(|r| r == "assistant") {
                out.text = m["content"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| message_text(m, out, "text"));
                out.thinking = m["reasoning_content"].as_str().unwrap_or_default().into();
            }
        }
        Api::Messages => out.text = message_text(v, out, "text"),
    }
    Ok(())
}

fn gemini_piece(v: &Value, out: &mut Reply) {
    if v["candidates"][0]["content"]["role"]
        .as_str()
        .is_some_and(|role| role != "model")
    {
        return;
    }
    let first = &v["candidates"][0];
    for part in first["content"]["parts"].as_array().into_iter().flatten() {
        if let Some(text) = part["text"].as_str() {
            if part["thought"] == true {
                out.thinking.push_str(text);
            } else {
                out.text.push_str(text);
            }
        }
    }
    let usage = &v["usageMetadata"];
    let tokens = |k: &str| usage[k].as_u64().unwrap_or(0);
    out.usage.input = out.usage.input.max(tokens("promptTokenCount"));
    out.usage.output = out.usage.output.max(tokens("candidatesTokenCount"));
    out.usage.thinking = out.usage.thinking.max(tokens("thoughtsTokenCount"));
    out.done |= first["finishReason"].is_string();
}

/// Reads one stream event into the reply.
pub(crate) fn event(api: Api, data: &str, out: &mut Reply) -> Result<(), String> {
    if data == "[DONE]" {
        out.done |= api == Api::Chat;
        return Ok(());
    }
    let v: Value = serde_json::from_str(data).map_err(|_| "Malformed provider event.")?;
    if crate::proxy::streams::failed(&v) {
        return Err("The provider reported a failure.".into());
    }
    out.observe(api, &v);
    match api {
        Api::Gemini => gemini_piece(&v, out),
        Api::Responses => match v["type"].as_str().unwrap_or_default() {
            "response.output_text.delta" => {
                out.text.push_str(v["delta"].as_str().unwrap_or_default())
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => out
                .thinking
                .push_str(v["delta"].as_str().unwrap_or_default()),
            "response.reasoning_summary_part.added" if !out.thinking.is_empty() => {
                out.thinking.push_str("\n\n")
            }
            "response.completed" | "response.done" | "response.incomplete" => {
                let full = response_text(&v["response"], out);
                if !full.is_empty() {
                    out.text = full;
                }
                if v["response"]["status"]
                    .as_str()
                    .is_some_and(|s| s != "completed")
                {
                    out.problem = Some("The provider did not complete the response.");
                }
                out.done = true;
            }
            _ => {}
        },
        Api::Chat => {
            let choice = &v["choices"][0];
            if choice["index"].as_u64().is_some_and(|i| i != 0) {
                return Ok(());
            }
            out.finished_choice |= choice["finish_reason"].is_string();
            let delta = &v["choices"][0]["delta"];
            if delta["role"].as_str().is_some_and(|r| r != "assistant") {
                out.problem = Some("The provider returned a non-assistant message.");
            }
            out.text
                .push_str(delta["content"].as_str().unwrap_or_default());
            out.thinking.push_str(
                delta["reasoning_content"]
                    .as_str()
                    .or(delta["reasoning"].as_str())
                    .unwrap_or_default(),
            );
        }
        Api::Messages => {
            if v["type"] == "content_block_start" && v["content_block"]["type"] == "text" {
                out.text
                    .push_str(v["content_block"]["text"].as_str().unwrap_or_default());
            } else if v["type"] == "content_block_delta" {
                if v["delta"]["type"]
                    .as_str()
                    .is_none_or(|t| t == "text_delta")
                {
                    out.text
                        .push_str(v["delta"]["text"].as_str().unwrap_or_default());
                }
                out.thinking
                    .push_str(v["delta"]["thinking"].as_str().unwrap_or_default());
            }
            out.done |= v["type"] == "message_stop";
        }
    }
    Ok(())
}
