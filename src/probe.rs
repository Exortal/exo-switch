use crate::config::{normalize_base_url, ProviderEntry};
use crate::proxy::{apply_provider_headers, AppState};
use crate::wiring::read_codex_root_value;
use chrono::Local;
use futures_util::StreamExt;
use regex::Regex;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize)]
pub struct ModelProbeResult {
    pub model: String,
    pub state: String, // "ok" | "mismatch" | "ratelimit" | "auth401" | "netfail" | "fail" | "testing"
    pub tag: String,
    pub code: u16,
    pub ms: u64,
    pub served: String,
    pub mismatch: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProviderProbeState {
    pub state: String,
    pub status_label: String,
    pub latency_ms: u64,
    pub checked_at: String,
    pub detail: String,
    pub models: Vec<String>,
    pub model_results: HashMap<String, ModelProbeResult>,
    pub testing: bool,
    pub test_aborted: String,
}

impl Default for ProviderProbeState {
    fn default() -> Self {
        Self {
            state: "idle".to_string(),
            status_label: "READY".to_string(),
            latency_ms: 0,
            checked_at: String::new(),
            detail: "Not scanned yet. Click Refresh or Scan Catalogs.".to_string(),
            models: Vec::new(),
            model_results: HashMap::new(),
            testing: false,
            test_aborted: String::new(),
        }
    }
}

fn is_cancelled(state: &AppState, pid: &str, run_id: u64) -> bool {
    if let Ok(set) = state.provider_cancel.lock() {
        if set.contains(pid) {
            return true;
        }
    }
    if run_id > 0 {
        if state.batch_cancel.load(Ordering::Relaxed)
            || state.batch_id.load(Ordering::Relaxed) != run_id
        {
            return true;
        }
    }
    false
}

fn extract_error_snippet(body: &str, fallback: &str) -> String {
    let trimmed = body.trim();
    if !trimmed.is_empty() {
        if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
            if let Some(m) = v
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(|m| m.as_str())
            {
                return collapse_ws(m);
            }
            if let Some(m) = v.get("message").and_then(|m| m.as_str()) {
                return collapse_ws(m);
            }
        }
        static TAG_RE: OnceLock<Regex> = OnceLock::new();
        let re = TAG_RE.get_or_init(|| Regex::new(r"<[^>]+>").unwrap());
        let flat = collapse_ws(&re.replace_all(trimmed, " "));
        if !flat.is_empty() {
            // Safe UTF-8 char-boundary truncation (prevents panic on CJK/multibyte error bodies)
            if flat.chars().count() > 180 {
                let prefix: String = flat.chars().take(180).collect();
                return format!("{}...", prefix);
            }
            return flat;
        }
    }
    if !fallback.trim().is_empty() {
        fallback.trim().to_string()
    } else {
        "Unknown error".to_string()
    }
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn parse_sorted_models(body: &str) -> Vec<String> {
    let mut raw_list = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    if let Ok(val) = serde_json::from_str::<Value>(body) {
        let items = val
            .get("data")
            .and_then(|v| v.as_array())
            .or_else(|| val.get("models").and_then(|v| v.as_array()))
            .or_else(|| val.as_array());
        if let Some(arr) = items {
            for it in arr {
                let mid = it
                    .as_str()
                    .or_else(|| it.get("id").and_then(|v| v.as_str()))
                    .or_else(|| it.get("name").and_then(|v| v.as_str()));
                if let Some(m) = mid {
                    let clean = m.trim().strip_prefix("models/").unwrap_or(m.trim());
                    if !clean.is_empty() && seen.insert(clean.to_lowercase()) {
                        raw_list.push(clean.to_string());
                    }
                }
            }
        }
    }

    if raw_list.is_empty() {
        static ID_RE: OnceLock<Regex> = OnceLock::new();
        let re = ID_RE.get_or_init(|| Regex::new(r#""id"\s*:\s*"([^"]+)""#).unwrap());
        for caps in re.captures_iter(body) {
            if let Some(m) = caps.get(1) {
                let clean = m.as_str().trim();
                if !clean.is_empty() && seen.insert(clean.to_lowercase()) {
                    raw_list.push(clean.to_string());
                }
            }
        }
    }

    raw_list.sort_by(|a, b| {
        model_rank(a)
            .cmp(&model_rank(b))
            .then_with(|| a.to_lowercase().cmp(&b.to_lowercase()))
    });
    raw_list
}

fn model_rank(m: &str) -> u8 {
    let l = m.to_lowercase();
    if [
        "embedding",
        "whisper",
        "tts",
        "dall-e",
        "moderation",
        "rerank",
        "transcribe",
        "audio",
        "image",
    ]
    .iter()
    .any(|k| l.contains(k))
    {
        return 9;
    }
    if l.contains("astra") || l.contains("gpt-6.3") || l.contains("gpt-6.2") {
        return 0;
    }
    if l.contains("sol")
        || l.contains("gpt-6")
        || l.contains("codex")
        || l.contains("gpt-5.4")
        || l.contains("gpt-5.3")
    {
        return 1;
    }
    if l.contains("luna")
        || l.contains("gpt-5")
        || l.contains("o3")
        || l.contains("o4")
        || l.contains("claude-4")
        || l.contains("claude-sonnet")
        || l.contains("claude-opus")
        || l.contains("deepseek-v4")
        || l.contains("deepseek-r")
    {
        return 2;
    }
    if [
        "gpt-4", "claude", "gemini", "deepseek", "qwen", "kimi", "glm",
    ]
    .iter()
    .any(|k| l.contains(k))
    {
        return 3;
    }
    5
}

fn fallback_candidates(preferred: &str) -> Vec<String> {
    let seeds = [
        preferred,
        "gpt-6.3-astra",
        "gpt-6-astra",
        "gpt-6.2-astra",
        "gpt-6.2-sol",
        "gpt-6.1-sol",
        "gpt-5.4",
        "gpt-5.3-codex",
    ];
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for s in seeds {
        let clean = s.trim();
        if !clean.is_empty() && seen.insert(clean.to_lowercase()) {
            out.push(clean.to_string());
        }
    }
    out
}

struct RelayRes {
    ok: bool,
    code: u16,
    body: String,
    ms: u64,
    error: String,
}

/// The headers Exo sends when it asks a provider something itself.
pub(crate) fn relay_headers(
    entry: &ProviderEntry,
    url: &str,
    api_key: &str,
    stream_mode: bool,
) -> reqwest::header::HeaderMap {
    let mut hdrs = reqwest::header::HeaderMap::new();
    let bl = entry.base_url.to_ascii_lowercase();
    let ul = url.to_ascii_lowercase();
    let is_anth = entry.protocol.eq_ignore_ascii_case("anthropic")
        || ul.ends_with("/messages")
        || bl.contains("anthropic.com")
        || bl.contains("routixai");

    hdrs.insert(
        reqwest::header::ACCEPT,
        reqwest::header::HeaderValue::from_static(if stream_mode {
            "text/event-stream"
        } else {
            "application/json"
        }),
    );
    hdrs.insert(
        reqwest::header::CONTENT_TYPE,
        reqwest::header::HeaderValue::from_static("application/json"),
    );
    if crate::wire::native_path("models", entry) {
        if let Ok(value) = reqwest::header::HeaderValue::from_str(api_key) {
            hdrs.insert("x-goog-api-key", value);
        }
        apply_provider_headers(&mut hdrs, entry, &entry.base_url);
        return hdrs;
    }
    if is_anth {
        let ua = if bl.contains("routixai") {
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36".to_string()
        } else {
            crate::proxy::last_claude_ua()
        };
        if let Ok(uv) = reqwest::header::HeaderValue::from_str(&ua) {
            hdrs.insert(reqwest::header::USER_AGENT, uv);
        }
        if !api_key.is_empty() {
            if let Ok(xv) = reqwest::header::HeaderValue::from_str(api_key) {
                hdrs.insert("x-api-key", xv);
            }
        }
        hdrs.insert(
            "anthropic-version",
            reqwest::header::HeaderValue::from_static("2023-06-01"),
        );
    } else {
        if let Ok(uv) = reqwest::header::HeaderValue::from_str(&crate::proxy::last_codex_ua()) {
            hdrs.insert(reqwest::header::USER_AGENT, uv);
        }
        if let Ok(av) = reqwest::header::HeaderValue::from_str(&format!("Bearer {}", api_key)) {
            hdrs.insert(reqwest::header::AUTHORIZATION, av);
        }
        hdrs.insert(
            reqwest::header::HeaderName::from_static("originator"),
            reqwest::header::HeaderValue::from_static("codex_cli_rs"),
        );
        if let Ok(sv) = reqwest::header::HeaderValue::from_str(&Uuid::new_v4().to_string()) {
            hdrs.insert(reqwest::header::HeaderName::from_static("session_id"), sv);
        }
    }

    apply_provider_headers(&mut hdrs, entry, &entry.base_url);
    hdrs
}

async fn invoke_relay_request(
    client: &reqwest::Client,
    entry: &ProviderEntry,
    url: &str,
    method: reqwest::Method,
    api_key: &str,
    body_json: Option<String>,
    timeout_secs: u64,
    stream_mode: bool,
    retries: usize,
) -> RelayRes {
    let mut attempt = 0;
    loop {
        let t0 = Instant::now();
        let mut hdrs = relay_headers(entry, url, api_key, stream_mode);
        if method != reqwest::Method::POST {
            hdrs.remove(reqwest::header::CONTENT_TYPE);
            hdrs.remove("session_id");
        }

        let mut req = client
            .request(method.clone(), url)
            .headers(hdrs)
            .timeout(Duration::from_secs(timeout_secs));
        if let Some(ref b) = body_json {
            req = req.body(b.clone());
        }

        let res = match req.send().await {
            Ok(resp) => {
                let code = resp.status().as_u16();
                let ok = resp.status().is_success();
                let body = if stream_mode && ok {
                    let mut acc = String::new();
                    let mut stream = resp.bytes_stream();
                    while let Some(chunk_res) = stream.next().await {
                        if let Ok(chunk) = chunk_res {
                            acc.push_str(&String::from_utf8_lossy(&chunk));
                            if acc.contains("response.output_text.delta")
                                || acc.contains("response.completed")
                                || acc.contains("response.done")
                                || acc.contains("response.failed")
                                || acc.contains("\"type\":\"error\"")
                                || acc.contains("\"type\": \"error\"")
                                || acc.contains("data: [DONE]")
                                || acc.len() >= 32768
                            {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                    acc
                } else {
                    resp.text().await.unwrap_or_default()
                };
                RelayRes {
                    ok,
                    code,
                    body,
                    ms: t0.elapsed().as_millis() as u64,
                    error: if ok {
                        String::new()
                    } else {
                        format!("HTTP {}", code)
                    },
                }
            }
            Err(e) => RelayRes {
                ok: false,
                code: 0,
                body: String::new(),
                ms: t0.elapsed().as_millis() as u64,
                error: e.to_string(),
            },
        };

        if res.ok || attempt >= retries || !matches!(res.code, 502 | 503 | 504) {
            return res;
        }
        attempt += 1;
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
}

pub async fn test_single_model_raw(
    client: &reqwest::Client,
    entry: &ProviderEntry,
    api_key: &str,
    model_name: &str,
) -> ModelProbeResult {
    let m = model_name.trim().to_string();
    let base = normalize_base_url(&entry.base_url);
    let base_clean = base.trim_end_matches('/');
    let base_l = base_clean.to_ascii_lowercase();
    let m_l = m.to_ascii_lowercase();

    let prefer_anthropic = entry.protocol.eq_ignore_ascii_case("anthropic")
        || base_l.contains("anthropic.com")
        || base_l.contains("routixai");
    let prefer_chat = !prefer_anthropic
        && (entry.protocol.eq_ignore_ascii_case("chat_completions")
            || base_l.contains("deepseek.com"));

    let anth_url = format!("{}/messages", base_clean);
    let anth_payload = json!({
        "model": m,
        "max_tokens": 16,
        "messages": [{ "role": "user", "content": "Reply with OK." }],
        "stream": false
    })
    .to_string();

    let chat_url = format!("{}/chat/completions", base_clean);
    let chat_payload = json!({
        "model": m,
        "max_tokens": 16,
        "messages": [{ "role": "user", "content": "Reply with OK." }],
        "stream": false
    })
    .to_string();

    let r = if crate::wire::native_path("models", entry) {
        invoke_relay_request(
            client,
            entry,
            &crate::wire::gemini::generate_url(base_clean, &m, false),
            reqwest::Method::POST,
            api_key,
            Some(
                json!({"contents":[{"parts":[{"text":"Reply with OK."}]}],
            "generationConfig":{"maxOutputTokens":16}})
                .to_string(),
            ),
            15,
            false,
            1,
        )
        .await
    } else if prefer_anthropic {
        invoke_relay_request(
            client,
            entry,
            &anth_url,
            reqwest::Method::POST,
            api_key,
            Some(anth_payload.clone()),
            15,
            false,
            1,
        )
        .await
    } else if prefer_chat {
        invoke_relay_request(
            client,
            entry,
            &chat_url,
            reqwest::Method::POST,
            api_key,
            Some(chat_payload.clone()),
            15,
            false,
            1,
        )
        .await
    } else {
        let url = format!("{}/responses", base_clean);
        let codex_payload = json!({
            "model": m,
            "instructions": "Reply with OK.",
            "input": [{
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": "Reply with OK."}]
            }],
            "store": false,
            "stream": true
        })
        .to_string();

        let mut res = invoke_relay_request(
            client,
            entry,
            &url,
            reqwest::Method::POST,
            api_key,
            Some(codex_payload),
            15,
            true,
            1,
        )
        .await;

        if !res.ok && matches!(res.code, 400 | 422) {
            let simple_payload = json!({
                "model": m,
                "input": "Reply with OK.",
                "max_output_tokens": 16,
                "stream": false
            })
            .to_string();
            let r2 = invoke_relay_request(
                client,
                entry,
                &url,
                reqwest::Method::POST,
                api_key,
                Some(simple_payload),
                15,
                false,
                0,
            )
            .await;
            if r2.ok || r2.code != res.code {
                res = r2;
            }
        }

        // Auto-fallback probe to /chat/completions (DeepSeek / OpenAI-compat relays)
        if !res.ok
            && !entry.stealth_mode
            && !entry.protocol.eq_ignore_ascii_case("responses")
            && matches!(res.code, 400 | 404 | 405 | 501)
        {
            let r_chat = invoke_relay_request(
                client,
                entry,
                &chat_url,
                reqwest::Method::POST,
                api_key,
                Some(chat_payload.clone()),
                15,
                false,
                0,
            )
            .await;
            if r_chat.ok {
                res = r_chat;
            } else if m_l.contains("claude") && matches!(r_chat.code, 400 | 404 | 405 | 501) {
                let r_anth = invoke_relay_request(
                    client,
                    entry,
                    &anth_url,
                    reqwest::Method::POST,
                    api_key,
                    Some(anth_payload.clone()),
                    15,
                    false,
                    0,
                )
                .await;
                if r_anth.ok {
                    res = r_anth;
                }
            }
        }
        res
    };

    let mut state = "fail".to_string();
    #[allow(unused_assignments)]
    let mut tag = "FAIL".to_string();
    let mut served = String::new();
    let mut mismatch = false;
    let detail: String;

    if r.ok {
        let trimmed = r.body.trim_start();
        let low_head = trimmed.to_lowercase();
        if trimmed.is_empty() {
            tag = "EMPTY".to_string();
            detail = "HTTP 200 returned an empty response body.".to_string();
        } else if low_head.starts_with("<!doctype") || low_head.starts_with("<html") {
            tag = "HTML".to_string();
            detail = "HTTP 200 returned an HTML page instead of API JSON/SSE.".to_string();
        } else {
            let mut api_err = String::new();
            if trimmed.contains("\"response.failed\"")
                || trimmed.contains("\"type\":\"error\"")
                || trimmed.contains("\"type\": \"error\"")
                || trimmed.contains("\"status\":\"failed\"")
            {
                api_err =
                    extract_error_snippet(trimmed, "Stream returned response.failed/error event.");
            } else if trimmed.starts_with('{') {
                if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
                    if let Some(e) = v.get("error").filter(|x| !x.is_null()) {
                        api_err = e
                            .get("message")
                            .and_then(|x| x.as_str())
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| e.to_string());
                    }
                    if let Some(sm) = v
                        .get("model")
                        .or_else(|| v.get("modelVersion"))
                        .and_then(|x| x.as_str())
                    {
                        served = sm.to_string();
                    }
                }
            }

            if served.is_empty() {
                static MODEL_RE: OnceLock<Regex> = OnceLock::new();
                let re = MODEL_RE.get_or_init(|| Regex::new(r#""model"\s*:\s*"([^"]+)""#).unwrap());
                if let Some(c) = re.captures(trimmed) {
                    if let Some(mat) = c.get(1) {
                        served = mat.as_str().to_string();
                    }
                }
            }

            if !api_err.is_empty() {
                tag = "ERR".to_string();
                detail = format!("API error in 200 stream/body: {}", api_err);
            } else {
                if !served.is_empty() {
                    let req_low = m.to_lowercase();
                    let srv_low = served.to_lowercase();
                    let req_norm = req_low.trim_end_matches(":free").replace('.', "-");
                    let srv_norm = srv_low.trim_end_matches(":free").replace('.', "-");
                    if srv_norm != req_norm
                        && !srv_norm.starts_with(&format!("{}-", req_norm))
                        && !srv_norm.ends_with(&format!("/{}", req_norm))
                    {
                        mismatch = true;
                    }
                }
                if mismatch {
                    state = "mismatch".to_string();
                    tag = "SWAP".to_string();
                    detail = format!(
                        "Responded in {}ms, but silently swapped '{}' -> '{}'.",
                        r.ms, m, served
                    );
                } else {
                    state = "ok".to_string();
                    tag = "OK".to_string();
                    let srv_lbl = if served.is_empty() { &m } else { &served };
                    detail = format!("LIVE OK in {}ms (serving: {}).", r.ms, srv_lbl);
                }
            }
        }
    } else if r.code == 401 {
        state = "auth401".to_string();
        tag = "401".to_string();
        detail = format!("Auth 401: {}", extract_error_snippet(&r.body, &r.error));
    } else if r.code == 429 {
        state = "ratelimit".to_string();
        tag = "429".to_string();
        detail = format!(
            "Rate limit 429: {}",
            extract_error_snippet(&r.body, &r.error)
        );
    } else if r.code > 0 {
        tag = r.code.to_string();
        detail = format!(
            "HTTP {}: {}",
            r.code,
            extract_error_snippet(&r.body, &r.error)
        );
    } else {
        state = "netfail".to_string();
        tag = "NET".to_string();
        detail = format!("Network error: {}", r.error);
    }

    ModelProbeResult {
        model: m,
        state,
        tag,
        code: r.code,
        ms: r.ms,
        served,
        mismatch,
        detail,
    }
}

fn push_probe_state(state: &AppState, pid: &str) {
    let snap = state
        .probe_states
        .lock()
        .ok()
        .and_then(|m| m.get(pid).cloned());
    if let Some(st) = snap {
        state.emit_event("probe_update", json!({ "pid": pid, "probe": st }));
    }
}

pub async fn scan_provider_catalog(state: Arc<AppState>, pid: String) {
    let _permit = state.probe_sem.clone().acquire_owned().await.ok();

    let cfg = state.config_snapshot();
    let Some(entry) = cfg.providers.get(&pid).cloned() else {
        return;
    };
    if cfg.sessions.slots(&pid, &entry).is_some() {
        return;
    }

    let now_str = || Local::now().format("%H:%M:%S").to_string();

    {
        let mut map = state.probe_states.lock().unwrap();
        let st = map.entry(pid.clone()).or_default();
        st.state = "scanning".to_string();
        st.status_label = "SCANNING".to_string();
        st.detail = "Fetching /v1/models catalog...".to_string();
    }
    push_probe_state(&state, &pid);

    let api_key = entry
        .keys
        .first()
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if api_key.is_empty() {
        let mut map = state.probe_states.lock().unwrap();
        let st = map.entry(pid.clone()).or_default();
        st.state = "nokey".to_string();
        st.status_label = "NO KEY".to_string();
        st.latency_ms = 0;
        st.models.clear();
        st.detail = format!("No API key configured for {}.", entry.name);
        st.checked_at = now_str();
        drop(map);
        push_probe_state(&state, &pid);
        return;
    }

    let base = normalize_base_url(&entry.base_url);
    let url = format!("{}/models", base.trim_end_matches('/'));
    let m_res = invoke_relay_request(
        &state.client,
        &entry,
        &url,
        reqwest::Method::GET,
        &api_key,
        None,
        8,
        false,
        0,
    )
    .await;

    let mut is_html = false;
    if m_res.ok {
        let trim = m_res.body.trim_start().to_lowercase();
        if trim.starts_with("<!doctype") || trim.starts_with("<html") {
            is_html = true;
        } else {
            let mut models = parse_sorted_models(&m_res.body);
            models.retain(|id| !crate::anti_luna::blocked(id, &cfg.blocked_models));
            if !models.is_empty() {
                let count = models.len();
                let mut map = state.probe_states.lock().unwrap();
                let st = map.entry(pid.clone()).or_default();
                st.state = "online".to_string();
                st.status_label = "CATALOG OK".to_string();
                st.latency_ms = m_res.ms;
                st.models = models;
                st.detail = format!(
                    "Catalog fetched: {} models listed in {}ms. Run 'Test All Models' to verify each on /responses.",
                    count, m_res.ms
                );
                st.checked_at = now_str();
                drop(map);
                push_probe_state(&state, &pid);
                return;
            }
        }
    }

    // Fallback probe on /responses
    let mut fallback_note = String::new();
    if !entry.stealth_mode
        && matches!(
            m_res.code,
            200 | 400 | 403 | 404 | 405 | 500 | 502 | 503 | 504
        )
    {
        let pref = if !entry.default_model.is_empty() {
            entry.default_model.clone()
        } else {
            read_codex_root_value("model", "gpt-6.3-astra")
        };
        let mut cands = fallback_candidates(&pref);
        cands.retain(|m| !crate::anti_luna::blocked(m, &cfg.blocked_models));
        let mut hit: Option<ModelProbeResult> = None;
        let mut last_probe: Option<ModelProbeResult> = None;

        for cand in cands.iter().take(3) {
            let pr = test_single_model_raw(&state.client, &entry, &api_key, cand).await;
            let st_s = pr.state.clone();
            last_probe = Some(pr.clone());
            if st_s == "ok" || st_s == "mismatch" {
                hit = Some(pr);
                break;
            }
            if matches!(st_s.as_str(), "auth401" | "netfail" | "ratelimit") {
                break;
            }
        }

        if let Some(h) = hit {
            let cat_err = if m_res.code > 0 {
                format!("HTTP {}", m_res.code)
            } else {
                "unavailable".to_string()
            };
            let mut map = state.probe_states.lock().unwrap();
            let st = map.entry(pid.clone()).or_default();
            st.state = if h.state == "mismatch" {
                "degraded".to_string()
            } else {
                "online".to_string()
            };
            st.status_label = if h.state == "mismatch" {
                "SWAP LIVE".to_string()
            } else {
                "LIVE".to_string()
            };
            st.latency_ms = h.ms;
            st.models = cands;
            st.detail = format!(
                "/models returned {}, but Codex POST /responses is LIVE ({}ms) on '{}'.",
                cat_err, h.ms, h.model
            );
            st.model_results.insert(h.model.clone(), h);
            st.checked_at = now_str();
            drop(map);
            push_probe_state(&state, &pid);
            return;
        }

        if let Some(lp) = last_probe {
            if lp.state == "ratelimit" {
                let mut map = state.probe_states.lock().unwrap();
                let st = map.entry(pid.clone()).or_default();
                st.state = "ratelimit".to_string();
                st.status_label = "LIMIT 429".to_string();
                st.latency_ms = lp.ms;
                st.models = cands;
                st.detail = format!(
                    "/models returned HTTP {}, POST /responses returned 429: {}",
                    m_res.code, lp.detail
                );
                st.model_results.insert(lp.model.clone(), lp);
                st.checked_at = now_str();
                drop(map);
                push_probe_state(&state, &pid);
                return;
            }
            fallback_note = format!(" | /responses ({}): {}", lp.model, lp.detail);
        }
    }

    let (st_name, lbl, det) = if m_res.ok {
        if is_html {
            (
                "offline",
                "HTML 200".to_string(),
                format!(
                    "GET /models returned HTML instead of JSON.{}",
                    fallback_note
                ),
            )
        } else {
            (
                "degraded",
                "0 MODELS".to_string(),
                format!("GET /models returned 0 models.{}", fallback_note),
            )
        }
    } else if m_res.code == 401 || m_res.code == 403 {
        (
            "auth",
            format!("AUTH {}", m_res.code),
            format!(
                "Auth {}: {}{}",
                m_res.code,
                extract_error_snippet(&m_res.body, &m_res.error),
                fallback_note
            ),
        )
    } else if m_res.code == 429 {
        (
            "ratelimit",
            "LIMIT 429".to_string(),
            format!(
                "Rate limited (429): {}",
                extract_error_snippet(&m_res.body, &m_res.error)
            ),
        )
    } else if m_res.code > 0 {
        (
            "offline",
            format!("HTTP {}", m_res.code),
            format!(
                "GET /models HTTP {}: {}{}",
                m_res.code,
                extract_error_snippet(&m_res.body, &m_res.error),
                fallback_note
            ),
        )
    } else {
        (
            "offline",
            "OFFLINE".to_string(),
            format!("Network error: {}{}", m_res.error, fallback_note),
        )
    };

    {
        let mut map = state.probe_states.lock().unwrap();
        let st = map.entry(pid.clone()).or_default();
        st.state = st_name.to_string();
        st.status_label = lbl;
        st.latency_ms = m_res.ms;
        st.models.clear();
        st.detail = det;
        st.checked_at = now_str();
    }
    push_probe_state(&state, &pid);
}

pub async fn probe_one_model(state: Arc<AppState>, pid: String, model: String) {
    if crate::anti_luna::blocked(&model, &state.config_snapshot().blocked_models) {
        return;
    }
    let entry = state.config_snapshot().providers.get(&pid).cloned();
    let Some(entry) = entry else { return };
    let api_key = entry
        .keys
        .first()
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if api_key.is_empty() {
        return;
    }

    {
        let mut map = state.probe_states.lock().unwrap();
        let st = map.entry(pid.clone()).or_default();
        st.model_results.insert(
            model.clone(),
            ModelProbeResult {
                model: model.clone(),
                state: "testing".to_string(),
                tag: "...".to_string(),
                code: 0,
                ms: 0,
                served: String::new(),
                mismatch: false,
                detail: format!("Probing {} on POST /v1/responses...", model),
            },
        );
    }
    push_probe_state(&state, &pid);

    let res = test_single_model_raw(&state.client, &entry, &api_key, &model).await;
    {
        let mut map = state.probe_states.lock().unwrap();
        let st = map.entry(pid.clone()).or_default();
        if res.ms > 0 {
            st.latency_ms = res.ms;
        }
        st.checked_at = Local::now().format("%H:%M:%S").to_string();
        st.model_results.insert(model, res);
    }
    push_probe_state(&state, &pid);
}

pub async fn test_provider_models(state: Arc<AppState>, pid: String, run_id: u64) {
    test_provider_models_for_harness(state, pid, run_id, None).await;
}

/// Tests models for a provider. When `harness_kind` is provided (e.g. "deepseek", "codex"),
/// only tests models matching that harness family and preserves cached test results for
/// all other model families on the same provider.
pub async fn test_provider_models_for_harness(
    state: Arc<AppState>,
    pid: String,
    run_id: u64,
    harness_kind: Option<&str>,
) {
    let _permit = state.probe_sem.clone().acquire_owned().await.ok();

    if let Ok(mut set) = state.provider_cancel.lock() {
        set.remove(&pid);
    }

    let cfg = state.config_snapshot();
    let Some(entry) = cfg.providers.get(&pid).cloned() else {
        finish_batch_member(&state, run_id);
        return;
    };
    if cfg.sessions.slots(&pid, &entry).is_some() {
        finish_batch_member(&state, run_id);
        return;
    }

    let api_key = entry
        .keys
        .first()
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if api_key.is_empty() {
        {
            let mut map = state.probe_states.lock().unwrap();
            let st = map.entry(pid.clone()).or_default();
            st.state = "nokey".to_string();
            st.status_label = "NO KEY".to_string();
            st.testing = false;
            st.test_aborted = "No API key".to_string();
            st.checked_at = Local::now().format("%H:%M:%S").to_string();
        }
        push_probe_state(&state, &pid);
        finish_batch_member(&state, run_id);
        return;
    }

    let mut models_to_test = {
        let mut map = state.probe_states.lock().unwrap();
        let st = map.entry(pid.clone()).or_default();
        st.testing = true;
        st.test_aborted.clear();
        if harness_kind.is_none() {
            st.model_results.clear();
        }
        st.models.clone()
    };
    push_probe_state(&state, &pid);

    if models_to_test.is_empty() {
        let base = normalize_base_url(&entry.base_url);
        let url = format!("{}/models", base.trim_end_matches('/'));
        let m_res = invoke_relay_request(
            &state.client,
            &entry,
            &url,
            reqwest::Method::GET,
            &api_key,
            None,
            8,
            false,
            0,
        )
        .await;
        if is_cancelled(&state, &pid, run_id) {
            mark_provider_done(&state, &pid, "Cancelled");
            finish_batch_member(&state, run_id);
            return;
        }
        if m_res.ok && !m_res.body.trim_start().to_lowercase().starts_with("<html") {
            models_to_test = parse_sorted_models(&m_res.body);
        }
        if models_to_test.is_empty() {
            if m_res.code == 401 {
                mark_provider_done(
                    &state,
                    &pid,
                    &format!(
                        "Auth 401: {}",
                        extract_error_snippet(&m_res.body, &m_res.error)
                    ),
                );
                finish_batch_member(&state, run_id);
                return;
            }
            if m_res.code == 0 {
                mark_provider_done(&state, &pid, &format!("Offline: {}", m_res.error));
                finish_batch_member(&state, run_id);
                return;
            }
            let pref = if !entry.default_model.is_empty() {
                entry.default_model.clone()
            } else {
                read_codex_root_value("model", "gpt-6.3-astra")
            };
            models_to_test = fallback_candidates(&pref);
        }
        {
            let mut map = state.probe_states.lock().unwrap();
            let st = map.entry(pid.clone()).or_default();
            st.models = models_to_test.clone();
            st.latency_ms = m_res.ms;
        }
        push_probe_state(&state, &pid);
    }

    if let Some(kind) = harness_kind {
        let fam_only: Vec<String> = models_to_test
            .iter()
            .filter(|m| crate::wiring::matches_harness_family(kind, m))
            .cloned()
            .collect();
        if !fam_only.is_empty() {
            models_to_test = fam_only;
        }
        // Only clear cached results for the subset we are about to re-test
        if let Ok(mut map) = state.probe_states.lock() {
            let st = map.entry(pid.clone()).or_default();
            for m in &models_to_test {
                st.model_results.remove(m);
            }
        }
    }

    models_to_test.retain(|id| !crate::anti_luna::blocked(id, &cfg.blocked_models));
    let total = models_to_test.len();
    let mut consec_429 = 0u32;
    let mut aborted = String::new();

    for (idx, m) in models_to_test.iter().enumerate() {
        if is_cancelled(&state, &pid, run_id) {
            aborted = "Stopped by user".to_string();
            break;
        }
        {
            let mut map = state.probe_states.lock().unwrap();
            let st = map.entry(pid.clone()).or_default();
            st.model_results.insert(
                m.clone(),
                ModelProbeResult {
                    model: m.clone(),
                    state: "testing".to_string(),
                    tag: "...".to_string(),
                    code: 0,
                    ms: 0,
                    served: String::new(),
                    mismatch: false,
                    detail: format!(
                        "Probing {} ({}/{}) on POST /v1/responses...",
                        m,
                        idx + 1,
                        total
                    ),
                },
            );
        }
        push_probe_state(&state, &pid);

        let res = test_single_model_raw(&state.client, &entry, &api_key, m).await;
        let res_state = res.state.clone();
        {
            let mut map = state.probe_states.lock().unwrap();
            let st = map.entry(pid.clone()).or_default();
            if res.ms > 0 {
                st.latency_ms = res.ms;
            }
            st.checked_at = Local::now().format("%H:%M:%S").to_string();
            st.model_results.insert(m.clone(), res);
        }
        push_probe_state(&state, &pid);

        if res_state == "auth401" {
            aborted = "Stopped early: API key rejected (HTTP 401).".to_string();
            break;
        }
        if res_state == "netfail" {
            aborted = "Stopped early: Host unreachable.".to_string();
            break;
        }
        if res_state == "ratelimit" {
            consec_429 += 1;
            if consec_429 >= 5 {
                aborted = "Stopped early after 5 consecutive HTTP 429 rate limits.".to_string();
                break;
            }
            tokio::time::sleep(Duration::from_millis(650)).await;
        } else {
            consec_429 = 0;
            if idx + 1 < total {
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
        }
    }

    mark_provider_done(&state, &pid, &aborted);
    finish_batch_member(&state, run_id);
}

fn mark_provider_done(state: &AppState, pid: &str, aborted: &str) {
    if let Ok(mut set) = state.provider_cancel.lock() {
        set.remove(pid);
    }
    {
        let mut map = state.probe_states.lock().unwrap();
        let st = map.entry(pid.to_string()).or_default();
        st.testing = false;
        st.test_aborted = aborted.to_string();
        st.checked_at = Local::now().format("%H:%M:%S").to_string();
    }
    push_probe_state(state, pid);
}

fn finish_batch_member(state: &AppState, run_id: u64) {
    if run_id == 0 || state.batch_id.load(Ordering::Relaxed) != run_id {
        return;
    }
    let prev = state.batch_remaining.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        state.batch_running.store(false, Ordering::Relaxed);
        state.emit_event("batch_done", json!({ "run_id": run_id }));
    }
}
