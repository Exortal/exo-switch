//! The client wire formats Exo Switch speaks besides OpenAI Responses.
//!
//! Decode incoming requests once here. After routing, each upstream candidate
//! either keeps the native wire or converts via Responses. Only the successful
//! candidate's translator frames the response for the original client.

pub mod anthropic;
mod chat;
pub mod gemini;
pub mod signatures;

use axum::body::{to_bytes, Body};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::StreamExt;

use crate::config::resolve_active_provider;
use crate::proxy::AppState;

// ---------------------------------------------------------------------------
// Small readers shared by the translators
// ---------------------------------------------------------------------------

/// The string `value` holds when it is not blank.
pub(crate) fn s(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// The string `value` holds, blank or not, so message text keeps its spaces.
pub(crate) fn text_of(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|t| !t.is_empty())
}

/// The whole number `value` holds.
pub(crate) fn num(value: Option<&Value>) -> Option<u64> {
    value
        .and_then(Value::as_f64)
        .filter(|f| f.is_finite() && *f >= 0.0)
        .map(|f| f as u64)
}

/// The array `value` holds, or an empty one.
pub(crate) fn arr(value: Option<&Value>) -> &[Value] {
    value
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// The `data:` payload of one SSE line.
pub(crate) fn data_of(line: &str) -> Option<&str> {
    let data = line.trim().strip_prefix("data:")?.trim();
    (!data.is_empty()).then_some(data)
}

/// One SSE frame; Gemini's streams carry no event name.
pub(crate) fn sse(event: Option<&str>, data: &Value) -> Vec<u8> {
    match event {
        Some(event) => format!("event: {event}\ndata: {data}\n\n"),
        None => format!("data: {data}\n\n"),
    }
    .into_bytes()
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// A short unique id for the ids one format has and the other lacks.
pub(crate) fn uid() -> String {
    let id = uuid::Uuid::new_v4().simple().to_string();
    id[..16].to_string()
}

/// A `data:<mime>;base64,<data>` URL, split into its parts.
pub(crate) fn split_data_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("data:")?;
    let (head, data) = rest.split_once(',')?;
    let mime = head.strip_suffix(";base64")?;
    let mime = mime.split(';').next().unwrap_or("application/octet-stream");
    (!mime.is_empty() && !data.is_empty()).then_some((mime, data))
}

// ---------------------------------------------------------------------------
// The way in
// ---------------------------------------------------------------------------

/// A request in a format other than Responses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inbound {
    Chat,
    /// Anthropic's `POST …/v1/messages`, which Claude Code sends.
    Messages,
    /// Gemini's `generateContent`. `sse` says whether the client asked for
    /// SSE frames rather than a JSON array of chunks.
    Gemini {
        call: gemini::GeminiCall,
        sse: bool,
    },
}

impl Inbound {
    /// Translate after choosing the actual upstream, never before resolving
    /// a route, selecting a backup, or applying privacy protection.
    pub(crate) fn to_responses(&self, body: &Bytes, model: &str) -> Option<Bytes> {
        match self {
            Self::Chat => chat::to_responses(body),
            Self::Messages => anthropic::to_responses(body),
            Self::Gemini { call, .. } => gemini::to_responses(body, model, call.stream),
        }
    }
}

/// Anthropic's `POST …/v1/messages`, with or without the version in front.
fn is_messages(path: &str) -> bool {
    matches!(path, "messages" | "v1/messages")
}

/// Anthropic's `POST …/v1/messages/count_tokens`.
fn is_messages_count(path: &str) -> bool {
    matches!(path, "messages/count_tokens" | "v1/messages/count_tokens")
}

/// Which format a request is in, if it is not Responses.
pub fn inbound(path: &str, method: &Method, query: Option<&str>) -> Option<Inbound> {
    if method != Method::POST {
        return None;
    }
    let path = path.trim_matches('/');
    if matches!(path, "chat/completions" | "v1/chat/completions") {
        return Some(Inbound::Chat);
    }
    if is_messages(path) {
        return Some(Inbound::Messages);
    }
    let call = gemini::parse_call(path)?;
    let sse = query.is_some_and(|q| {
        q.split('&')
            .any(|pair| pair.eq_ignore_ascii_case("alt=sse"))
    });
    Some(Inbound::Gemini { call, sse })
}

/// A message an error body carries, whatever shape it was written in.
fn error_message(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let text = text.trim();
    if text.is_empty() {
        return "The provider returned an empty error.".to_string();
    }
    if let Ok(v) = serde_json::from_str::<Value>(text) {
        let message = ["/error/message", "/error", "/detail", "/error/status"]
            .iter()
            .find_map(|pointer| s(v.pointer(pointer)));
        return message
            .unwrap_or("The provider returned an empty error.")
            .to_string();
    }
    const KEEP: usize = 600;
    if text.chars().count() > KEEP {
        let cut: String = text.chars().take(KEEP).collect();
        format!("{}…", cut)
    } else {
        text.to_string()
    }
}

/// An error in the client's own shape, so its SDK can read it.
fn error_response(inbound: &Inbound, status: u16, message: String) -> Response {
    let body = match inbound {
        Inbound::Chat => json!({"error":{"message":message,"type":"proxy_error","code":status}}),
        Inbound::Messages => anthropic::error(status, &message),
        Inbound::Gemini { .. } => {
            let name = match status {
                400 => "INVALID_ARGUMENT",
                401 => "UNAUTHENTICATED",
                403 => "PERMISSION_DENIED",
                404 => "NOT_FOUND",
                413 => "FAILED_PRECONDITION",
                429 => "RESOURCE_EXHAUSTED",
                501 | 505 => "NOT_IMPLEMENTED",
                508 | 511 => "PERMISSION_DENIED",
                _ if status >= 500 => "UNAVAILABLE",
                _ => "INTERNAL",
            };
            json!({ "error": { "code": status, "message": message, "status": name, "details": [] } })
        }
    };
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        )],
        Bytes::from(body.to_string()),
    )
        .into_response()
}

/// Gemini's model listing: models are named by resource, and each says what
/// can be done with it.
fn model_listing(models: &[String]) -> Value {
    json!({
        "models": models
            .iter()
            .map(|m| json!({
                "name": format!("models/{}", gemini::bare_model(m)),
                "displayName": gemini::bare_model(m),
                "supportedGenerationMethods": ["generateContent", "streamGenerateContent"]
            }))
            .collect::<Vec<_>>()
    })
}

/// The listing for the active provider, from the catalog Exo Switch scanned.
fn model_list(state: &AppState, explicit_pid: Option<&str>) -> Response {
    let cfg = state.config_snapshot();
    let mut models: Vec<String> = resolve_active_provider(&cfg, explicit_pid)
        .and_then(|(pid, _, _)| {
            state
                .probe_states
                .lock()
                .ok()
                .and_then(|states| states.get(&pid).map(|p| p.models.clone()))
        })
        .unwrap_or_default();
    models.retain(|m| !crate::anti_luna::blocked(m, &cfg.blocked_models));
    (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        )],
        Bytes::from(model_listing(&models).to_string()),
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// The way back out
// ---------------------------------------------------------------------------

/// Whatever turns SSE lines into another format's bytes, one line at a time.
pub(crate) trait LineTranslator {
    fn push_line(&mut self, line: &str) -> Vec<u8>;
    fn finish(&mut self) -> Vec<u8>;
}

impl LineTranslator for anthropic::ToAnthropic {
    fn push_line(&mut self, line: &str) -> Vec<u8> {
        anthropic::ToAnthropic::push_line(self, line)
    }
    fn finish(&mut self) -> Vec<u8> {
        anthropic::ToAnthropic::finish(self)
    }
}

impl LineTranslator for gemini::ToGemini {
    fn push_line(&mut self, line: &str) -> Vec<u8> {
        gemini::ToGemini::push_line(self, line)
    }
    fn finish(&mut self) -> Vec<u8> {
        gemini::ToGemini::finish(self)
    }
}

impl LineTranslator for gemini::FromGemini {
    fn push_line(&mut self, line: &str) -> Vec<u8> {
        gemini::FromGemini::push_line(self, line)
    }
    fn finish(&mut self) -> Vec<u8> {
        gemini::FromGemini::finish(self)
    }
}

/// The translator that answers in the client's format.
fn translator(inbound: &Inbound) -> Box<dyn LineTranslator + Send> {
    match inbound {
        Inbound::Chat => Box::new(chat::Stream::default()),
        Inbound::Messages => Box::new(anthropic::ToAnthropic::new()),
        Inbound::Gemini { sse, .. } => Box::new(gemini::ToGemini::new(*sse)),
    }
}

async fn emit(tx: &mpsc::Sender<Result<Bytes, std::io::Error>>, bytes: Vec<u8>) -> bool {
    !bytes.is_empty() && tx.send(Ok(Bytes::from(bytes))).await.is_err()
}

pub(crate) const MAX_SSE_LINE: usize = 16 << 20;

// A few servers put the failure only in the event name, or send a bare
// error envelope. Never let a trailing [DONE] turn that into a normal stop.
fn response_line(
    translator: &mut dyn LineTranslator,
    error_event: &mut bool,
    line: &str,
) -> Vec<u8> {
    if crate::proxy::streams::failure_event(line) {
        *error_event = true;
        return Vec::new();
    }
    if let Some(data) = data_of(line) {
        let tagged = std::mem::take(error_event);
        if tagged
            || ["error", "failed", "cancelled", "response.done"]
                .iter()
                .any(|s| data.contains(s))
        {
            let mut value: Value = serde_json::from_str(data).unwrap_or_default();
            if (value["type"] == "error" && !value["error"].is_null())
                || (value["type"] == "response.failed" && !value["response"]["error"].is_null())
            {
                return translator.push_line(line);
            }
            if tagged || crate::proxy::streams::failed(&value) {
                let message = value
                    .pointer("/response/error/message")
                    .or_else(|| value.pointer("/error/message"))
                    .or_else(|| value.get("message"))
                    .or_else(|| value.get("error"))
                    .and_then(Value::as_str)
                    .unwrap_or("The upstream response failed.");
                let failed =
                    json!({"type":"response.failed","response":{"error":{"message":message}}});
                return translator.push_line(&format!("data: {failed}"));
            }
            if value["type"] == "response.done" {
                value["type"] = json!("response.completed");
                return translator.push_line(&format!("data: {value}"));
            }
        }
    }
    translator.push_line(line)
}

/// A Responses event stream re-framed for the client, line by line as it
/// arrives, so a long answer still streams.
fn reframe(body: Body, inbound: Inbound) -> Body {
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);
    tokio::spawn(async move {
        let mut stream = body.into_data_stream();
        let mut translator = translator(&inbound);
        let mut carry = Vec::new();
        let mut error_event = false;
        while let Some(chunk) = tokio::select! {
            _ = tx.closed() => return,
            next = stream.next() => next,
        } {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(e) => {
                    let _ = tx.send(Err(std::io::Error::other(e))).await;
                    return;
                }
            };
            for part in chunk.split_inclusive(|b| *b == b'\n') {
                if carry.len() + part.len() > MAX_SSE_LINE {
                    let _ = tx
                        .send(Err(std::io::Error::other("oversized upstream SSE line")))
                        .await;
                    return;
                }
                carry.extend_from_slice(part);
                if part.ends_with(b"\n") {
                    if emit(
                        &tx,
                        response_line(
                            &mut *translator,
                            &mut error_event,
                            &String::from_utf8_lossy(&carry),
                        ),
                    )
                    .await
                    {
                        return;
                    }
                    carry.clear();
                }
            }
        }
        if !carry.is_empty()
            && emit(
                &tx,
                response_line(
                    &mut *translator,
                    &mut error_event,
                    &String::from_utf8_lossy(&carry),
                ),
            )
            .await
        {
            return;
        }
        if error_event {
            let _ = emit(
                &tx,
                response_line(&mut *translator, &mut error_event, "data: {}"),
            )
            .await;
        } else {
            let _ = emit(&tx, translator.finish()).await;
        }
    });
    Body::from_stream(ReceiverStream::new(rx))
}

/// A Responses answer, as the client that asked for it expects to read it.
pub(crate) async fn answer(inner: Response, inbound: &Inbound) -> Response {
    let (parts, body) = inner.into_parts();
    let status = parts.status.as_u16();
    let streaming = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.contains("text/event-stream"));
    let content_type = match inbound {
        Inbound::Gemini { sse: false, .. } => "application/json",
        _ => "text/event-stream",
    };
    if status != 200 {
        let body = to_bytes(body, 64 * 1024 * 1024).await.unwrap_or_default();
        return error_response(inbound, status, error_message(&body));
    }
    if streaming {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, content_type)
            .header(header::CACHE_CONTROL, "no-cache")
            .body(reframe(body, inbound.clone()))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }
    let bytes = to_bytes(body, 64 * 1024 * 1024).await.unwrap_or_default();
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return error_response(
            inbound,
            502,
            "The provider's answer could not be read.".to_string(),
        );
    };
    let value = match inbound {
        Inbound::Chat => chat::from_response(&value),
        Inbound::Messages => anthropic::from_responses_json(&value),
        Inbound::Gemini { .. } => gemini::answer_from_responses(&value),
    };
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        Bytes::from(value.to_string()),
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// The gateway
// ---------------------------------------------------------------------------

#[derive(serde::Deserialize)]
struct ModelOnly {
    model: Option<String>,
}

/// Preserve native extensions (signed thoughts, content blocks, parallel calls).
/// Only use a cross-format adapter when the target has another wire format.
pub fn native_path(path: &str, e: &crate::config::ProviderEntry) -> bool {
    let auto = e.protocol == "auto";
    let host = crate::config::extract_host(&e.base_url).to_ascii_lowercase();
    let gem = e.protocol == "gemini" || (auto && gemini::is_gemini_endpoint(&e.base_url));
    let anth = e.protocol == "anthropic"
        || (auto && (host == "api.anthropic.com" || host.contains("routixai")));
    let normalized = path
        .trim_matches('/')
        .strip_prefix("v1/")
        .unwrap_or(path.trim_matches('/'));
    match normalized {
        "messages" | "messages/count_tokens" => anth,
        "chat/completions" => {
            e.protocol == "chat_completions"
                || (auto && (host == "api.deepseek.com" || gemini::is_openai_compat(&e.base_url)))
        }
        _ => gem,
    }
}

/// In automatic strict mode, keep the client's wire format even for a relay
/// with an unknown host. Selecting an explicit upstream protocol opts into that adapter.
pub fn passthrough_path(path: &str, e: &crate::config::ProviderEntry) -> bool {
    (e.protocol == "auto" && e.stealth_mode) || native_path(path, e)
}

/// The proxy's front door for everything that is not a Responses request.
///
/// A request in another format is translated into Responses, which is what
/// the proxy works in, and its answer is translated back. Anything else goes
/// straight through.
/// Claude Code asks for `/v1/models?limit=1000`; Codex sends its version instead.
fn is_claude_model_request(path: &str, query: &str, headers: &HeaderMap) -> bool {
    path.trim_start_matches("v1/") == "models"
        && (headers.contains_key("anthropic-version")
            || (query.contains("limit=") && !query.contains("client_version=")))
}

pub fn unknown_provider() -> Response {
    (StatusCode::NOT_FOUND, axum::Json(json!({"error":{"message":"The requested Exo Switch provider no longer exists. Rewire the app to select a destination.","type":"unknown_provider"}}))).into_response()
}

pub async fn serve(
    state: Arc<AppState>,
    explicit_pid: Option<String>,
    mut subpath: String,
    method: Method,
    uri: Uri,
    mut headers: HeaderMap,
    mut body: Bytes,
) -> Response {
    // Reject a stale path before the model list, protocol selection, watcher or plugins
    // can supply a different provider. Qualified picks still require a listed destination.
    if explicit_pid
        .as_deref()
        .is_some_and(|pid| !state.config_snapshot().providers.contains_key(pid))
    {
        return unknown_provider();
    }
    // Codex CLI/Desktop sends `Content-Encoding: zstd` (and other SDKs send gzip/deflate/br).
    // Decode inbound compressed JSON once at the entry boundary so Privacy Guard, live metering,
    // streaming detection, Anti-Luna, Model Upgrader, Silent Compaction, and bridges all inspect
    // real JSON rather than failing silently on raw compressed bytes.
    if method == Method::POST
        && !body.is_empty()
        && headers.contains_key(axum::http::header::CONTENT_ENCODING)
    {
        if let Some(decoded) = crate::session_filter::decode_inbound_body(&headers, &body) {
            body = decoded;
            headers.remove(axum::http::header::CONTENT_ENCODING);
            headers.remove(axum::http::header::CONTENT_LENGTH);
        } else if headers
            .get_all(axum::http::header::CONTENT_ENCODING)
            .iter()
            .any(|v| {
                !v.to_str().is_ok_and(|s| {
                    s.split(',')
                        .all(|part| part.trim().eq_ignore_ascii_case("identity"))
                })
            })
        {
            return (
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                axum::Json(
                    json!({"error":{"message":"Cannot safely decode the compressed request."}}),
                ),
            )
                .into_response();
        }
    }
    let path = subpath.trim_matches('/').to_string();
    let query = uri.query().map(str::to_string).unwrap_or_default();

    let cfg = state.config_snapshot();
    let is_google_list =
        method == Method::GET && uri.path().contains("/v1beta/") && gemini::is_model_list(&path);
    let incoming = inbound(&path, &method, Some(&query));
    let count =
        method == Method::POST && (is_messages_count(&path) || gemini::is_count_tokens(&path));
    // A stand-in or qualified ID can arrive in JSON or in a Gemini URL.
    // Never rewrite the body of a path-addressed call to select its route.
    let mut count_model = None;
    if method == Method::POST {
        let resource = gemini::model_action(&path);
        let mut sent = match resource {
            Some((model, _)) => Some(model.to_owned()),
            None => serde_json::from_slice::<ModelOnly>(&body)
                .ok()
                .and_then(|v| v.model),
        };
        match sent.as_deref().map(crate::proxy::combined_model_id) {
            Some(Ok(Some(id))) if sent.as_deref() != Some(id.as_str()) => {
                if let Some((_, action)) = resource {
                    subpath = format!("models/{id}:{action}");
                } else {
                    body = crate::proxy::rewrite_request_model(&body, &id);
                }
                sent = Some(id);
            }
            Some(Err(())) => {
                let message = crate::aggregation::unavailable(sent.as_deref().unwrap_or_default());
                return error_response(
                    incoming.as_ref().unwrap_or(&Inbound::Messages),
                    400,
                    message,
                );
            }
            _ => {}
        }
        if count {
            count_model = sent;
        }
    }
    if method == Method::GET && is_claude_model_request(&path, &query, &headers) {
        let ids = crate::app_settings::models("claude");
        if !ids.is_empty() {
            return axum::Json(crate::aggregation::claude_model_list(&cfg, &ids)).into_response();
        }
    }
    if is_google_list || count {
        let selected = count_model
            .as_deref()
            .and_then(crate::aggregation::parse)
            .map(|(pid, _)| pid.to_owned())
            .or_else(|| explicit_pid.clone());
        let native = resolve_active_provider(&cfg, selected.as_deref())
            .is_some_and(|(_, e, _)| passthrough_path(&path, e));
        if is_google_list && explicit_pid.is_none() && !cfg.aggregated_models.is_empty() {
            let ids = crate::aggregation::selected(&cfg)
                .cloned()
                .collect::<Vec<_>>();
            return axum::Json(model_listing(&ids)).into_response();
        }
        if !native {
            if is_google_list {
                return model_list(&state, selected.as_deref());
            }
            // Never substitute a byte estimate for the native tokenizer.
            return (StatusCode::NOT_IMPLEMENTED, axum::Json(json!({"error":{"message":"Token counts require a provider using the matching native protocol."}}))).into_response();
        }
    }
    crate::live::forward(state, explicit_pid, subpath, method, uri, headers, body).await
}

/// Fixtures and readers the translators' tests share.
#[cfg(test)]
pub(crate) mod testkit {
    use super::*;
    use crate::features::ChatToResponsesSse;

    /// The Responses events the proxy produces when a provider answered in
    /// Chat Completions with text and a tool call: the shape every client
    /// translator reads. A synthesized stream announces nothing and names the
    /// call only in `response.completed`.
    pub fn responses_lines_from_chat() -> Vec<String> {
        let chat = [
            r#"data: {"id":"c1","model":"relay-model","choices":[{"delta":{"content":"Hel"}}]}"#,
            r#"data: {"id":"c1","choices":[{"delta":{"content":"lo"}}]}"#,
            r#"data: {"id":"c1","choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_a","function":{"name":"lookup","arguments":"{\"q\":"}}]}}]}"#,
            r#"data: {"id":"c1","choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"x\"}"}}]}}],"usage":{"prompt_tokens":11,"completion_tokens":5}}"#,
            "data: [DONE]",
        ];
        let mut conv = ChatToResponsesSse::new("requested");
        let mut lines = Vec::new();
        for line in chat {
            let out = conv.push_line(line);
            lines.extend(
                String::from_utf8(out)
                    .unwrap()
                    .lines()
                    .map(str::to_string)
                    .filter(|l| !l.trim().is_empty()),
            );
        }
        lines
    }

    /// A Responses stream as OpenAI itself sends one: every item announced,
    /// with a function call's arguments streamed after its `output_item.added`.
    pub fn responses_lines_from_openai() -> Vec<String> {
        [
            json!({"type":"response.created","response":{"id":"resp_1","model":"gpt-x","status":"in_progress","output":[]}}),
            json!({"type":"response.output_item.added","output_index":0,"item":{"type":"message","id":"msg_1","role":"assistant","content":[]}}),
            json!({"type":"response.content_part.added","item_id":"msg_1","output_index":0,"content_index":0,"part":{"type":"output_text","text":""}}),
            json!({"type":"response.output_text.delta","item_id":"msg_1","output_index":0,"content_index":0,"delta":"Hel"}),
            json!({"type":"response.output_text.delta","item_id":"msg_1","output_index":0,"content_index":0,"delta":"lo"}),
            json!({"type":"response.output_text.done","item_id":"msg_1","output_index":0,"content_index":0,"text":"Hello"}),
            json!({"type":"response.output_item.done","output_index":0,"item":{"type":"message","id":"msg_1","role":"assistant","content":[{"type":"output_text","text":"Hello"}]}}),
            json!({"type":"response.output_item.added","output_index":1,"item":{"type":"function_call","id":"fc_call_a","call_id":"call_a","name":"lookup","arguments":""}}),
            json!({"type":"response.function_call_arguments.delta","item_id":"fc_call_a","output_index":1,"delta":"{\"q\":"}),
            json!({"type":"response.function_call_arguments.delta","item_id":"fc_call_a","output_index":1,"delta":"\"x\"}"}),
            json!({"type":"response.function_call_arguments.done","item_id":"fc_call_a","output_index":1,"arguments":"{\"q\":\"x\"}"}),
            json!({"type":"response.output_item.done","output_index":1,"item":{"type":"function_call","id":"fc_call_a","call_id":"call_a","name":"lookup","arguments":"{\"q\":\"x\"}"}}),
            json!({"type":"response.completed","response":{"id":"resp_1","model":"gpt-x","status":"completed","output":[
                {"type":"message","id":"msg_1","role":"assistant","content":[{"type":"output_text","text":"Hello"}]},
                {"type":"function_call","id":"fc_call_a","call_id":"call_a","name":"lookup","arguments":"{\"q\":\"x\"}"}
            ],"usage":{"input_tokens":11,"output_tokens":5,"input_tokens_details":{"cached_tokens":3}}}}),
        ]
        .iter()
        .map(|event| format!("event: {}\ndata: {event}", event["type"].as_str().unwrap_or("")))
        .chain([ "data: [DONE]".to_string() ])
        .collect()
    }

    /// What a translator wrote, as `(event, data)` pairs.
    pub fn events(wire: &str) -> Vec<(String, Value)> {
        wire.split("\n\n")
            .filter(|frame| !frame.trim().is_empty())
            .filter_map(|frame| {
                if frame.trim() == "data: [DONE]" {
                    return None;
                }
                let event = frame
                    .lines()
                    .find_map(|l| l.strip_prefix("event:"))
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let data = frame
                    .lines()
                    .find_map(|l| l.strip_prefix("data:"))
                    .unwrap_or("");
                Some((
                    event,
                    serde_json::from_str(data.trim()).expect("frame data parses"),
                ))
            })
            .collect()
    }

    /// The chunks of a Gemini SSE stream.
    pub fn gemini_frames(wire: &str) -> Vec<Value> {
        events(wire).into_iter().map(|(_, data)| data).collect()
    }

    /// Runs SSE lines through a translator and returns what it wrote.
    pub fn run(translator: &mut impl LineTranslator, lines: &[String]) -> String {
        let mut wire = String::new();
        for line in lines.iter().flat_map(|line| line.lines()) {
            wire.push_str(&String::from_utf8_lossy(&translator.push_line(line)));
        }
        wire.push_str(&String::from_utf8_lossy(&translator.finish()));
        wire
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::testkit;

    fn post() -> Method {
        Method::POST
    }

    fn gemini(model: &str, stream: bool, sse: bool) -> Option<Inbound> {
        Some(Inbound::Gemini {
            call: gemini::GeminiCall {
                model: model.into(),
                stream,
            },
            sse,
        })
    }

    #[test]
    fn foreign_requests_are_told_apart_from_the_proxys_own() {
        assert_eq!(
            inbound("v1/messages", &post(), None),
            Some(Inbound::Messages)
        );
        assert_eq!(
            inbound("/messages/", &post(), None),
            Some(Inbound::Messages)
        );
        assert_eq!(
            inbound("messages", &Method::GET, None),
            None,
            "only a call is translated"
        );

        assert_eq!(
            inbound(
                "v1beta/models/gemini-2.5-pro:streamGenerateContent",
                &post(),
                Some("alt=sse")
            ),
            gemini("gemini-2.5-pro", true, true)
        );
        assert_eq!(
            inbound("models/gemini-2.5-pro:generateContent", &post(), None),
            gemini("gemini-2.5-pro", false, false)
        );
        assert_eq!(
            inbound(
                "v1/models/gemini-2.5-pro:streamGenerateContent",
                &post(),
                Some("key=x&ALT=SSE")
            ),
            gemini("gemini-2.5-pro", true, true)
        );

        // Responses and Chat Completions are what the proxy speaks itself.
        assert_eq!(inbound("responses", &post(), None), None);
        assert_eq!(
            inbound("chat/completions", &post(), None),
            Some(Inbound::Chat)
        );
        assert_eq!(inbound("v1beta/models", &post(), None), None);
        assert_eq!(inbound("v1/responses", &post(), None), None);
    }

    #[tokio::test]
    async fn cancelled_responses_never_become_successful_stops_in_another_format() {
        for inbound in [
            Inbound::Chat,
            Inbound::Messages,
            gemini("m", true, true).unwrap(),
            gemini("m", true, false).unwrap(),
        ] {
            for source in [
                "event: error\ndata: {\"message\":\"failed\"}\n\ndata: [DONE]\n",
                "data: {\"type\":\"response.cancelled\"}\n\ndata: [DONE]\n",
                "data: {\"error\":{\"message\":\"failure\"}}\n\ndata: [DONE]\n",
                "event: response.failed",
            ] {
                let body = reframe(Body::from(source), inbound.clone());
                let out = to_bytes(body, 1 << 16).await.unwrap();
                let text = std::str::from_utf8(&out).unwrap();
                assert!(text.contains("\"error\""), "{text}");
                assert!(
                    !text.contains("message_stop") && !text.contains("finishReason"),
                    "{text}"
                );
                if matches!(inbound, Inbound::Gemini { sse: false, .. }) {
                    assert!(serde_json::from_slice::<Value>(&out).unwrap()[0]["error"].is_object());
                }
            }
        }
    }

    #[tokio::test]
    async fn dropping_an_idle_translated_answer_closes_the_source() {
        let (source, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(1);
        let body = Body::from_stream(ReceiverStream::new(rx));
        drop(reframe(body, Inbound::Messages));
        tokio::time::timeout(std::time::Duration::from_secs(1), source.closed())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn errors_are_written_in_the_clients_own_shape() {
        let response = error_response(&Inbound::Messages, 429, "slow down".to_string());
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 1 << 16).await.unwrap())
                .unwrap();
        assert_eq!(
            body,
            json!({ "type": "error", "error": { "type": "rate_limit_error", "message": "slow down" } })
        );

        let response = error_response(
            &gemini("m", false, false).unwrap(),
            404,
            "no route".to_string(),
        );
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 1 << 16).await.unwrap())
                .unwrap();
        assert_eq!(
            body,
            json!({ "error": { "code": 404, "message": "no route", "status": "NOT_FOUND", "details": [] } })
        );
        for (status, name) in [
            (400, "INVALID_ARGUMENT"),
            (401, "UNAUTHENTICATED"),
            (403, "PERMISSION_DENIED"),
            (429, "RESOURCE_EXHAUSTED"),
            (500, "UNAVAILABLE"),
            (503, "UNAVAILABLE"),
            (418, "INTERNAL"),
        ] {
            let response = error_response(&Inbound::Messages, status, "x".to_string());
            assert_eq!(response.status().as_u16(), status, "{name}");
        }
    }

    #[test]
    fn error_messages_are_read_whatever_shape_they_come_in() {
        assert_eq!(error_message(br#"{"error":{"message":"bad"}}"#), "bad");
        assert_eq!(error_message(br#"{"error":"plain"}"#), "plain");
        assert_eq!(error_message(br#"{"detail":"nope"}"#), "nope");
        assert_eq!(
            error_message(br#"{"error":{"status":"RESOURCE_EXHAUSTED"}}"#),
            "RESOURCE_EXHAUSTED"
        );
        assert_eq!(error_message(b"upstream sent html"), "upstream sent html");
        assert_eq!(error_message(b""), "The provider returned an empty error.");
        let long = "x".repeat(2000);
        let cut = error_message(long.as_bytes());
        assert_eq!(cut.chars().count(), 601);
        assert!(cut.ends_with('…'));
    }

    async fn answered(inbound: &Inbound, responses: &Value) -> Value {
        let inner = (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            Bytes::from(responses.to_string()),
        )
            .into_response();
        let bytes = to_bytes(answer(inner, inbound).await.into_body(), 1 << 16)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn a_responses_answer_is_answered_in_both_formats() {
        let responses = json!({
            "id": "resp_1", "object": "response", "status": "completed", "model": "gpt-x",
            "output": [
                { "type": "message", "id": "msg_1", "role": "assistant",
                  "content": [{ "type": "output_text", "text": "Hello", "annotations": [] }] },
                { "type": "function_call", "id": "fc_c1", "call_id": "c1", "name": "lookup", "arguments": "{\"q\":\"x\"}" }
            ],
            "usage": { "input_tokens": 3, "output_tokens": 2 }
        });
        let messages = answered(&Inbound::Messages, &responses).await;
        assert_eq!(messages["type"], "message");
        assert_eq!(messages["stop_reason"], "tool_use");
        let frames = answered(&gemini("m", false, false).unwrap(), &responses).await;
        assert_eq!(frames["candidates"][0]["finishReason"], "STOP");
        assert_eq!(
            frames["candidates"][0]["content"]["parts"][1]["functionCall"]["name"],
            "lookup"
        );

        // A failure goes back in the same shape, with the provider's words.
        let inner = (
            StatusCode::BAD_REQUEST,
            [(header::CONTENT_TYPE, "application/json")],
            Bytes::from(r#"{"error":{"message":"Unknown model","type":"invalid_request_error"}}"#),
        )
            .into_response();
        let messages = answered_from(inner, &Inbound::Messages).await;
        assert_eq!(messages["error"]["type"], "invalid_request_error");
        assert_eq!(messages["error"]["message"], "Unknown model");
        let inner = (
            StatusCode::BAD_REQUEST,
            [(header::CONTENT_TYPE, "application/json")],
            Bytes::from(r#"{"error":{"message":"Unknown model"}}"#),
        )
            .into_response();
        let error = answered_from(inner, &gemini("m", false, false).unwrap()).await;
        assert_eq!(
            error["error"],
            json!({ "code": 400, "message": "Unknown model", "status": "INVALID_ARGUMENT", "details": [] })
        );
    }

    /// What `answer` makes of a Responses answer, success or not.
    async fn answered_from(inner: Response, inbound: &Inbound) -> Value {
        let bytes = to_bytes(answer(inner, inbound).await.into_body(), 1 << 16)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[test]
    fn claude_code_talks_to_a_chat_completions_provider() {
        // Claude Code -> Messages -> Responses -> the proxy's own Chat bridge.
        let request =
            anthropic::to_responses(anthropic::tests::messages_request().to_string().as_bytes())
                .unwrap();
        let chat: Value = serde_json::from_slice(
            &crate::features::responses_to_chat_completions(&request).unwrap(),
        )
        .unwrap();
        assert_eq!(
            chat["messages"][0],
            json!({ "role": "system", "content": "You are Claude Code.\n\nBe brief." })
        );
        assert_eq!(chat["stream"], true);
        assert_eq!(chat["tools"][0]["function"]["name"], "lookup");
        assert_eq!(
            chat["messages"].as_array().unwrap().len(),
            4,
            "one message per turn and item"
        );

        // The provider answers in Chat Completions: the proxy makes Responses
        // of that, and Claude Code reads Messages events.
        let mut stream = anthropic::ToAnthropic::new();
        let events = testkit::events(&testkit::run(
            &mut stream,
            &testkit::responses_lines_from_chat(),
        ));
        assert_eq!(events.last().unwrap().0, "message_stop");
        let end = events
            .iter()
            .find(|(event, _)| event == "message_delta")
            .unwrap();
        assert_eq!(end.1["delta"]["stop_reason"], "tool_use");
        assert_eq!(end.1["usage"]["output_tokens"], 5);

        // The same, not streamed.
        let chat_answer = json!({
            "id": "c1", "model": "relay-model",
            "choices": [{ "message": { "role": "assistant", "content": "Hello", "tool_calls": [
                { "id": "c1", "function": { "name": "lookup", "arguments": "{\"q\":\"x\"}" } }
            ] }, "finish_reason": "tool_calls" }],
            "usage": { "prompt_tokens": 11, "completion_tokens": 5 }
        });
        let messages = anthropic::from_responses_json(
            &crate::features::chat_json_to_responses_json(&chat_answer, "m"),
        );
        assert_eq!(messages["stop_reason"], "tool_use");
        assert_eq!(
            messages["content"][1],
            json!({ "type": "tool_use", "id": "c1", "name": "lookup", "input": { "q": "x" } })
        );
    }

    #[test]
    fn gemini_cli_on_a_gemini_provider_round_trips() {
        // Gemini CLI -> Responses -> the Gemini bridge, both ways.
        let request: Value =
            serde_json::from_str(include_str!("wire/testdata/gemini_request.json")).unwrap();
        let model = "gemini-2.5-pro";
        let responses = gemini::to_responses(request.to_string().as_bytes(), model, true).unwrap();
        let upstream: Value =
            serde_json::from_slice(&gemini::from_responses(&responses, model).unwrap()).unwrap();
        assert_eq!(
            upstream["contents"][0],
            json!({ "role": "user", "parts": [{ "text": "Book a table." }] })
        );
        assert_eq!(
            upstream["tools"][0]["functionDeclarations"][0]["name"],
            "book_table"
        );

        // Gemini answers with SSE: the bridge makes Responses of it, and the
        // client reads Gemini frames again.
        let chunks = [
            json!({ "candidates": [{ "content": { "role": "model", "parts": [{ "text": "Sure" }] }, "index": 0 }], "modelVersion": model }),
            json!({ "candidates": [{ "content": { "role": "model", "parts": [{ "text": ", booking." }, { "functionCall": { "name": "book_table", "args": { "people": 4 } } }] }, "finishReason": "STOP", "index": 0 }],
                    "usageMetadata": { "promptTokenCount": 21, "candidatesTokenCount": 7, "totalTokenCount": 28 } }),
        ];
        let lines: Vec<String> = chunks
            .iter()
            .map(|chunk| format!("data: {chunk}"))
            .collect();
        let mut bridge = gemini::FromGemini::new(model);
        let bridged = testkit::run(&mut bridge, &lines);
        let events = testkit::events(&bridged);
        assert_eq!(events.last().unwrap().0, "response.completed");

        let back: Vec<String> = bridged
            .lines()
            .map(str::to_string)
            .filter(|l| !l.trim().is_empty())
            .collect();
        let mut client = gemini::ToGemini::new(true);
        let frames = testkit::gemini_frames(&testkit::run(&mut client, &back));
        let text: String = frames
            .iter()
            .filter_map(|f| f["candidates"][0]["content"]["parts"].as_array())
            .flatten()
            .filter_map(|p| p["text"].as_str())
            .collect();
        assert_eq!(text, "Sure, booking.");
        assert_eq!(
            frames[3]["candidates"][0]["content"]["parts"][0]["functionCall"]["name"],
            "book_table"
        );
        assert_eq!(
            frames.last().unwrap()["candidates"][0]["finishReason"],
            "STOP"
        );
        assert_eq!(
            frames.last().unwrap()["usageMetadata"]["promptTokenCount"],
            21
        );
    }

    #[test]
    fn gemini_cli_on_any_other_provider_round_trips() {
        // Gemini CLI -> Responses, answered the way a Responses provider does.
        let request: Value =
            serde_json::from_str(include_str!("wire/testdata/gemini_request.json")).unwrap();
        let responses =
            gemini::to_responses(request.to_string().as_bytes(), "gpt-x", true).unwrap();
        let responses: Value = serde_json::from_slice(&responses).unwrap();
        assert_eq!(responses["model"], "gpt-x");
        let mut client = gemini::ToGemini::new(true);
        let frames = testkit::gemini_frames(&testkit::run(
            &mut client,
            &testkit::responses_lines_from_openai(),
        ));
        assert_eq!(
            frames.last().unwrap()["candidates"][0]["finishReason"],
            "STOP"
        );
        assert_eq!(
            frames[3]["candidates"][0]["content"]["parts"][0]["functionCall"]["id"],
            "call_a"
        );
    }

    #[test]
    fn strict_auto_preserves_native_inputs_and_explicit_protocols_allow_conversion() {
        let mut e: crate::config::ProviderEntry =
            serde_json::from_value(json!({"name":"relay","base_url":"https://relay.example/v1"}))
                .unwrap();
        assert!(e.stealth_mode);
        for path in [
            "messages",
            "chat/completions",
            "models/alpha:generateContent",
        ] {
            assert!(passthrough_path(path, &e));
        }
        e.protocol = "responses".into();
        assert!(!passthrough_path("messages", &e));
        e.protocol = "gemini".into();
        assert!(passthrough_path("models/alpha:generateContent", &e));
        assert!(!passthrough_path("messages", &e));
    }

    #[test]
    fn the_model_listing_is_gemini_shaped() {
        let models = vec![
            "gemini-2.5-pro".to_string(),
            "models/gemini-3-flash".to_string(),
        ];
        let listing = model_listing(&models);
        assert_eq!(
            listing,
            json!({ "models": [
                { "name": "models/gemini-2.5-pro", "displayName": "gemini-2.5-pro",
                  "supportedGenerationMethods": ["generateContent", "streamGenerateContent"] },
                { "name": "models/gemini-3-flash", "displayName": "gemini-3-flash",
                  "supportedGenerationMethods": ["generateContent", "streamGenerateContent"] }
            ] })
        );
        assert_eq!(model_listing(&[]), json!({ "models": [] }));
    }

    /// The provider numbers a call after its hidden thoughts or an empty text, so its
    /// place in the stream and in the final list differ.
    #[test]
    fn every_app_gets_a_call_once_when_there_is_no_text() {
        let read = |out: Vec<u8>| {
            String::from_utf8(out)
                .unwrap()
                .lines()
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        let mut chat = crate::features::ChatToResponsesSse::new("m");
        let mut from_chat = read(chat.push_line(r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"f","arguments":"{\"q\":1}"}},{"index":1,"id":"b","function":{"name":"g","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}"#));
        from_chat.extend(read(chat.finish()));
        let mut claude = crate::features::AnthropicToResponsesSse::new("m");
        let mut from_claude = Vec::new();
        for line in [
            r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}"#,
            r#"data: {"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"a","name":"f","input":{}}}"#,
            r#"data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"q\":1}"}}"#,
            r#"data: {"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"b","name":"g","input":{}}}"#,
            r#"data: {"type":"message_stop"}"#,
        ] {
            from_claude.extend(read(claude.push_line(line)));
        }
        for lines in [from_chat, from_claude] {
            let wire = testkit::run(&mut anthropic::ToAnthropic::new(), &lines);
            assert_eq!(wire.matches(r#""type":"tool_use""#).count(), 2, "{wire}");
            let wire = testkit::run(&mut gemini::ToGemini::new(true), &lines);
            assert_eq!(wire.matches("functionCall").count(), 2, "{wire}");
            let wire = testkit::run(&mut chat::Stream::default(), &lines);
            assert_eq!(wire.matches(r#""tool_calls":["#).count(), 2, "{wire}");
        }
    }

    /// Grok Build refuses a stream with any of these fields missing.
    #[test]
    fn translated_streams_have_every_field_strict_clients_require() {
        let mut chat = crate::features::ChatToResponsesSse::new("m");
        let mut claude = crate::features::AnthropicToResponsesSse::new("m");
        let mut google = gemini::FromGemini::new("m");
        let mut streams = vec![Vec::new(), Vec::new(), Vec::new()];
        for line in [
            r#"data: {"model":"m","choices":[{"delta":{"content":"a"}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c","function":{"name":"f","arguments":"{}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":9,"completion_tokens":2,"prompt_tokens_details":{"cached_tokens":4}}}"#,
            "data: [DONE]",
        ] {
            streams[0].extend(chat.push_line(line));
        }
        for line in [
            r#"data: {"type":"message_start","message":{"model":"m","usage":{"input_tokens":5,"cache_read_input_tokens":4}}}"#,
            r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
            r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"a"}}"#,
            r#"data: {"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":2}}"#,
            r#"data: {"type":"message_stop"}"#,
        ] {
            streams[1].extend(claude.push_line(line));
        }
        streams[2].extend(google.push_line(r#"data: {"candidates":[{"content":{"parts":[{"text":"a"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":9,"candidatesTokenCount":2,"cachedContentTokenCount":4}}"#));
        streams[2].extend(google.finish());
        for stream in streams {
            let text = String::from_utf8(stream).unwrap();
            let events: Vec<Value> = text
                .lines()
                .filter_map(|l| serde_json::from_str(l.strip_prefix("data: ")?).ok())
                .collect();
            assert!(events.len() > 3, "{text}");
            for (n, event) in events.iter().enumerate() {
                assert_eq!(event["sequence_number"], n, "{event}");
                assert!(
                    event["response"].is_null() || event["response"]["created_at"].is_u64(),
                    "{event}"
                );
            }
            let usage = &events.last().unwrap()["response"]["usage"];
            assert_eq!(usage["input_tokens_details"]["cached_tokens"], 4, "{usage}");
            assert_eq!(
                usage["output_tokens_details"]["reasoning_tokens"], 0,
                "{usage}"
            );
            assert_eq!(usage["total_tokens"], 11, "{usage}");
        }
    }
}
