//! Live view of what is moving through the proxy, and how full each tool's
//! context window is. Read-only: nothing here changes a request or a response.
//!
//! - `forward` wraps `proxy_forward`, remembers which tool sent the request, and
//!   counts streamed text while it passes so the dashboard can show it live.
//! - `context_snapshot` reports context use per tool, from the tool's own session
//!   log where it keeps one and from proxied requests otherwise.

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Uri};
use axum::response::Response;
use bytes::Bytes;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::config::{
    claude_desktop_profile_path, claude_settings_path, codex_config_path, deepseek_config_path,
    dsh_home_dir, gemini_env_path, get_user_env_var, home_dir, local_port, opencode_config_path,
};
use crate::proxy::{is_inference_path, proxy_forward, ActivityRecord, AppState};
use crate::wiring::is_codex_request;

const TICK: Duration = Duration::from_millis(120);
/// Delta events are tiny; longer lines are final summaries or echoed input.
const MAX_DELTA_LINE: usize = 64 * 1024;

// ---------------------------------------------------------------------------
// Who sent this request
// ---------------------------------------------------------------------------

struct Current {
    client: &'static str,
    rec: AtomicU64,
    route: Mutex<Option<(String, String)>>,
}

tokio::task_local! {
    static CURRENT: Arc<Current>;
}

/// Tool behind the request being handled, for its activity record.
pub fn current_client() -> String {
    CURRENT
        .try_with(|c| c.client.to_string())
        .unwrap_or_default()
}

/// Ties the activity record `id` to the request being handled.
pub fn note_request(id: u64) {
    let _ = CURRENT.try_with(|c| c.rec.store(id, Ordering::Relaxed));
}

/// Record the provider/model actually selected for this request so plugin
/// telemetry does not report the default route when a route rule overrode it.
pub fn note_route(provider: &str, model: &str) {
    let _ = CURRENT.try_with(|c| {
        if let Ok(mut route) = c.route.lock() {
            *route = Some((provider.to_owned(), model.to_owned()));
        }
    });
}

fn classify_client(headers: &HeaderMap) -> &'static str {
    if is_codex_request(headers) {
        return "codex";
    }
    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let has = |s: &str| ua.contains(s);
    if has("claude") || has("anthropic") || headers.contains_key("anthropic-version") {
        "claude"
    } else if has("opencode") {
        "opencode"
    } else if has("geminicli") || has("gemini-cli") {
        "gemini"
    } else if has("deepseek") {
        "deepseek"
    } else if let Some(extra) = crate::harnesses::classify_extra_client(&ua) {
        extra
    } else {
        "cli"
    }
}

fn request_model(body: &[u8]) -> String {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.get("model").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Forwarding with a live token meter
// ---------------------------------------------------------------------------

pub async fn forward(
    state: Arc<AppState>,
    explicit_pid: Option<String>,
    subpath: String,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let clean_sub = subpath.trim_matches('/').to_ascii_lowercase();
    let guarded_path = is_inference_path(&clean_sub)
        || clean_sub == "responses/compact"
        || clean_sub == "responses/input_tokens"
        || clean_sub.ends_with("count_tokens")
        || crate::wire::gemini::is_count_tokens(&clean_sub);
    if method != Method::POST || !guarded_path {
        return proxy_forward(state, explicit_pid, subpath, method, uri, headers, body).await;
    }

    let cfg_snap = state.config_snapshot();
    let started = Instant::now();
    let observe_model = request_model(&body);
    let observe_provider = explicit_pid
        .clone()
        .unwrap_or_else(|| cfg_snap.default_provider.clone());
    // Mask before metering, retries or protocol conversion; restore only on
    // the downstream leg. Never silently forward unparseable guarded input.
    let mut guard = crate::privacy::Guard::from_config(&cfg_snap);
    let body = match guard.protect(body) {
        Ok(body) => body,
        Err(message) => {
            use axum::response::IntoResponse;
            return (
                axum::http::StatusCode::BAD_REQUEST,
                axum::Json(json!({"error":{"type":"privacy_guard","message":message}})),
            )
                .into_response();
        }
    };
    if guard.hits > 0 {
        state
            .secrets_redacted
            .fetch_add(guard.hits as u64, Ordering::Relaxed);
        state.usage_dirty.store(true, Ordering::Relaxed);
    }

    let current = Arc::new(Current {
        client: if crate::b3code::is_asking(&uri) {
            crate::b3code::APP
        } else {
            classify_client(&headers)
        },
        rec: AtomicU64::new(0),
        route: Mutex::new(None),
    });
    measure_prompt(state.clone(), current.clone(), body.clone());

    let resp = CURRENT
        .scope(
            current.clone(),
            proxy_forward(
                state.clone(),
                explicit_pid,
                subpath,
                method,
                uri,
                headers,
                body,
            ),
        )
        .await;

    let rec = current.rec.load(Ordering::Relaxed);
    let streaming = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.contains("text/event-stream"));
    let response = if rec == 0 || !streaming {
        guard.respond(resp).await
    } else {
        let (parts, inner) = resp.into_parts();
        let mut meter = Meter::new(state.clone(), rec);
        let stream = inner.into_data_stream().map(move |chunk| {
            if let Ok(bytes) = &chunk {
                meter.feed(bytes);
            }
            chunk
        });
        guard
            .respond(Response::from_parts(parts, Body::from_stream(stream)))
            .await
    };
    let response_status = response.status().as_u16();
    let response_stream = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.contains("text/event-stream"));
    let (reported_provider, reported_model) = current
        .route
        .lock()
        .ok()
        .and_then(|route| route.clone())
        .unwrap_or((observe_provider, observe_model));
    crate::plugins::observe(
        &state,
        json!({
            "event": "request",
            "provider": reported_provider,
            "model": reported_model,
            "path": clean_sub,
            "status": response_status,
            "stream": response_stream,
            "cache_hit": response.headers().get("x-exo-cache").is_some_and(|v| v == "HIT"),
            "duration_ms": started.elapsed().as_millis() as u64
        }),
    );
    response
}

/// Splits the prompt into parts off the request path, then reports its size.
fn measure_prompt(state: Arc<AppState>, current: Arc<Current>, body: Bytes) {
    tokio::spawn(async move {
        let Ok(Some(mix)) = tokio::task::spawn_blocking(move || prompt_mix(&body)).await else {
            return;
        };
        for _ in 0..50 {
            let id = current.rec.load(Ordering::Relaxed);
            if id != 0 {
                remember_mix(current.client, id, mix);
                emit_flow(&state, id, "in", mix.total(), 0.0);
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
}

fn emit_flow(state: &AppState, id: u64, phase: &str, tokens: u64, rate: f64) {
    let route = state.activity.lock().ok().and_then(|q| {
        q.iter()
            .find(|r| r.id == id)
            .map(|r| (r.client.clone(), r.pid.clone(), r.provider.clone()))
    });
    let Some((client, pid, provider)) = route else {
        return;
    };
    state.emit_event(
        "flow",
        json!({
            "id": id, "phase": phase, "client": client, "pid": pid,
            "provider": provider, "tokens": tokens, "rate": rate.round(),
        }),
    );
}

struct Meter {
    state: Arc<AppState>,
    id: u64,
    line: Vec<u8>,
    skipping: bool,
    tokens: f64,
    first: Option<Instant>,
    last_tick: Option<Instant>,
}

impl Meter {
    fn new(state: Arc<AppState>, id: u64) -> Self {
        Self {
            state,
            id,
            line: Vec::new(),
            skipping: false,
            tokens: 0.0,
            first: None,
            last_tick: None,
        }
    }

    fn feed(&mut self, chunk: &[u8]) {
        // Nobody is watching: do no work at all.
        if self.state.events_tx.receiver_count() == 0 {
            self.line.clear();
            self.skipping = true;
            return;
        }
        for piece in chunk.split_inclusive(|b| *b == b'\n') {
            let ends = piece.ends_with(b"\n");
            if !self.skipping {
                if self.line.len() + piece.len() > MAX_DELTA_LINE {
                    self.skipping = true;
                    self.line.clear();
                } else {
                    self.line.extend_from_slice(piece);
                }
            }
            if ends {
                if !self.skipping {
                    self.tokens += sse_delta_tokens(&self.line);
                }
                self.skipping = false;
                self.line.clear();
            }
        }
        if self.tokens < 1.0 {
            return;
        }
        let now = Instant::now();
        self.first.get_or_insert(now);
        if self.last_tick.is_none_or(|t| now - t >= TICK) {
            self.last_tick = Some(now);
            self.emit("out");
        }
    }

    fn emit(&self, phase: &str) {
        let secs = self.first.map_or(0.0, |t| t.elapsed().as_secs_f64());
        let rate = if secs > 0.4 { self.tokens / secs } else { 0.0 };
        emit_flow(
            &self.state,
            self.id,
            phase,
            self.tokens.round() as u64,
            rate,
        );
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        self.emit("end");
    }
}

/// Approximate token count: about four ASCII characters per token, and most of a
/// token per character in other scripts.
pub(crate) fn text_tokens(s: &str) -> f64 {
    let ascii = s.bytes().filter(u8::is_ascii).count();
    let other = s.chars().count() - ascii;
    ascii as f64 / 4.0 + other as f64 * 0.7
}

/// Generated text in one SSE line (Responses, Chat Completions or Anthropic).
fn sse_delta_tokens(line: &[u8]) -> f64 {
    let Some(payload) = std::str::from_utf8(line)
        .ok()
        .and_then(|l| l.trim().strip_prefix("data:"))
    else {
        return 0.0;
    };
    if !payload.contains("delta") {
        return 0.0;
    }
    let Ok(v) = serde_json::from_str::<Value>(payload.trim()) else {
        return 0.0;
    };
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map_or(0.0, text_tokens);

    if let Some(s) = v.get("delta").and_then(Value::as_str) {
        return text_tokens(s);
    }
    if let Some(d) = v.get("delta") {
        return text(d, "text") + text(d, "thinking") + text(d, "partial_json");
    }
    let Some(d) = v.pointer("/choices/0/delta") else {
        return 0.0;
    };
    let calls = d
        .get("tool_calls")
        .and_then(Value::as_array)
        .map_or(0.0, |calls| {
            calls
                .iter()
                .filter_map(|c| c.pointer("/function/arguments").and_then(Value::as_str))
                .map(text_tokens)
                .sum()
        });
    let reasoning = text(d, "reasoning_content").max(text(d, "reasoning"));
    text(d, "content") + reasoning + calls
}

// ---------------------------------------------------------------------------
// What a prompt is made of (estimated)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Mix {
    conversation: f64,
    tool_calls: f64,
    tool_defs: f64,
    instructions: f64,
}

impl Mix {
    fn sum(&self) -> f64 {
        self.conversation + self.tool_calls + self.tool_defs + self.instructions
    }
    fn total(&self) -> u64 {
        self.sum().round() as u64
    }
}

/// Text weight of a JSON value, leaving out ids, images and encrypted blobs.
fn json_tokens(v: &Value) -> f64 {
    match v {
        Value::String(s) => text_tokens(s),
        Value::Array(a) => a.iter().map(json_tokens).sum(),
        Value::Object(o) => o
            .iter()
            .filter(|(k, _)| {
                !matches!(
                    k.as_str(),
                    "encrypted_content"
                        | "signature"
                        | "data"
                        | "image_url"
                        | "id"
                        | "call_id"
                        | "tool_use_id"
                        | "tool_call_id"
                        | "type"
                        | "role"
                        | "cache_control"
                )
            })
            .map(|(k, v)| text_tokens(k) + json_tokens(v))
            .sum(),
        Value::Null => 0.0,
        _ => 1.0,
    }
}

fn prompt_mix(body: &[u8]) -> Option<Mix> {
    let v: Value = serde_json::from_slice(body).ok()?;
    let mut mix = Mix::default();
    for k in ["instructions", "system"] {
        mix.instructions += v.get(k).map_or(0.0, json_tokens);
    }
    mix.tool_defs = v.get("tools").map_or(0.0, json_tokens);

    let turns = v.get("input").or_else(|| v.get("messages"));
    match turns {
        Some(Value::Array(items)) => {
            for item in items {
                let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
                let role = item.get("role").and_then(Value::as_str).unwrap_or("");
                if matches!(role, "system" | "developer") {
                    mix.instructions += json_tokens(item);
                } else if role == "tool" || kind.contains("call") {
                    mix.tool_calls += json_tokens(item);
                } else {
                    mix.tool_calls += item.get("tool_calls").map_or(0.0, json_tokens);
                    match item.get("content") {
                        Some(Value::Array(blocks)) => {
                            for b in blocks {
                                let t = b.get("type").and_then(Value::as_str).unwrap_or("");
                                if t.starts_with("tool_") {
                                    mix.tool_calls += json_tokens(b);
                                } else {
                                    mix.conversation += json_tokens(b);
                                }
                            }
                        }
                        Some(c) => mix.conversation += json_tokens(c),
                        None => {}
                    }
                }
            }
        }
        Some(other) => mix.conversation += json_tokens(other),
        None => {}
    }
    (mix.sum() >= 1.0).then_some(mix)
}

struct StoredMix {
    rec: u64,
    mix: Mix,
    at: Instant,
}

fn mixes() -> &'static Mutex<HashMap<&'static str, StoredMix>> {
    static M: OnceLock<Mutex<HashMap<&'static str, StoredMix>>> = OnceLock::new();
    M.get_or_init(Default::default)
}

fn remember_mix(client: &'static str, rec: u64, mix: Mix) {
    let Ok(mut all) = mixes().lock() else { return };
    // Tools also send small side requests (titles, checks). Those must not
    // replace the breakdown of the real conversation.
    let side_request = all.get(client).is_some_and(|prev| {
        mix.sum() < prev.mix.sum() * 0.3 && prev.at.elapsed() < Duration::from_secs(600)
    });
    if !side_request {
        all.insert(
            client,
            StoredMix {
                rec,
                mix,
                at: Instant::now(),
            },
        );
    }
}

// ---------------------------------------------------------------------------
// Load
// ---------------------------------------------------------------------------

const LOAD_STEP: u64 = 10;
const LOAD_STEPS: usize = 30;
const MINUTE: Duration = Duration::from_secs(60);

struct Finished {
    at: Instant,
    client: String,
    tokens: u64,
    ok: bool,
}

#[derive(Default)]
struct LoadLog {
    recent: VecDeque<Finished>,
    /// Most tokens finished within any 60 seconds since start.
    peak: u64,
}

impl LoadLog {
    fn push(&mut self, f: Finished) {
        let keep = Duration::from_secs(LOAD_STEP * LOAD_STEPS as u64);
        let now = f.at;
        self.recent.push_back(f);
        while self.recent.front().is_some_and(|f| now - f.at > keep) {
            self.recent.pop_front();
        }
        self.peak = self.peak.max(self.minute(now).map(|f| f.tokens).sum());
    }

    fn minute(&self, now: Instant) -> impl Iterator<Item = &Finished> {
        self.recent.iter().filter(move |f| now - f.at <= MINUTE)
    }

    /// Tokens per 10-second step over the last five minutes, oldest first.
    fn history(&self, now: Instant) -> Vec<u64> {
        let mut steps = vec![0; LOAD_STEPS];
        for f in &self.recent {
            let i = ((now - f.at).as_secs() / LOAD_STEP) as usize;
            if i < LOAD_STEPS {
                steps[LOAD_STEPS - 1 - i] += f.tokens;
            }
        }
        steps
    }
}

fn load_log() -> &'static Mutex<LoadLog> {
    static L: OnceLock<Mutex<LoadLog>> = OnceLock::new();
    L.get_or_init(Default::default)
}

/// Called once per finished request.
pub fn note_finished(rec: &ActivityRecord) {
    if let Ok(mut log) = load_log().lock() {
        log.push(Finished {
            at: Instant::now(),
            client: rec.client.clone(),
            tokens: rec.input_tokens + rec.output_tokens,
            ok: rec.status == 200,
        });
    }
}

pub fn load_snapshot(state: &AppState) -> Value {
    let now = Instant::now();
    // A tool that was killed mid-request can leave a record open; ignore old ones.
    let open: Vec<ActivityRecord> = state
        .activity_snapshot()
        .into_iter()
        .filter(|r| r.status == 0 && r.started_at.elapsed() < Duration::from_secs(900))
        .collect();
    let Ok(log) = load_log().lock() else {
        return json!({ "ok": false });
    };
    let (mut requests, mut tokens, mut failed) = (0u64, 0u64, 0u64);
    let mut clients: HashMap<&str, (u64, u64)> = HashMap::new();
    for f in log.minute(now) {
        requests += 1;
        tokens += f.tokens;
        failed += u64::from(!f.ok);
        clients.entry(&f.client).or_default().1 += 1;
    }
    for r in &open {
        clients.entry(&r.client).or_default().0 += 1;
    }
    let clients: Vec<Value> = clients
        .into_iter()
        .map(|(id, (active, per_minute))| json!({ "id": id, "active": active, "requests": per_minute }))
        .collect();
    let percent = if log.peak == 0 {
        0.0
    } else {
        tokens as f64 / log.peak as f64 * 100.0
    };
    json!({
        "ok": true,
        "active": open.len(),
        "waiting": open.iter().filter(|r| r.ttft_ms == 0).count(),
        "requests_per_minute": requests,
        "tokens_per_minute": tokens,
        "failed_per_minute": failed,
        "peak_tokens_per_minute": log.peak,
        "percent_of_peak": percent.round(),
        "history": log.history(now),
        "history_step_secs": LOAD_STEP,
        "clients": clients,
    })
}

// ---------------------------------------------------------------------------
// Context use per tool
// ---------------------------------------------------------------------------

struct Usage {
    used: u64,
    limit: u64,
    /// False when the tool itself recorded the window size.
    limit_estimated: bool,
    model: String,
    project: String,
    updated_at: u64,
    source: &'static str,
    note: String,
    items: Vec<(&'static str, u64)>,
}

pub fn context_snapshot(state: &AppState) -> Value {
    let activity = state.activity_snapshot();
    let cfg = state.config_snapshot();
    let allowed = |id: &str, read: fn() -> Option<Usage>| {
        cfg.history_sources.contains(id).then(read).flatten()
    };
    let codex = allowed("codex", codex_usage);
    // Codex records the real window for the model it runs; reuse it for others.
    let known = codex
        .as_ref()
        .filter(|u| !u.limit_estimated && !u.model.is_empty())
        .map(|u| (u.model.clone(), u.limit));
    let from_proxy = |id: &str| proxy_usage(id, &activity, known.as_ref());

    let mut services = vec![
        (
            "codex",
            "Codex",
            codex_route(),
            codex.or_else(|| from_proxy("codex")),
        ),
        (
            "claude",
            "Claude",
            file_route(&claude_desktop_profile_path())
                .or_else(|| file_route(&claude_settings_path())),
            allowed("claude", claude_usage).or_else(|| from_proxy("claude")),
        ),
        (
            "opencode",
            "OpenCode",
            fs::read_to_string(opencode_config_path())
                .ok()
                .and_then(|text| opencode_route(&text)),
            from_proxy("opencode"),
        ),
        (
            "gemini",
            "Gemini CLI",
            file_route(&gemini_env_path()),
            allowed("gemini", gemini_usage).or_else(|| from_proxy("gemini")),
        ),
        (
            "deepseek",
            "DeepSeek",
            file_route(
                &dsh_home_dir()
                    .join("profiles")
                    .join("desktop")
                    .join("cordis.patch.yml"),
            )
            .or_else(|| {
                file_route(
                    &dsh_home_dir()
                        .join("profiles")
                        .join("web")
                        .join("cordis.patch.yml"),
                )
            })
            .or_else(|| file_route(&deepseek_config_path())),
            from_proxy("deepseek"),
        ),
        (
            "cli",
            "CLI",
            route_in(&get_user_env_var("OPENAI_BASE_URL")),
            from_proxy("cli"),
        ),
    ];
    for (id, name, route) in crate::harnesses::extra_harness_routes() {
        services.push((id, name, route, from_proxy(id)));
    }

    let mixes = mixes().lock().ok();
    let out: Vec<Value> = services
        .into_iter()
        .map(|(id, name, route, usage)| {
            let mix = mixes.as_ref().and_then(|m| m.get(id));
            json!({
                "id": id,
                "name": name,
                "wired": route.is_some(),
                "pid": route,
                "context": usage.map(|u| usage_json(u, mix)),
            })
        })
        .collect();
    json!({ "ok": true, "services": out })
}

fn usage_json(u: Usage, mix: Option<&StoredMix>) -> Value {
    // Prefer what the prompt is made of; scale the estimate to the exact total.
    let mix = mix.filter(|m| m.rec > 0 && m.at.elapsed() < Duration::from_secs(3600));
    let (items, estimated) = match mix {
        Some(m) => {
            let k = u.used as f64 / m.mix.sum();
            let parts = [
                ("Conversation", m.mix.conversation),
                ("Tool calls", m.mix.tool_calls),
                ("Tool definitions", m.mix.tool_defs),
                ("Instructions", m.mix.instructions),
            ];
            (
                parts.map(|(l, t)| (l, (t * k).round() as u64)).to_vec(),
                true,
            )
        }
        None => (u.items, false),
    };
    let items: Vec<Value> = items
        .into_iter()
        .filter(|(_, t)| *t > 0)
        .map(|(l, t)| json!({ "label": l, "tokens": t }))
        .collect();
    json!({
        "used": u.used, "limit": u.limit, "limit_estimated": u.limit_estimated,
        "model": u.model, "project": u.project, "updated_at": u.updated_at,
        "source": u.source, "note": u.note, "items": items, "items_estimated": estimated,
    })
}

/// Context window by model name, for tools that don't record it themselves.
fn window_for(model: &str) -> u64 {
    let m = model.to_ascii_lowercase();
    let has = |s: &str| m.contains(s);
    if has("[1m]") {
        return 1_000_000;
    }
    if has("claude") || has("opus") || has("sonnet") || has("haiku") {
        // Everything up to the 4.5 generation, and older, has the 200k window.
        let old = has("claude-3")
            || has("claude-2")
            || has("-4-5")
            || has("-4.5")
            || has("-4-1")
            || has("-4.1")
            || has("-4-0")
            || has("-4-2025");
        return if old { 200_000 } else { 1_000_000 };
    }
    if has("fable") || has("mythos") {
        return 1_000_000;
    }
    if has("gemini") || has("gpt-4.1") {
        return 1_048_576;
    }
    if has("gpt-4o") || has("gpt-4-turbo") {
        return 128_000;
    }
    if has("gpt-") || has("codex") {
        return 272_000;
    }
    if has("deepseek") {
        return if has("-v3") || has("-r1") {
            128_000
        } else {
            1_000_000
        };
    }
    128_000
}

fn proxy_usage(
    client: &str,
    activity: &[ActivityRecord],
    known: Option<&(String, u64)>,
) -> Option<Usage> {
    let mine: Vec<&ActivityRecord> = activity
        .iter()
        .filter(|r| r.client == client && r.status == 200 && r.input_tokens > 0)
        .take(6)
        .collect();
    // Newest request on the model used most; skips title and helper requests.
    let count = |m: &str| mine.iter().filter(|r| r.selected_model == m).count();
    let top = mine.iter().map(|r| count(&r.selected_model)).max()?;
    let rec = mine.iter().find(|r| count(&r.selected_model) == top)?;

    let model = if rec.actual_model.is_empty() {
        rec.selected_model.clone()
    } else {
        rec.actual_model.clone()
    };
    // Anthropic reports cached input separately; OpenAI includes it.
    let input = if rec.cached_tokens > rec.input_tokens {
        rec.input_tokens + rec.cached_tokens
    } else {
        rec.input_tokens
    };
    let exact = known.filter(|(m, _)| *m == model).map(|(_, w)| *w);
    let cached = rec.cached_tokens.min(input);
    Some(Usage {
        used: input + rec.output_tokens,
        limit: exact.unwrap_or_else(|| window_for(&model)),
        limit_estimated: exact.is_none(),
        model,
        project: String::new(),
        updated_at: unix_now().saturating_sub(rec.started_at.elapsed().as_secs()),
        source: "proxy",
        note: String::new(),
        items: vec![
            ("Cached input", cached),
            ("New input", input - cached),
            ("Reply", rec.output_tokens),
        ],
    })
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

// --- Session logs ----------------------------------------------------------

fn n(v: &Value, k: &str) -> u64 {
    v.get(k).and_then(Value::as_u64).unwrap_or(0)
}

fn folder_name(cwd: &str) -> String {
    cwd.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .to_string()
}

/// `last_token_usage` is the latest model call, i.e. what is in context now.
/// (`total_token_usage` adds up every call and can far exceed the window.)
fn parse_codex(lines: &[&str], mtime: u64) -> Option<Usage> {
    let mut usage: Option<Usage> = None;
    for line in lines.iter().rev() {
        let is_count = usage.is_none() && line.contains("\"token_count\"");
        let is_turn = usage.is_some() && line.contains("\"turn_context\"");
        if !is_count && !is_turn {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(p) = v.get("payload") else { continue };
        if let Some(u) = usage.as_mut() {
            if let Some(m) = p.get("model").and_then(Value::as_str) {
                u.model = m.to_string();
                u.project = folder_name(p.get("cwd").and_then(Value::as_str).unwrap_or(""));
                break;
            }
            continue;
        }
        let Some(last) = p.pointer("/info/last_token_usage") else {
            continue;
        };
        let (input, cached) = (n(last, "input_tokens"), n(last, "cached_input_tokens"));
        let used = n(last, "total_tokens").max(input + n(last, "output_tokens"));
        let window = p
            .pointer("/info/model_context_window")
            .and_then(Value::as_u64)
            .filter(|w| *w > 0);
        let limit = window.unwrap_or(258_400);
        usage = Some(Usage {
            used,
            limit,
            limit_estimated: window.is_none(),
            model: String::new(),
            project: String::new(),
            updated_at: mtime,
            source: "session",
            note: format!("Codex shows {}% left", codex_percent_left(used, limit)),
            items: vec![
                ("Cached input", cached.min(input)),
                ("New input", input.saturating_sub(cached)),
                ("Reply", used.saturating_sub(input)),
            ],
        });
    }
    usage
}

/// Same sum as Codex: 12,000 tokens of fixed prompt are left out on both sides.
fn codex_percent_left(used: u64, window: u64) -> u64 {
    const BASELINE: u64 = 12_000;
    if window <= BASELINE {
        return 0;
    }
    let room = window - BASELINE;
    let used = used.saturating_sub(BASELINE).min(room);
    ((room - used) as f64 / room as f64 * 100.0).round() as u64
}

/// Input, cache writes and cache reads of the last reply all occupy the window.
fn parse_claude(lines: &[&str], mtime: u64) -> Option<Usage> {
    for line in lines.iter().rev() {
        let compacted = line.contains("\"compact_boundary\"");
        if !compacted && !line.contains("\"input_tokens\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let project = folder_name(v.get("cwd").and_then(Value::as_str).unwrap_or(""));
        if compacted {
            let Some(post) = v
                .pointer("/compactMetadata/postTokens")
                .and_then(Value::as_u64)
            else {
                continue;
            };
            return Some(claude_result(
                post,
                String::new(),
                project,
                mtime,
                vec![("Summary", post)],
            ));
        }
        let Some(msg) = v.get("message") else {
            continue;
        };
        let model = msg.get("model").and_then(Value::as_str).unwrap_or("");
        let Some(u) = msg.get("usage").filter(|_| model != "<synthetic>") else {
            continue;
        };
        let cached = n(u, "cache_read_input_tokens");
        let fresh = n(u, "input_tokens") + n(u, "cache_creation_input_tokens");
        if cached + fresh == 0 {
            continue;
        }
        let items = vec![("Cached input", cached), ("New input", fresh)];
        return Some(claude_result(
            cached + fresh,
            model.into(),
            project,
            mtime,
            items,
        ));
    }
    None
}

fn claude_result(
    used: u64,
    model: String,
    project: String,
    mtime: u64,
    items: Vec<(&'static str, u64)>,
) -> Usage {
    let limit = if model.is_empty() {
        1_000_000
    } else {
        window_for(&model)
    };
    Usage {
        used,
        limit: if used > limit {
            limit.max(1_000_000)
        } else {
            limit
        },
        limit_estimated: true,
        model,
        project,
        updated_at: mtime,
        source: "session",
        note: String::new(),
        items,
    }
}

fn parse_gemini(text: &str, mtime: u64) -> Option<Usage> {
    let whole = serde_json::from_str::<Value>(text).ok();
    let from_msg = |m: &Value| {
        let t = m.get("tokens")?;
        let (input, cached) = (n(t, "input"), n(t, "cached"));
        let reply = n(t, "output") + n(t, "thoughts");
        (input > 0).then(|| {
            let model = m.get("model").and_then(Value::as_str).unwrap_or("gemini");
            Usage {
                used: input + reply,
                limit: window_for(model),
                limit_estimated: true,
                model: model.to_string(),
                project: String::new(),
                updated_at: mtime,
                source: "session",
                note: String::new(),
                items: vec![
                    ("Cached input", cached.min(input)),
                    ("New input", input.saturating_sub(cached)),
                    ("Reply", reply),
                ],
            }
        })
    };
    match whole
        .as_ref()
        .and_then(|v| v.get("messages"))
        .and_then(Value::as_array)
    {
        Some(msgs) => msgs.iter().rev().find_map(from_msg),
        None => text
            .lines()
            .rev()
            .filter(|l| l.contains("\"tokens\""))
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find_map(|v| from_msg(&v)),
    }
}

fn mtime_of(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

fn walk(dir: &Path, depth: usize, keep: &dyn Fn(&Path) -> bool, best: &mut Vec<(u64, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let Ok(meta) = e.metadata() else { continue };
        let p = e.path();
        if meta.is_dir() {
            if depth > 0 {
                walk(&p, depth - 1, keep, best);
            }
        } else if keep(&p) {
            best.push((mtime_of(&meta), p));
            if best.len() > 64 {
                best.sort_by_key(|entry| std::cmp::Reverse(entry.0));
                best.truncate(8);
            }
        }
    }
}

/// Most recently written session files, newest first. The folder walk is reused
/// for a few seconds; file times are read fresh each call.
fn newest_files(root: PathBuf, keep: &dyn Fn(&Path) -> bool) -> Vec<(u64, PathBuf)> {
    type Listing = HashMap<PathBuf, (Instant, Vec<(u64, PathBuf)>)>;
    static CACHE: OnceLock<Mutex<Listing>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some((at, list)) = cache.lock().ok().and_then(|c| c.get(&root).cloned()) {
        if at.elapsed() < Duration::from_secs(8) {
            let mut list: Vec<_> = list
                .into_iter()
                .filter_map(|(_, p)| Some((mtime_of(&fs::metadata(&p).ok()?), p)))
                .collect();
            list.sort_by_key(|entry| std::cmp::Reverse(entry.0));
            return list;
        }
    }
    let mut best = Vec::new();
    walk(&root, 7, keep, &mut best);
    best.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    best.truncate(8);
    if let Ok(mut c) = cache.lock() {
        c.insert(root, (Instant::now(), best.clone()));
    }
    best
}

/// Last `max` bytes of a file, starting at a full line.
fn read_tail(path: &Path, max: u64) -> Option<(String, bool)> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let start = len.saturating_sub(max);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::with_capacity((len - start) as usize);
    f.take(max).read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf).into_owned();
    if start == 0 {
        return Some((text, true));
    }
    let cut = text.find('\n').map_or(text.len(), |i| i + 1);
    Some((text[cut..].to_string(), false))
}

fn usage_from_tail(
    files: Vec<(u64, PathBuf)>,
    parse: fn(&[&str], u64) -> Option<Usage>,
) -> Option<Usage> {
    for (mtime, path) in files.into_iter().take(4) {
        for size in [512 * 1024, 8 * 1024 * 1024] {
            let Some((text, whole)) = read_tail(&path, size) else {
                break;
            };
            let lines: Vec<&str> = text.lines().collect();
            if let Some(u) = parse(&lines, mtime) {
                return Some(u);
            }
            if whole {
                break;
            }
        }
    }
    None
}

fn has_ext(p: &Path, ext: &str) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

fn codex_usage() -> Option<Usage> {
    let codex_dir = codex_config_path()
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".codex"));
    let files = newest_files(codex_dir.join("sessions"), &|p| has_ext(p, "jsonl"));
    // Helper agents write their own files; the window shown is the main chat's.
    let main: Vec<_> = files
        .into_iter()
        .filter(|(_, p)| {
            let mut head = vec![0u8; 4096];
            let read = File::open(p)
                .and_then(|mut f| f.read(&mut head))
                .unwrap_or(0);
            !String::from_utf8_lossy(&head[..read]).contains("\"subagent\"")
        })
        .collect();
    usage_from_tail(main, parse_codex)
}

fn claude_usage() -> Option<Usage> {
    let files = newest_files(home_dir().join(".claude").join("projects"), &|p| {
        has_ext(p, "jsonl")
            && !p.components().any(|c| c.as_os_str() == "subagents")
            && !p
                .file_name()
                .is_some_and(|f| f.to_string_lossy().starts_with("agent-"))
    });
    usage_from_tail(files, parse_claude)
}

fn gemini_usage() -> Option<Usage> {
    let files = newest_files(home_dir().join(".gemini").join("tmp"), &|p| {
        (has_ext(p, "json") || has_ext(p, "jsonl"))
            && p.file_name()
                .is_some_and(|f| f.to_string_lossy().starts_with("session-"))
    });
    files.into_iter().take(3).find_map(|(mtime, p)| {
        if fs::metadata(&p).ok()?.len() > 32 * 1024 * 1024 {
            return None;
        }
        parse_gemini(&fs::read_to_string(&p).ok()?, mtime)
    })
}

// --- Is the tool wired to Exo Switch, and to which provider ----------------

/// Provider id in a local proxy URL such as `http://127.0.0.1:8791/p/<id>/v1`.
fn route_in(text: &str) -> Option<String> {
    let marker = format!(":{}/p/", local_port());
    let rest = &text[text.find(&marker)? + marker.len()..];
    let id: String = rest
        .chars()
        .take_while(|c| !matches!(c, '/' | '"' | '\'' | '\n' | '\r' | ' '))
        .collect();
    (!id.is_empty()).then_some(id)
}

fn file_route(path: &Path) -> Option<String> {
    route_in(&fs::read_to_string(path).ok()?)
}

fn opencode_route(text: &str) -> Option<String> {
    let data: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    let url = data
        .pointer("/providers/exoproxy/settings/baseURL")
        .or_else(|| data.pointer("/provider/exoproxy/options/baseURL"))?;
    route_in(url.as_str()?)
}

fn codex_route() -> Option<String> {
    let text = fs::read_to_string(codex_config_path()).ok()?;
    let cfg: toml::Value = toml::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    let active = cfg.get("model_provider")?.as_str()?;
    route_in(
        cfg.get("model_providers")?
            .get(active)?
            .get("base_url")?
            .as_str()?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opencode_route_prefers_the_v2_exoproxy_endpoint() {
        let url = |id: &str| format!("http://127.0.0.1:{}/p/{id}/v1", local_port());
        let mut data = json!({"provider": {"another": {"options": {"baseURL": url("other")}}}});
        assert_eq!(opencode_route(&data.to_string()), None);
        data["provider"]["exoproxy"] = json!({"options": {"baseURL": url("legacy")}});
        assert_eq!(opencode_route(&data.to_string()).as_deref(), Some("legacy"));
        data["providers"] = json!({"exoproxy": {"settings": {"baseURL": url("current")}}});
        assert_eq!(
            opencode_route(&data.to_string()).as_deref(),
            Some("current")
        );
    }

    #[test]
    fn codex_uses_last_call_and_its_own_window() {
        let lines = [
            r#"{"type":"turn_context","payload":{"cwd":"D:\\work\\shop","model":"gpt-6.3-astra"}}"#,
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":900000},"last_token_usage":{"input_tokens":100000,"cached_input_tokens":80000,"output_tokens":2000,"total_tokens":102000},"model_context_window":258400}}}"#,
            r#"{"type":"event_msg","payload":{"type":"token_count","info":null}}"#,
        ];
        let u = parse_codex(&lines, 1).unwrap();
        assert_eq!((u.used, u.limit), (102_000, 258_400));
        assert_eq!(
            (u.model.as_str(), u.project.as_str()),
            ("gpt-6.3-astra", "shop")
        );
        assert_eq!(u.items.iter().map(|i| i.1).sum::<u64>(), u.used);
        assert_eq!(codex_percent_left(29_100, 258_400), 93);
        assert_eq!(codex_percent_left(5_000, 258_400), 100);
        assert_eq!(codex_percent_left(400_000, 258_400), 0);
    }

    #[test]
    fn claude_counts_cache_and_skips_side_threads() {
        let lines = [
            r#"{"cwd":"/home/me/app","message":{"model":"claude-opus-5-5","usage":{"input_tokens":10,"cache_creation_input_tokens":990,"cache_read_input_tokens":50000,"output_tokens":700}}}"#,
            r#"{"isSidechain":true,"message":{"model":"claude-opus-5-5","usage":{"input_tokens":5}}}"#,
            r#"{"message":{"model":"<synthetic>","usage":{"input_tokens":0}}}"#,
        ];
        let u = parse_claude(&lines, 1).unwrap();
        assert_eq!(
            (u.used, u.limit, u.project.as_str()),
            (51_000, 1_000_000, "app")
        );
        assert_eq!(window_for("claude-haiku-4-5-20251001"), 200_000);
        assert_eq!(window_for("claude-sonnet-4-6"), 1_000_000);
    }

    #[test]
    fn delta_text_is_counted_in_every_protocol() {
        let count = |s: &str| sse_delta_tokens(s.as_bytes());
        assert_eq!(
            count(r#"data: {"type":"response.output_text.delta","delta":"abcdefgh"}"#),
            2.0
        );
        assert_eq!(
            count(r#"data: {"choices":[{"delta":{"content":"abcd"}}]}"#),
            1.0
        );
        assert_eq!(
            count(
                r#"data: {"type":"content_block_delta","delta":{"type":"text_delta","text":"abcd"}}"#
            ),
            1.0
        );
        assert_eq!(count("data: [DONE]"), 0.0);
        assert_eq!(count("event: ping"), 0.0);
    }

    #[test]
    fn prompt_is_split_by_kind() {
        let mix = prompt_mix(
            br#"{"instructions":"aaaaaaaa","tools":[{"name":"bbbb"}],"input":[
            {"role":"user","content":[{"type":"input_text","text":"cccccccc"}]},
            {"type":"function_call_output","call_id":"x","output":"dddddddddddd"}]}"#,
        )
        .unwrap();
        assert!(mix.instructions == 2.0 && mix.tool_defs > 0.0);
        assert!(mix.conversation > 0.0 && mix.tool_calls > mix.conversation);
        assert!(prompt_mix(b"not json").is_none());
    }

    #[test]
    fn load_tracks_minute_peak_and_history() {
        let start = Instant::now();
        let mut log = LoadLog::default();
        let mut add = |secs: u64, tokens: u64| {
            log.push(Finished {
                at: start + Duration::from_secs(secs),
                client: "codex".into(),
                tokens,
                ok: true,
            })
        };
        add(0, 100);
        add(50, 200);
        add(200, 30);
        let now = start + Duration::from_secs(200);
        assert_eq!(log.peak, 300);
        assert_eq!(log.minute(now).map(|f| f.tokens).sum::<u64>(), 30);
        let h = log.history(now);
        assert_eq!((h.len(), h[29], h.iter().sum::<u64>()), (30, 30, 330));
        log.push(Finished {
            at: start + Duration::from_secs(900),
            client: "cli".into(),
            tokens: 1,
            ok: false,
        });
        assert_eq!(log.recent.len(), 1);
    }

    #[test]
    fn route_is_read_from_the_local_url() {
        let url = format!("x \"http://127.0.0.1:{}/p/omniai/v1\"", local_port());
        assert_eq!(route_in(&url).as_deref(), Some("omniai"));
        assert_eq!(route_in("https://api.openai.com/v1"), None);
    }
}
