pub(crate) mod answer;
mod catalog;
use crate::config::{normalize_base_url, ProviderEntry};
use crate::proxy::{apply_provider_headers, AppState};
use crate::wiring::read_codex_root_value;
use answer::{matches_id, Api, Reply};
use chrono::Local;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::Arc;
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
    run_id > 0
        && (state.batch_cancel.load(Ordering::Relaxed)
            || state.batch_id.load(Ordering::Relaxed) != run_id)
}

fn diagnostic(code: u16) -> &'static str {
    match code {
        401 | 403 => "Check credentials and model access.",
        402 => "Check the account balance.",
        404 | 405 | 415 => "Check the provider address, protocol and model.",
        429 => "Try again after the rate limit resets.",
        500..=599 => "The provider is unavailable.",
        _ => "The provider rejected the request.",
    }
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
    api: Api,
    identity: Reply,
    ok: bool,
    unsupported_endpoint: bool,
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
    let ul = url.split('?').next().unwrap_or(url).to_ascii_lowercase();
    let is_anth = ul.ends_with("/messages")
        || ul.ends_with("/messages/count_tokens")
        || (ul.ends_with("/models") && crate::wire::native_path("messages", entry));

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
        if !api_key.is_empty() {
            if let Ok(value) = reqwest::header::HeaderValue::from_str(api_key) {
                hdrs.insert("x-goog-api-key", value);
            }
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
        if !api_key.is_empty() {
            if let Ok(av) = reqwest::header::HeaderValue::from_str(&format!("Bearer {}", api_key)) {
                hdrs.insert(reqwest::header::AUTHORIZATION, av);
            }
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
    api_key: &str,
    body_json: Option<String>,
    stream_mode: bool,
    retries: usize,
) -> RelayRes {
    // Only catalog requests have no body. Keep timeout and headers in
    // sync with the request instead of supplying them at each call site.
    let (method, timeout_secs) = if body_json.is_some() {
        (reqwest::Method::POST, 15)
    } else {
        (reqwest::Method::GET, 8)
    };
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
                let mut identity = Reply::default();
                if ok && body_json.is_some() {
                    identity.observe_headers(resp.headers());
                }
                let mut unsupported_endpoint = false;
                let body = if !ok {
                    // Inspect the provider's explanation only for negotiation.
                    // Error text may echo credentials; don't return or log it.
                    let detail = if matches!(code, 400 | 403 | 404) {
                        crate::reply::text(resp, 64 << 10).await.unwrap_or_default()
                    } else {
                        String::new()
                    };
                    unsupported_endpoint =
                        crate::proxy::unsupported_endpoint(code, &detail.to_ascii_lowercase());
                    Err(diagnostic(code))
                } else {
                    // A text delta isn't proof of completion. Probes request a
                    // short answer, so read its terminal event within the same
                    // timeout and byte budget, even if the server forces SSE.
                    let limit = if body_json.is_some() {
                        256 << 10
                    } else {
                        4 << 20
                    };
                    crate::reply::text(resp, limit).await
                };
                RelayRes {
                    api: Api::endpoint(url),
                    identity,
                    unsupported_endpoint,
                    ok: ok && body.is_ok(),
                    code,
                    error: body.as_ref().err().copied().unwrap_or("").into(),
                    body: body.unwrap_or_default(),
                    ms: t0.elapsed().as_millis() as u64,
                }
            }
            Err(e) => RelayRes {
                api: Api::endpoint(url),
                identity: Reply::default(),
                ok: false,
                unsupported_endpoint: false,
                code: 0,
                body: String::new(),
                ms: t0.elapsed().as_millis() as u64,
                error: e.without_url().to_string(),
            },
        };

        if res.ok || attempt >= retries || !matches!(res.code, 502..=504) {
            return res;
        }
        attempt += 1;
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
}

/// Liveness requires visible output in the selected format. The provider's
/// model field and compliance with the short prompt are separate observations.
pub(crate) fn probe_answer(api: Api, body: &str, mut reply: Reply) -> Result<Reply, String> {
    if let Ok(value) = serde_json::from_str(body) {
        answer::whole(api, &value, &mut reply)?;
        reply.validate(false)?;
    } else {
        for line in body.lines() {
            if crate::proxy::streams::failure_event(line) {
                return Err("The provider reported a failure.".into());
            }
            if let Some(data) = crate::wire::data_of(line) {
                answer::event(api, data, &mut reply)?;
            }
        }
        reply.validate(true)?;
    }
    Ok(reply)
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
    let m_l = m.to_ascii_lowercase();
    let prefer_anthropic = crate::wire::native_path("messages", entry);
    let prefer_chat = crate::wire::native_path("chat/completions", entry);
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
            api_key,
            Some(
                json!({"contents":[{"parts":[{"text":"Reply with OK."}]}],
            "generationConfig":{"maxOutputTokens":16}})
                .to_string(),
            ),
            false,
            1,
        )
        .await
    } else if prefer_anthropic {
        invoke_relay_request(
            client,
            entry,
            &anth_url,
            api_key,
            Some(anth_payload.clone()),
            false,
            1,
        )
        .await
    } else if prefer_chat {
        invoke_relay_request(
            client,
            entry,
            &chat_url,
            api_key,
            Some(chat_payload.clone()),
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

        let mut res =
            invoke_relay_request(client, entry, &url, api_key, Some(codex_payload), true, 1).await;

        if !res.ok && !res.unsupported_endpoint && matches!(res.code, 400 | 422) {
            let simple_payload = json!({
                "model": m,
                "input": "Reply with OK.",
                "max_output_tokens": 16,
                "stream": false
            })
            .to_string();
            let r2 =
                invoke_relay_request(client, entry, &url, api_key, Some(simple_payload), false, 0)
                    .await;
            if r2.ok || r2.code != res.code {
                res = r2;
            }
        }

        // Only try a different format after an endpoint-specific rejection.
        if !res.ok
            && entry.protocol == "auto"
            && (!entry.stealth_mode || entry.stealth_protocol_retry)
            && res.unsupported_endpoint
        {
            let r_chat = invoke_relay_request(
                client,
                entry,
                &chat_url,
                api_key,
                Some(chat_payload.clone()),
                false,
                0,
            )
            .await;
            if r_chat.ok {
                res = r_chat;
            } else if m_l.contains("claude") && r_chat.unsupported_endpoint {
                let r_anth = invoke_relay_request(
                    client,
                    entry,
                    &anth_url,
                    api_key,
                    Some(anth_payload.clone()),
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
    let tag: String;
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
            match probe_answer(r.api, trimmed, r.identity) {
                Err(reason) => {
                    tag = "ERR".to_string();
                    detail = reason.to_string();
                }
                Ok(reply) => {
                    served = reply.reported;
                    mismatch = !served.is_empty() && !matches_id(&m, &served);
                    let name = if served.is_empty() {
                        "No ID reported"
                    } else {
                        &served
                    };
                    let shape = if reply.text.trim() == "OK" {
                        "Exact OK reply"
                    } else {
                        "Visible text differed from OK"
                    };
                    detail = format!(
                        "{} in {}ms. {shape}. Requested {m}. Reported ID: {name}.",
                        r.api.label(),
                        r.ms
                    );
                    if mismatch {
                        state = "mismatch".into();
                        tag = "ID".into();
                    } else {
                        state = "ok".into();
                        tag = "OK".into();
                    }
                }
            }
        }
    } else if r.code == 401 {
        state = "auth401".to_string();
        tag = "401".to_string();
        detail = format!("Auth 401: {}", r.error);
    } else if r.code == 429 {
        state = "ratelimit".to_string();
        tag = "429".to_string();
        detail = format!("Rate limit 429: {}", r.error);
    } else if r.code > 0 {
        tag = r.code.to_string();
        detail = format!("HTTP {}: {}", r.code, r.error);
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
        let Some(mut map) = state.current_probes(&pid, &cfg) else {
            return;
        };
        let st = map.entry(pid.clone()).or_default();
        st.state = "scanning".to_string();
        st.status_label = "SCANNING".to_string();
        st.detail = "Fetching /v1/models catalog...".to_string();
    }
    push_probe_state(&state, &pid);

    let Some(api_key) = entry.relay_key() else {
        let Some(mut map) = state.current_probes(&pid, &cfg) else {
            return;
        };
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
    };

    let (m_res, mut models) = match catalog::fetch(&state.client, &entry, api_key, || {
        state.current_probes(&pid, &cfg).is_none()
    })
    .await
    {
        Ok(result) => result,
        Err(reason) => {
            let Some(mut map) = state.current_probes(&pid, &cfg) else {
                return;
            };
            let st = map.entry(pid.clone()).or_default();
            st.state = "degraded".into();
            st.status_label = "CATALOG".into();
            st.models.clear();
            st.detail = reason.into();
            st.checked_at = now_str();
            drop(map);
            push_probe_state(&state, &pid);
            return;
        }
    };

    let mut is_html = false;
    if m_res.ok {
        let trim = m_res.body.trim_start().to_lowercase();
        if trim.starts_with("<!doctype") || trim.starts_with("<html") {
            is_html = true;
        } else {
            models.retain(|id| !crate::anti_luna::blocked(id, &cfg.blocked_models));
            if !models.is_empty() {
                let count = models.len();
                let Some(mut map) = state.current_probes(&pid, &cfg) else {
                    return;
                };
                let st = map.entry(pid.clone()).or_default();
                st.state = "online".to_string();
                st.status_label = "CATALOG OK".to_string();
                st.latency_ms = m_res.ms;
                st.models = models;
                st.detail = format!(
                    "Catalog fetched: {} models listed in {}ms. Run 'Test All Models' to verify each model.",
                    count, m_res.ms
                );
                st.checked_at = now_str();
                drop(map);
                push_probe_state(&state, &pid);
                return;
            }
        }
    }

    // Catalog consent is for GET only, including when a gateway omits
    // /models. Test All Models has its own explicit fallback candidates.
    let (st_name, lbl, det) = if m_res.ok {
        if is_html {
            (
                "offline",
                "HTML 200".to_string(),
                "GET /models returned HTML instead of JSON.".to_owned(),
            )
        } else {
            (
                "degraded",
                "0 MODELS".to_string(),
                "No models listed. Use Test All Models for a live test (may use quota).".to_owned(),
            )
        }
    } else if m_res.code == 401 || m_res.code == 403 {
        (
            "auth",
            format!("AUTH {}", m_res.code),
            format!("Auth {}: {}", m_res.code, m_res.error),
        )
    } else if m_res.code == 429 {
        (
            "ratelimit",
            "LIMIT 429".to_string(),
            format!("Rate limited (429): {}", m_res.error),
        )
    } else if m_res.code > 0 {
        (
            "offline",
            format!("HTTP {}", m_res.code),
            format!("GET /models HTTP {}: {}", m_res.code, m_res.error),
        )
    } else {
        (
            "offline",
            "OFFLINE".to_string(),
            format!("Network error: {}", m_res.error),
        )
    };

    {
        let Some(mut map) = state.current_probes(&pid, &cfg) else {
            return;
        };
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

fn record_test(st: &mut ProviderProbeState, model: String, result: ModelProbeResult) {
    if result.ms > 0 {
        st.latency_ms = result.ms;
    }
    if result.state == "ok" {
        st.state = "online".into();
        st.status_label = "LIVE".into();
        st.detail.clone_from(&result.detail);
    }
    st.checked_at = Local::now().format("%H:%M:%S").to_string();
    st.model_results.insert(model, result);
}

pub async fn probe_one_model(state: Arc<AppState>, pid: String, model: String) {
    let cfg = state.config_snapshot();
    if crate::anti_luna::blocked(&model, &cfg.blocked_models) {
        return;
    }
    let entry = cfg.providers.get(&pid).cloned();
    let Some(entry) = entry else { return };
    let Some(api_key) = entry.relay_key() else {
        return;
    };

    {
        let Some(mut map) = state.current_probes(&pid, &cfg) else {
            return;
        };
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
                detail: format!("Testing {}...", model),
            },
        );
    }
    push_probe_state(&state, &pid);

    let res = test_single_model_raw(&state.client, &entry, api_key, &model).await;
    {
        let Some(mut map) = state.current_probes(&pid, &cfg) else {
            return;
        };
        let st = map.entry(pid.clone()).or_default();
        record_test(st, model, res);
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
    let _batch = BatchMember(&state, run_id);
    let _permit = state.probe_sem.clone().acquire_owned().await.ok();

    if let Ok(mut set) = state.provider_cancel.lock() {
        set.remove(&pid);
    }

    let cfg = state.config_snapshot();
    let Some(entry) = cfg.providers.get(&pid).cloned() else {
        return;
    };
    if cfg.sessions.slots(&pid, &entry).is_some() {
        return;
    }

    let Some(api_key) = entry.relay_key() else {
        {
            let Some(mut map) = state.current_probes(&pid, &cfg) else {
                return;
            };
            let st = map.entry(pid.clone()).or_default();
            st.state = "nokey".to_string();
            st.status_label = "NO KEY".to_string();
            st.testing = false;
            st.test_aborted = "No API key".to_string();
            st.checked_at = Local::now().format("%H:%M:%S").to_string();
        }
        push_probe_state(&state, &pid);

        return;
    };

    let mut models_to_test = {
        let Some(mut map) = state.current_probes(&pid, &cfg) else {
            return;
        };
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
        let (m_res, models) = match catalog::fetch(&state.client, &entry, api_key, || {
            is_cancelled(&state, &pid, run_id) || state.current_probes(&pid, &cfg).is_none()
        })
        .await
        {
            Ok(result) => result,
            Err(reason) => {
                mark_provider_done(&state, &cfg, &pid, reason);
                return;
            }
        };
        if is_cancelled(&state, &pid, run_id) {
            mark_provider_done(&state, &cfg, &pid, "Cancelled");

            return;
        }
        models_to_test = models;
        if models_to_test.is_empty() {
            if matches!(m_res.code, 401 | 402 | 429)
                || (m_res.code == 403 && !m_res.unsupported_endpoint)
            {
                mark_provider_done(
                    &state,
                    &cfg,
                    &pid,
                    &format!("HTTP {}: {}", m_res.code, m_res.error),
                );

                return;
            }
            if m_res.code == 0 {
                mark_provider_done(&state, &cfg, &pid, &format!("Offline: {}", m_res.error));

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
            let Some(mut map) = state.current_probes(&pid, &cfg) else {
                return;
            };
            let st = map.entry(pid.clone()).or_default();
            models_to_test.retain(|id| !crate::anti_luna::blocked(id, &cfg.blocked_models));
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
        if let Some(mut map) = state.current_probes(&pid, &cfg) {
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
            let Some(mut map) = state.current_probes(&pid, &cfg) else {
                return;
            };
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
                    detail: format!("Probing {} ({}/{})...", m, idx + 1, total),
                },
            );
        }
        push_probe_state(&state, &pid);

        let res = test_single_model_raw(&state.client, &entry, api_key, m).await;
        let res_state = res.state.clone();
        {
            let Some(mut map) = state.current_probes(&pid, &cfg) else {
                return;
            };
            let st = map.entry(pid.clone()).or_default();
            record_test(st, m.clone(), res);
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

    mark_provider_done(&state, &cfg, &pid, &aborted);
}

fn mark_provider_done(
    state: &AppState,
    cfg: &crate::config::ProxyConfig,
    pid: &str,
    aborted: &str,
) {
    if let Ok(mut set) = state.provider_cancel.lock() {
        set.remove(pid);
    }
    {
        let Some(mut map) = state.current_probes(pid, cfg) else {
            return;
        };
        let st = map.entry(pid.to_string()).or_default();
        st.testing = false;
        st.test_aborted = aborted.to_string();
        st.checked_at = Local::now().format("%H:%M:%S").to_string();
    }
    push_probe_state(state, pid);
}

// Even a cancelled task or an edit during a test must release its batch slot.
struct BatchMember<'a>(&'a AppState, u64);
impl Drop for BatchMember<'_> {
    fn drop(&mut self) {
        let BatchMember(state, run_id) = *self;
        if run_id == 0 || state.batch_id.load(Ordering::Relaxed) != run_id {
            return;
        }
        let prev = state.batch_remaining.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            state.batch_running.store(false, Ordering::Relaxed);
            state.emit_event("batch_done", json!({ "run_id": run_id }));
        }
    }
}

#[cfg(test)]
mod diagnostic_tests {
    use super::catalog::parse_sorted_models;
    use super::*;

    fn probe_answer(api: Api, body: &str) -> Result<Reply, String> {
        super::probe_answer(api, body, Reply::default())
    }

    #[test]
    fn metadata_is_an_observation_and_conflicting_ids_are_unusable() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("x-model", "m".parse().unwrap());
        let mut reply = Reply::default();
        reply.observe_headers(&headers);
        let body =
            r#"{"choices":[{"message":{"content":"OK"}}],"usageMetadata":{"details":"private"}}"#;
        let ok = super::probe_answer(Api::Chat, body, reply).unwrap();
        assert_eq!(ok.reported, "m");
        assert_eq!(ok.foreign_fields, ["usageMetadata"]);
        headers.insert("openai-model", "m-mini".parse().unwrap());
        let mut reply = Reply::default();
        reply.observe_headers(&headers);
        assert!(super::probe_answer(Api::Chat, body, reply).is_err());
    }

    #[test]
    fn only_list_models_from_actual_catalog_entries() {
        for unrelated in [
            r#"{"error":{"id":"not-a-model"},"data":[{"id":"no"}]}"#,
            r#"{"id":"request-id","data":[]}"#,
            r#"{"data":[{"id":"truncated"}"#,
        ] {
            assert!(parse_sorted_models(unrelated).is_empty());
        }
        assert_eq!(
            parse_sorted_models(r#"{"models":[{"name":"models/test"}]}"#),
            ["test"]
        );
    }

    #[test]
    fn exclude_embeddings_and_count_only_gemini_models() {
        let catalog = json!({"models":[
            {"name":"models/embed", "supportedGenerationMethods":["embedContent"]},
            {"name":"models/count", "supportedGenerationMethods":["countTokens"]},
            {"name":"models/chat", "supportedGenerationMethods":["countTokens", "generateContent"]},
            {"name":"models/legacy"}
        ]});
        assert_eq!(
            parse_sorted_models(&catalog.to_string()),
            ["chat", "legacy"]
        );
    }

    #[test]
    fn reported_ids_allow_dates_but_preserve_releases_and_variants() {
        assert!(matches_id(
            "vendor/claude-opus-4.8",
            "claude-opus-4-8-20261201"
        ));
        assert!(matches_id("GPT-5.4:free", "openai/gpt-5-4-2026-12-01"));
        for variant in ["m-mini", "m:lite", "m-pro", "m-1", "m-0123"] {
            assert!(!matches_id("m", variant));
        }
    }

    #[test]
    fn native_text_only_and_refusals_on_all_four_formats() {
        for (api, valid, invalid) in [
            (
                Api::Chat,
                json!({"choices":[{"message":{"content":"OK","reasoning_content":"private"}}]}),
                json!({"choices":[{"message":{"content":"OK","refusal":"filtered"}}]}),
            ),
            (
                Api::Responses,
                json!({"output":[{"type":"reasoning","text":"private"},{"type":"message","content":[{"type":"output_text","text":"OK"}]}]}),
                json!({"output":[{"type":"message","content":[{"type":"output_text","text":"OK"},{"type":"refusal"}]}]}),
            ),
            (
                Api::Messages,
                json!({"content":[{"type":"thinking","text":"private"},{"type":"text","text":"OK"}]}),
                json!({"content":[{"type":"text","text":"OK"}],"stop_reason":"refusal"}),
            ),
            (
                Api::Gemini,
                json!({"candidates":[{"content":{"parts":[{"thought":true,"text":"private"},{"text":"OK"}]}}]}),
                json!({"candidates":[{"content":{"parts":[{"text":"OK"}]},"finishReason":"SAFETY"}]}),
            ),
        ] {
            let good = probe_answer(api, &valid.to_string()).unwrap();
            assert_eq!(good.text, "OK");
            assert!(good.reported.is_empty());
            assert!(probe_answer(api, &invalid.to_string()).is_err());
        }
        for (api, body) in [
            (Api::Chat, r#"{"choices":[{"message":{"content":"  "}}]}"#),
            (Api::Chat, r#"{"choices":[{}]}"#),
            (
                Api::Messages,
                r#"{"role":"user","content":[{"type":"text","text":"OK"}]}"#,
            ),
            (
                Api::Responses,
                r#"{"model":"m","output":[{"type":"reasoning"}]}"#,
            ),
            (
                Api::Responses,
                r#"{"status":"incomplete","output_text":"OK"}"#,
            ),
            (
                Api::Gemini,
                r#"{"candidates":[{"content":{"parts":[{"thought":true,"text":"OK"}]}}]}"#,
            ),
        ] {
            assert!(probe_answer(api, body).is_err(), "{body}");
        }
    }

    #[test]
    fn unusable_streams_cannot_vote_even_after_visible_text() {
        for (api, first, last) in [
            (
                Api::Chat,
                json!({"choices":[{"delta":{"content":"OK"}}]}),
                json!({"choices":[{"finish_reason":"length"}]}),
            ),
            (
                Api::Responses,
                json!({"type":"response.output_text.delta","delta":"OK"}),
                json!({"type":"response.incomplete"}),
            ),
            (
                Api::Messages,
                json!({"type":"content_block_delta","delta":{"text":"OK"}}),
                json!({"type":"message_delta","delta":{"stop_reason":"refusal"}}),
            ),
            (
                Api::Gemini,
                json!({"candidates":[{"content":{"parts":[{"text":"OK"}]}}]}),
                json!({"candidates":[{"finishReason":"MAX_TOKENS"}]}),
            ),
        ] {
            let body = format!("data: {first}\n\ndata: {last}\n\ndata: {{\"type\":\"message_stop\"}}\n\ndata: [DONE]\n");
            assert!(probe_answer(api, &body).is_err(), "{body}");
        }
        let first = "data: {\"model\":\"m\",\"choices\":[{\"delta\":{\"content\":\"OK\"}}]}\n";
        for bad in ["bad-json", r#"{"model":"m-mini"}"#] {
            assert!(probe_answer(Api::Chat, &format!("{first}data: {bad}\ndata: [DONE]")).is_err());
        }
    }

    #[test]
    fn distinguish_real_replies_from_empty_or_interrupted_http_200() {
        let prefix =
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"response.failed\"}\n";
        assert!(probe_answer(Api::Responses, prefix).is_err());
        assert!(probe_answer(
            Api::Responses,
            &format!("{prefix}data: {{\"type\":\"response.cancelled\"}}\n")
        )
        .is_err());
        assert!(probe_answer(
            Api::Responses,
            &format!("{prefix}event: error\ndata: {{}}\ndata: [DONE]\n")
        )
        .is_err());
        assert_eq!(probe_answer(Api::Responses, &format!("{prefix}data: {{\"type\":\"response.completed\",\"response\":{{\"model\":\"m\"}}}}")).unwrap().reported, "m");
        for invalid in [
            "data: [DONE]",
            "not-json",
            r#"{"data":[]}"#,
            r#"{"error":{},"model":"m"}"#,
        ] {
            assert!(probe_answer(Api::Responses, invalid).is_err(), "{invalid}");
        }
    }
}
