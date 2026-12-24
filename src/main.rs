#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agents_md;
mod anti_luna;
mod wire;
mod cc_switch;
mod changelog;
mod config;
mod features;
mod geo;
mod live;
mod notices;
mod overlay;
mod probe;
mod providers;
mod proxy;
mod tray;
mod usage_sync;
mod updater;
mod wiring;

use crate::anti_luna::is_luna_model;
use crate::config::{
    base_local_url, clean_url_suffix, codex_backup_path, codex_config_path,
    is_auto_start_enabled, load_config, local_host, local_port, normalize_base_url_with,
    read_trace_tail, resolve_provider_display_name, resolved_update_repo, save_config,
    set_auto_start, set_user_env_var, slugify_provider_id, ProviderEntry, ProxyConfig,
    DEFAULT_URL_SUFFIX,
};
use crate::updater::{
    check_latest_release, download_and_stage_update, is_valid_repo_slug, ApplyUpdateReq,
    APP_VERSION,
};
use crate::features::{
    check_provider_balance, clear_env_conflicts, scan_env_conflicts, speedtest_provider_mirrors,
    verify_model_identity,
};
use crate::probe::{
    probe_one_model, scan_provider_catalog, test_provider_models, ProviderProbeState,
};
use crate::providers::{builtin_order_index, merge_builtin_providers};
use crate::proxy::AppState;
use crate::usage_sync::UsageQuery;
use crate::wiring::{
    restore_codex_backup, wire_claude_code, wire_cli_env, wire_codex, wire_deepseek_harness,
    wire_gemini_cli, wire_opencode,
};

use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{header, HeaderMap, Method, StatusCode, Uri};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use bytes::Bytes;
use futures_util::stream::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

const DASHBOARD_HTML: &str = include_str!("../ui/index.html");
const DASHBOARD_FX_CSS: &str = include_str!("../ui/fx.css");
const DASHBOARD_FX_JS: &str = include_str!("../ui/fx.js");
const EXA_HTML: &str = include_str!("../ui/exa.html");
const EXA_CSS: &str = include_str!("../ui/exa.css");
const EXA_JS: &str = include_str!("../ui/exa.js");
const BRAND_ICONS: &str = include_str!("../ui/brands.svg");
pub(crate) const FAVICON_ICO: &[u8] = include_bytes!("../assets/icon.ico");
const ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

// ---------------------------------------------------------------------------
// Proxy Route Handlers
// ---------------------------------------------------------------------------
async fn route_named_provider(
    State(state): State<Arc<AppState>>,
    Path((provider_id, subpath)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    wire::serve(state, Some(provider_id), subpath, method, uri, headers, body).await
}

async fn route_default_provider(
    State(state): State<Arc<AppState>>,
    Path(subpath): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    wire::serve(state, None, subpath, method, uri, headers, body).await
}

async fn route_named_gemini_models(
    State(state): State<Arc<AppState>>,
    Path((provider_id, subpath)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    wire::serve(
        state,
        Some(provider_id),
        format!("models/{subpath}"),
        method,
        uri,
        headers,
        body,
    )
    .await
}

async fn route_default_gemini_models(
    State(state): State<Arc<AppState>>,
    Path(subpath): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    wire::serve(state, None, format!("models/{subpath}"), method, uri, headers, body).await
}

// ---------------------------------------------------------------------------
// Dashboard UI & SSE Stream
// ---------------------------------------------------------------------------
async fn serve_dashboard() -> impl IntoResponse {
    (
        [(header::CACHE_CONTROL, "no-cache")],
        Html(DASHBOARD_HTML),
    )
}

async fn serve_fx_css() -> impl IntoResponse {
    (
        [(header::CACHE_CONTROL, "no-cache"), (header::CONTENT_TYPE, "text/css; charset=utf-8")],
        DASHBOARD_FX_CSS,
    )
}

async fn serve_brand_icons() -> impl IntoResponse {
    (
        [(header::CACHE_CONTROL, "no-cache"), (header::CONTENT_TYPE, "image/svg+xml")],
        BRAND_ICONS,
    )
}

async fn serve_fx_js() -> impl IntoResponse {
    (
        [(header::CACHE_CONTROL, "no-cache"), (header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        DASHBOARD_FX_JS,
    )
}

/// The page inside the desktop overlay.
async fn serve_exa() -> impl IntoResponse {
    ([(header::CACHE_CONTROL, "no-cache")], Html(EXA_HTML))
}

async fn serve_exa_css() -> impl IntoResponse {
    ([(header::CACHE_CONTROL, "no-cache"), (header::CONTENT_TYPE, "text/css; charset=utf-8")], EXA_CSS)
}

async fn serve_exa_js() -> impl IntoResponse {
    ([(header::CACHE_CONTROL, "no-cache"), (header::CONTENT_TYPE, "text/javascript; charset=utf-8")], EXA_JS)
}

/// Context window use per tool. Reads session logs, so it runs off the async threads.
async fn api_context(State(state): State<Arc<AppState>>) -> Json<Value> {
    let snap = tokio::task::spawn_blocking(move || live::context_snapshot(&state)).await;
    Json(snap.unwrap_or_else(|_| json!({ "ok": false, "services": [] })))
}

async fn api_load(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(live::load_snapshot(&state))
}

#[derive(Deserialize)]
struct ChangelogQuery {
    refresh: Option<u8>,
}

async fn api_changelog(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ChangelogQuery>,
) -> Json<Value> {
    let repo = resolved_update_repo(&state.config_snapshot().update_repo);
    Json(changelog::changelog(&state.client, &repo, q.refresh == Some(1)).await)
}

#[derive(Deserialize)]
struct LocationsQuery {
    all: Option<u8>,
    refresh: Option<u8>,
}

async fn api_locations(
    State(state): State<Arc<AppState>>,
    Query(q): Query<LocationsQuery>,
) -> Json<Value> {
    let cfg = state.config_snapshot();
    Json(geo::locations(&state.client, &cfg, q.all == Some(1), q.refresh == Some(1)).await)
}

async fn api_notices() -> Json<Value> {
    Json(notices::snapshot())
}

#[derive(Deserialize)]
struct NoticeShownReq {
    id: i64,
}

async fn api_notice_shown(Json(req): Json<NoticeShownReq>) -> Json<Value> {
    overlay::mark_shown(req.id);
    Json(json!({ "ok": true }))
}

#[derive(Deserialize)]
struct NoticeOpenReq {
    #[serde(default)]
    pid: String,
}

/// A click on the overlay: bring up the dashboard at that provider.
async fn api_notice_open(
    State(state): State<Arc<AppState>>,
    Json(req): Json<NoticeOpenReq>,
) -> Json<Value> {
    state.emit_event("open", json!({ "pid": req.pid }));
    tokio::task::spawn_blocking(launch_app_window);
    Json(json!({ "ok": true }))
}

async fn api_check_now(State(state): State<Arc<AppState>>) -> Json<Value> {
    tokio::spawn(notices::check(state, true));
    Json(json!({ "ok": true }))
}

async fn api_health() -> Json<Value> {
    Json(json!({ "ok": true, "app": "exo-switch", "version": APP_VERSION }))
}

#[derive(Deserialize)]
struct UpdateCheckQuery {
    repo: Option<String>,
}

async fn api_update_check(
    State(state): State<Arc<AppState>>,
    Query(q): Query<UpdateCheckQuery>,
) -> Json<Value> {
    let cfg_snap = state.config_snapshot();
    let repo = q
        .repo
        .as_deref()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| resolved_update_repo(&cfg_snap.update_repo));
    let res = check_latest_release(&state.client, &repo).await;
    Json(serde_json::to_value(res).unwrap_or_else(|_| json!({ "ok": false, "state": "error" })))
}

async fn api_update_apply(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ApplyUpdateReq>,
) -> Json<Value> {
    match download_and_stage_update(&state.client, &req).await {
        Ok(res) => {
            let restarting = res.restarting;
            let payload = serde_json::to_value(&res)
                .unwrap_or_else(|_| json!({ "ok": true, "status": "applying" }));
            if restarting {
                state.flush_usage_stats();
                tokio::spawn(async {
                    tokio::time::sleep(Duration::from_millis(650)).await;
                    std::process::exit(0);
                });
            }
            Json(payload)
        }
        Err(msg) => Json(json!({
            "ok": false,
            "status": "error",
            "message": msg,
        })),
    }
}

async fn serve_favicon() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "image/x-icon"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        FAVICON_ICO,
    )
}

async fn serve_icon_png() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        ICON_PNG,
    )
}

async fn api_events(
    State(state): State<Arc<AppState>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = state.events_tx.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(text) => Some(Ok(Event::default().data(text))),
        Err(_) => None,
    });
    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(20))
            .text("ping"),
    )
}

// ---------------------------------------------------------------------------
// Unified State & Config APIs
// ---------------------------------------------------------------------------
async fn api_state(State(state): State<Arc<AppState>>) -> Json<Value> {
    let cfg_snap = state.config_snapshot();
    let codex_pid = {
        let mut w = state.codex_watcher.lock().unwrap();
        w.read_codex_provider(&cfg_snap).0.unwrap_or_default()
    };
    let probe_snap = state.probe_states.lock().unwrap().clone();

    let mut pids: Vec<String> = cfg_snap.providers.keys().cloned().collect();
    pids.sort_by(|a, b| {
        builtin_order_index(a)
            .cmp(&builtin_order_index(b))
            .then_with(|| a.to_lowercase().cmp(&b.to_lowercase()))
    });

    let mut provs_out = Vec::with_capacity(pids.len());
    for pid in pids {
        if let Some(entry) = cfg_snap.providers.get(&pid) {
            let keys_count = entry.keys.iter().filter(|k| !k.trim().is_empty()).count();
            let probe = probe_snap.get(&pid).cloned().unwrap_or_default();
            provs_out.push(json!({
                "id": pid,
                "name": resolve_provider_display_name(&pid, Some(entry)),
                "sub": entry.sub,
                "base_url": entry.base_url,
                "env_key": entry.env_key,
                "accent": if entry.accent.is_empty() { "#E86A33" } else { &entry.accent },
                "key_count": keys_count,
                "default_model": entry.default_model,
                "fallback_model": entry.fallback_model,
                "extra_headers": entry.extra_headers,
                "protocol": if entry.protocol.is_empty() { "auto" } else { &entry.protocol },
                "mirror_urls": entry.mirror_urls,
                "url_suffix": entry.url_suffix,
                "agents_md": !entry.agents_md.trim().is_empty(),
                "agents_md_models": entry
                    .model_agents_md
                    .iter()
                    .filter(|(_, note)| !note.trim().is_empty())
                    .map(|(model, _)| model)
                    .collect::<Vec<_>>(),
                "is_default": pid == cfg_snap.default_provider,
                "is_codex_active": pid == codex_pid,
                "route": format!("/p/{}/v1", pid),
                "probe": probe,
            }));
        }
    }

    Json(json!({
        "version": APP_VERSION,
        "local_url": base_local_url(),
        "enabled": state.enabled.load(Ordering::Relaxed),
        "onboarding_seen": cfg_snap.onboarding_seen,
        "auto_start": is_auto_start_enabled(),
        "has_codex_backup": codex_backup_path().exists(),
        "default_provider": cfg_snap.default_provider,
        "codex_active_provider": codex_pid,
        "wire_via_proxy": cfg_snap.wire_via_proxy,
        "restart_codex_on_switch": cfg_snap.restart_codex_on_switch,
        "settings": {
            "cooldown_seconds": cfg_snap.cooldown_seconds,
            "turn_limit_max": cfg_snap.turn_limit_max,
            "turn_limit_keep_recent": cfg_snap.turn_limit_keep_recent,
            "max_retries": cfg_snap.max_retries,
            "auto_failover": cfg_snap.auto_failover,
            "strict_model_failover": cfg_snap.strict_model_failover,
            "failover_queue": cfg_snap.failover_queue,
            "circuit_failure_threshold": cfg_snap.circuit_failure_threshold,
            "circuit_cooldown_seconds": cfg_snap.circuit_cooldown_seconds,
            "key_rotation_enabled": cfg_snap.key_rotation_enabled,
            "key_failure_cooldown_seconds": cfg_snap.key_failure_cooldown_seconds,
            "privacy_filter_enabled": cfg_snap.privacy_filter_enabled,
            "update_repo": resolved_update_repo(&cfg_snap.update_repo),
            "notify_luna": cfg_snap.notify_luna,
            "exa_overlay": cfg_snap.exa_overlay,
            "auto_check": cfg_snap.auto_check,
        },
        "codex_config_path": codex_config_path().to_string_lossy(),
        "total_requests": state.total_requests.load(Ordering::Relaxed),
        "total_actual_calls": state.total_actual_calls.load(Ordering::Relaxed),
        "in_progress": state.in_progress.load(Ordering::Relaxed),
        "failed_requests": state.failed_requests.load(Ordering::Relaxed),
        "total_errors": state.total_errors.load(Ordering::Relaxed),
        "luna_blocks": state.luna_blocks.load(Ordering::Relaxed),
        "secrets_redacted": state.secrets_redacted.load(Ordering::Relaxed),
        "total_input_tokens": state.total_input_tokens.load(Ordering::Relaxed),
        "total_output_tokens": state.total_output_tokens.load(Ordering::Relaxed),
        "total_cached_tokens": state.total_cached_tokens.load(Ordering::Relaxed),
        "batch_running": state.batch_running.load(Ordering::Relaxed),
        "breakers": state.circuit_breaker.snapshot(),
        "providers": provs_out,
        "model_usage": state.model_usage_snapshot(),
        "token_analytics": state.token_analytics_snapshot(),
        "activity": state.activity_snapshot(),
        "trace": read_trace_tail(80),
    }))
}

#[derive(Deserialize)]
struct ToggleReq {
    enabled: Option<bool>,
}

async fn api_trace() -> Json<Value> {
    Json(json!({ "ok": true, "lines": read_trace_tail(150) }))
}

async fn api_toggle(
    State(state): State<Arc<AppState>>,
    body: Option<Json<ToggleReq>>,
) -> Json<Value> {
    let next = match body.and_then(|b| b.enabled) {
        Some(v) => {
            state.enabled.store(v, Ordering::Relaxed);
            v
        }
        None => {
            let cur = state.enabled.load(Ordering::Relaxed);
            state.enabled.store(!cur, Ordering::Relaxed);
            !cur
        }
    };
    state.emit_event("proxy_toggle", json!({ "enabled": next }));
    Json(json!({ "ok": true, "enabled": next }))
}

#[derive(Deserialize)]
struct SettingsReq {
    cooldown_seconds: Option<u64>,
    turn_limit_max: Option<usize>,
    turn_limit_keep_recent: Option<usize>,
    max_retries: Option<usize>,
    wire_via_proxy: Option<bool>,
    restart_codex_on_switch: Option<bool>,
    auto_failover: Option<bool>,
    strict_model_failover: Option<bool>,
    failover_queue: Option<Vec<String>>,
    circuit_failure_threshold: Option<u32>,
    circuit_cooldown_seconds: Option<u64>,
    key_rotation_enabled: Option<bool>,
    key_failure_cooldown_seconds: Option<u64>,
    privacy_filter_enabled: Option<bool>,
    update_repo: Option<String>,
    notify_luna: Option<bool>,
    exa_overlay: Option<bool>,
    auto_check: Option<notices::AutoCheck>,
}

async fn api_settings(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SettingsReq>,
) -> Json<Value> {
    state.update_config(|cfg| {
        if let Some(v) = req.cooldown_seconds {
            cfg.cooldown_seconds = v.clamp(5, 600);
        }
        if let Some(v) = req.turn_limit_max {
            // 0 turns history trimming off.
            cfg.turn_limit_max = if v == 0 { 0 } else { v.clamp(10, 500) };
        }
        if let Some(v) = req.turn_limit_keep_recent {
            cfg.turn_limit_keep_recent = if v == 0 { 0 } else { v.clamp(4, 200) };
        }
        if let Some(v) = req.max_retries {
            cfg.max_retries = v.clamp(1, 50);
        }
        if let Some(v) = req.wire_via_proxy {
            cfg.wire_via_proxy = v;
        }
        if let Some(v) = req.restart_codex_on_switch {
            cfg.restart_codex_on_switch = v;
        }
        if let Some(v) = req.auto_failover {
            cfg.auto_failover = v;
        }
        if let Some(v) = req.strict_model_failover {
            cfg.strict_model_failover = v;
        }
        if let Some(queue) = req.failover_queue {
            let mut clean = Vec::new();
            for pid in queue {
                let id = pid.trim().to_string();
                if !id.is_empty() && cfg.providers.contains_key(&id) && !clean.contains(&id) {
                    clean.push(id);
                }
            }
            cfg.failover_queue = clean;
        }
        if let Some(v) = req.circuit_failure_threshold {
            cfg.circuit_failure_threshold = v.clamp(1, 20);
        }
        if let Some(v) = req.circuit_cooldown_seconds {
            cfg.circuit_cooldown_seconds = v.clamp(10, 600);
        }
        if let Some(v) = req.key_rotation_enabled {
            cfg.key_rotation_enabled = v;
        }
        if let Some(v) = req.key_failure_cooldown_seconds {
            cfg.key_failure_cooldown_seconds = v.clamp(30, 86_400);
        }
        if let Some(v) = req.notify_luna {
            cfg.notify_luna = v;
        }
        if let Some(v) = req.exa_overlay {
            cfg.exa_overlay = v;
        }
        if let Some(mut plan) = req.auto_check {
            plan.minutes = plan.minutes.clamp(5, 24 * 60);
            plan.providers.retain(|p| cfg.providers.contains_key(p));
            plan.providers.dedup();
            cfg.auto_check = plan;
        }
        if let Some(v) = req.privacy_filter_enabled {
            cfg.privacy_filter_enabled = v;
        }
        if let Some(repo) = req.update_repo {
            let trimmed = repo.trim().to_string();
            if trimmed.is_empty() || is_valid_repo_slug(&trimmed) {
                cfg.update_repo = trimmed;
            }
        }
        let _ = save_config(cfg);
    });
    Json(json!({ "ok": true }))
}

async fn api_onboarding_seen(State(state): State<Arc<AppState>>) -> Json<Value> {
    state.update_config(|cfg| {
        cfg.onboarding_seen = true;
        let _ = save_config(cfg);
    });
    Json(json!({ "ok": true }))
}

async fn api_restore_presets(State(state): State<Arc<AppState>>) -> Json<Value> {
    let count = state.update_config(|cfg| {
        merge_builtin_providers(cfg);
        let _ = save_config(cfg);
        cfg.providers.len()
    });
    Json(json!({ "ok": true, "count": count }))
}

async fn api_breakers_reset(State(state): State<Arc<AppState>>) -> Json<Value> {
    state.circuit_breaker.reset_all();
    Json(json!({ "ok": true }))
}

async fn api_usage_analytics(
    State(state): State<Arc<AppState>>,
    Query(q): Query<UsageQuery>,
) -> Json<Value> {
    let st = state.clone();
    let res = tokio::task::spawn_blocking(move || st.usage_sync.query(&q))
        .await
        .unwrap_or_else(|_| json!({ "ok": false }));
    Json(res)
}

async fn api_usage_sync(State(state): State<Arc<AppState>>) -> Json<Value> {
    let st = state.clone();
    let (files, events, synced_at) = tokio::task::spawn_blocking(move || st.usage_sync.sync_if_needed(true))
        .await
        .unwrap_or((0, 0, String::new()));
    Json(json!({
        "ok": true,
        "files_scanned": files,
        "total_events": events,
        "synced_at": synced_at,
    }))
}

async fn api_usage_reset(State(state): State<Arc<AppState>>) -> Json<Value> {
    state.reset_usage_stats();
    Json(json!({ "ok": true }))
}

async fn api_get_provider(
    State(state): State<Arc<AppState>>,
    Path(pid): Path<String>,
) -> Response {
    let cfg = state.config_snapshot();
    if let Some(entry) = cfg.providers.get(&pid) {
        let mut val = serde_json::to_value(entry).unwrap_or_default();
        if let Some(map) = val.as_object_mut() {
            map.insert("id".to_string(), Value::String(pid));
        }
        (StatusCode::OK, Json(val)).into_response()
    } else {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Provider not found" })),
        )
            .into_response()
    }
}

#[derive(Deserialize)]
struct SaveProviderReq {
    id: Option<String>,
    name: String,
    sub: Option<String>,
    base_url: String,
    env_key: Option<String>,
    accent: Option<String>,
    keys: Option<Value>,
    default_model: Option<String>,
    fallback_model: Option<String>,
    extra_headers: Option<BTreeMap<String, String>>,
    protocol: Option<String>,
    mirror_urls: Option<Value>,
    /// Provider-wide AGENTS.md notes. Left out, the provider keeps the ones it has.
    agents_md: Option<String>,
    /// The path the base URL ends in. Left out, the provider keeps its own.
    url_suffix: Option<String>,
}

fn parse_string_lines_or_array(
    val: Option<Value>,
    normalize_urls: bool,
    suffix: &str,
) -> Option<Vec<String>> {
    let raw: Vec<String> = match val? {
        Value::String(s) => s
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect(),
        Value::Array(arr) => arr
            .into_iter()
            .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Vec::new(),
    };
    if !normalize_urls {
        return Some(raw);
    }
    let mut out = Vec::new();
    for item in raw {
        let u = normalize_base_url_with(&item, suffix);
        if !u.is_empty() && !out.contains(&u) {
            out.push(u);
        }
    }
    Some(out)
}

async fn api_save_provider(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SaveProviderReq>,
) -> Response {
    let name = req.name.trim().to_string();
    let pid = req
        .id
        .as_deref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| slugify_provider_id(&name));

    // The suffix is what the base URL is expected to end in. Left out, the
    // provider keeps the one it had.
    let url_suffix = match req.url_suffix.as_deref() {
        Some(raw) => match clean_url_suffix(raw) {
            Ok(suffix) => Some(suffix),
            Err(message) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "message": message })),
                )
                    .into_response()
            }
        },
        None => None,
    };
    let url_suffix = url_suffix.unwrap_or_else(|| {
        state
            .config_snapshot()
            .providers
            .get(&pid)
            .map(|p| p.url_suffix.clone())
            .unwrap_or_else(|| DEFAULT_URL_SUFFIX.to_string())
    });

    let base_url = normalize_base_url_with(&req.base_url, &url_suffix);
    if name.is_empty() || base_url.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "message": "Provider name and Base URL are required." })),
        )
            .into_response();
    }

    let keys = parse_string_lines_or_array(req.keys, false, "").unwrap_or_default();
    let mirrors_opt = parse_string_lines_or_array(req.mirror_urls, true, &url_suffix);

    let mut fallback = req.fallback_model.unwrap_or_default().trim().to_string();
    if is_luna_model(&fallback) {
        fallback.clear();
    }

    let agents_md = match req.agents_md.as_deref() {
        Some(text) => match crate::agents_md::clean_note(text) {
            Ok(text) => Some(text),
            Err(message) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "message": message })),
                )
                    .into_response()
            }
        },
        None => None,
    };

    let env_sync = state.update_config(|cfg| {
        let prev = cfg.providers.get(&pid).cloned();
        let env_key = req
            .env_key
            .filter(|s| !s.trim().is_empty())
            .or_else(|| prev.as_ref().map(|p| p.env_key.clone()))
            .unwrap_or_else(|| format!("{}_API_KEY", pid.to_uppercase()));
        let sub = req
            .sub
            .filter(|s| !s.trim().is_empty())
            .or_else(|| prev.as_ref().map(|p| p.sub.clone()))
            .unwrap_or_else(|| format!("{} - Custom", crate::config::extract_host(&base_url)));
        let accent = req
            .accent
            .filter(|s| !s.trim().is_empty())
            .or_else(|| prev.as_ref().map(|p| p.accent.clone()))
            .unwrap_or_else(|| "#E86A33".to_string());
        let default_model = req
            .default_model
            .or_else(|| prev.as_ref().map(|p| p.default_model.clone()))
            .unwrap_or_default();
        let extra_headers = req
            .extra_headers
            .or_else(|| prev.as_ref().map(|p| p.extra_headers.clone()))
            .unwrap_or_default();
        let protocol_raw = req
            .protocol
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .or_else(|| prev.as_ref().map(|p| p.protocol.clone()))
            .unwrap_or_else(|| "auto".to_string());
        let protocol = match protocol_raw.as_str() {
            "responses" | "chat_completions" | "anthropic" | "gemini" => protocol_raw,
            _ => "auto".to_string(),
        };
        let mirror_urls = mirrors_opt
            .or_else(|| prev.as_ref().map(|p| p.mirror_urls.clone()))
            .unwrap_or_default();
        let agents_md = agents_md
            .or_else(|| prev.as_ref().map(|p| p.agents_md.clone()))
            .unwrap_or_default();
        // Per-model notes have an editor of their own; this payload never carries them.
        let model_agents_md = prev
            .as_ref()
            .map(|p| p.model_agents_md.clone())
            .unwrap_or_default();

        let primary_key = keys.first().cloned().unwrap_or_default();
        let env_pair = (env_key.clone(), crate::config::credential_token(&primary_key).to_string());

        cfg.providers.insert(
            pid.clone(),
            ProviderEntry {
                name,
                sub,
                base_url,
                env_key,
                accent,
                keys,
                default_model,
                fallback_model: fallback,
                extra_headers,
                protocol,
                mirror_urls,
                agents_md,
                model_agents_md,
                url_suffix,
            },
        );
        if cfg.default_provider.is_empty() {
            cfg.default_provider = pid.clone();
        }
        let _ = save_config(cfg);
        env_pair
    });

    set_user_env_var(&env_sync.0, &env_sync.1);

    {
        let mut map = state.probe_states.lock().unwrap();
        map.entry(pid.clone())
            .or_insert_with(ProviderProbeState::default);
    }

    let st_clone = state.clone();
    let pid_clone = pid.clone();
    tokio::spawn(async move {
        scan_provider_catalog(st_clone, pid_clone).await;
    });

    (StatusCode::OK, Json(json!({ "ok": true, "id": pid }))).into_response()
}

#[derive(Deserialize, Default)]
struct AgentsMdReq {
    /// A model id, for that model's note. Left out: the provider-wide note.
    model: Option<String>,
    text: Option<String>,
}

/// Sets or clears one AGENTS.md note on a provider: the provider-wide one, or
/// a single model's when `model` is given. Nothing else about the provider is
/// touched, so there is no catalog scan and no key re-sync.
async fn api_set_agents_md(
    State(state): State<Arc<AppState>>,
    Path(pid): Path<String>,
    body: Option<Json<AgentsMdReq>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let outcome = state.update_config(|cfg| match cfg.providers.get_mut(&pid) {
        None => Err((StatusCode::NOT_FOUND, "Provider not found".to_string())),
        Some(entry) => {
            let set = crate::agents_md::set_note(
                entry,
                req.model.as_deref(),
                req.text.as_deref().unwrap_or_default(),
            );
            if set.is_ok() {
                let _ = save_config(cfg);
            }
            set.map_err(|message| (StatusCode::BAD_REQUEST, message))
        }
    });
    match outcome {
        Ok(set) => (StatusCode::OK, Json(json!({ "ok": true, "set": set }))).into_response(),
        Err((status, message)) => {
            (status, Json(json!({ "ok": false, "message": message }))).into_response()
        }
    }
}

async fn api_delete_provider(
    State(state): State<Arc<AppState>>,
    Path(pid): Path<String>,
) -> Response {
    let removed = state.update_config(|cfg| {
        if cfg.providers.remove(&pid).is_none() {
            return false;
        }
        cfg.failover_queue.retain(|x| x != &pid);
        if cfg.default_provider == pid {
            cfg.default_provider = cfg.providers.keys().next().cloned().unwrap_or_default();
        }
        let _ = save_config(cfg);
        true
    });
    if !removed {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "message": "Not found" })),
        )
            .into_response();
    }
    if let Ok(mut m) = state.probe_states.lock() {
        m.remove(&pid);
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

async fn api_set_default(
    State(state): State<Arc<AppState>>,
    Path(pid): Path<String>,
) -> Response {
    let found = state.update_config(|cfg| {
        if !cfg.providers.contains_key(&pid) {
            return false;
        }
        cfg.default_provider = pid.clone();
        let _ = save_config(cfg);
        true
    });
    if !found {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "message": "Provider not found" })),
        )
            .into_response();
    }
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "default_provider": pid })),
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// Tier 1 & Tier 2 Feature Endpoints (Balance, Speedtest, Identity, Export/Import, Env, AutoStart)
// ---------------------------------------------------------------------------
async fn api_balance(State(state): State<Arc<AppState>>, Path(pid): Path<String>) -> Response {
    let entry = {
        let cfg = state.config_snapshot();
        cfg.providers.get(&pid).cloned()
    };
    let Some(entry) = entry else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "display": "Not found", "detail": "Provider not found" })),
        )
            .into_response();
    };
    let res = check_provider_balance(&state.client, &entry).await;
    (StatusCode::OK, Json(res)).into_response()
}

#[derive(Deserialize, Default)]
struct SpeedtestReq {
    promote: Option<bool>,
    /// Test a single address instead of the primary and all mirrors.
    only: Option<String>,
}

async fn api_speedtest(
    State(state): State<Arc<AppState>>,
    Path(pid): Path<String>,
    body: Option<Json<SpeedtestReq>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let entry = {
        let cfg = state.config_snapshot();
        cfg.providers.get(&pid).cloned()
    };
    let Some(mut entry) = entry else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "message": "Provider not found" })),
        )
            .into_response();
    };
    if let Some(url) = &req.only {
        // Only addresses saved for this provider: the request carries its key.
        if *url != entry.base_url && !entry.mirror_urls.contains(url) {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "message": "Unknown address" })),
            )
                .into_response();
        }
        entry.base_url = url.clone();
        entry.mirror_urls.clear();
    }

    let results = speedtest_provider_mirrors(&state.client, &entry).await;
    let mut promoted: Option<String> = None;

    if req.promote.unwrap_or(false) {
        if let Some(best) = results.iter().find(|r| r.ok) {
            if !best.is_primary {
                let best_url = best.url.clone();
                state.update_config(|cfg| {
                    if let Some(p) = cfg.providers.get_mut(&pid) {
                        let suffix = p.url_suffix().to_string();
                        let old_primary = p.resolved_base_url();
                        p.base_url = best_url.clone();
                        p.mirror_urls
                            .retain(|u| normalize_base_url_with(u, &suffix) != best_url);
                        if !old_primary.is_empty()
                            && !p
                                .mirror_urls
                                .iter()
                                .any(|u| normalize_base_url_with(u, &suffix) == old_primary)
                        {
                            p.mirror_urls.push(old_primary);
                        }
                        let _ = save_config(cfg);
                    }
                });
                promoted = Some(best_url);
            }
        }
    }

    (
        StatusCode::OK,
        Json(json!({ "ok": true, "results": results, "promoted": promoted })),
    )
        .into_response()
}

#[derive(Deserialize, Default)]
struct VerifyIdentityReq {
    model: Option<String>,
}

async fn api_verify_identity(
    State(state): State<Arc<AppState>>,
    Path(pid): Path<String>,
    body: Option<Json<VerifyIdentityReq>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let entry = {
        let cfg = state.config_snapshot();
        cfg.providers.get(&pid).cloned()
    };
    let Some(entry) = entry else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "verdict": "error", "detail": "Provider not found" })),
        )
            .into_response();
    };

    let model = req
        .model
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            if !entry.default_model.trim().is_empty() {
                Some(entry.default_model.trim().to_string())
            } else {
                None
            }
        })
        .or_else(|| {
            state
                .probe_states
                .lock()
                .ok()
                .and_then(|m| m.get(&pid).and_then(|p| p.models.first().cloned()))
        })
        .unwrap_or_else(|| "gpt-5.4".to_string());

    let res = verify_model_identity(&state.client, &entry, &model).await;
    (StatusCode::OK, Json(res)).into_response()
}

#[derive(Deserialize, Default)]
struct ExportQuery {
    include_keys: Option<u8>,
}

async fn api_export(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ExportQuery>,
) -> Json<Value> {
    let include_keys = q.include_keys.unwrap_or(0) == 1;
    let mut cfg = (*state.config_snapshot()).clone();
    if !include_keys {
        for p in cfg.providers.values_mut() {
            p.keys.clear();
        }
    }
    Json(json!({
        "ok": true,
        "keys_included": include_keys,
        "config": cfg,
    }))
}

#[derive(Deserialize)]
struct ImportReq {
    config: ProxyConfig,
    #[serde(default = "default_merge_true")]
    merge: bool,
}

fn default_merge_true() -> bool {
    true
}

async fn api_import(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ImportReq>,
) -> Json<Value> {
    let imported_count = req.config.providers.len();
    state.update_config(|cfg| {
        if !req.merge {
            cfg.providers.clear();
        }
        for (pid, mut entry) in req.config.providers {
            entry.base_url = entry.resolved_base_url();
            if entry.base_url.is_empty() {
                continue;
            }
            if is_luna_model(&entry.fallback_model) {
                entry.fallback_model.clear();
            }
            if req.merge && entry.keys.is_empty() {
                if let Some(existing) = cfg.providers.get(&pid) {
                    entry.keys = existing.keys.clone();
                }
            }
            cfg.providers.insert(pid, entry);
        }
        cfg.auto_failover = req.config.auto_failover;
        cfg.strict_model_failover = req.config.strict_model_failover;
        cfg.circuit_failure_threshold = req.config.circuit_failure_threshold.clamp(1, 20);
        cfg.circuit_cooldown_seconds = req.config.circuit_cooldown_seconds.clamp(10, 600);
        cfg.key_rotation_enabled = req.config.key_rotation_enabled;
        cfg.key_failure_cooldown_seconds = req.config.key_failure_cooldown_seconds.clamp(30, 86_400);
        cfg.privacy_filter_enabled = req.config.privacy_filter_enabled;
        cfg.failover_queue = req
            .config
            .failover_queue
            .into_iter()
            .filter(|id| cfg.providers.contains_key(id))
            .collect();
        if !req.config.default_provider.is_empty()
            && cfg.providers.contains_key(&req.config.default_provider)
        {
            cfg.default_provider = req.config.default_provider;
        } else if cfg.default_provider.is_empty() {
            cfg.default_provider = cfg.providers.keys().next().cloned().unwrap_or_default();
        }
        cfg.initialized = true;
        let _ = save_config(cfg);
    });
    Json(json!({ "ok": true, "imported": imported_count }))
}

/// Imports providers from a CC Switch SQL backup or its legacy `config.json`.
/// The body is the file as CC Switch wrote it, so a multi-megabyte backup needs
/// no JSON wrapping.
async fn api_import_cc_switch(State(state): State<Arc<AppState>>, body: Bytes) -> Response {
    let parsed = tokio::task::spawn_blocking(move || {
        crate::cc_switch::read(&String::from_utf8_lossy(&body))
    })
    .await;
    let providers = match parsed {
        Ok(Ok(providers)) => providers,
        Ok(Err(msg)) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "message": msg })),
            )
                .into_response()
        }
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "message": "The import could not run." })),
            )
                .into_response()
        }
    };
    let report = state.update_config(|cfg| {
        let report = crate::cc_switch::merge_into(cfg, &providers);
        let _ = save_config(cfg);
        report
    });
    for p in &report.imported {
        crate::config::trace_line(&format!(
            "CC_SWITCH_ADD   | app={:<7} | {} -> {}",
            p.app, p.name, p.id
        ));
    }
    for p in &report.updated {
        crate::config::trace_line(&format!(
            "CC_SWITCH_KEYS  | {:<11} | {}",
            p.id, p.detail
        ));
    }
    for s in &report.skipped {
        crate::config::trace_line(&format!(
            "CC_SWITCH_SKIP  | app={:<7} | {} | {}",
            s.app, s.name, s.reason
        ));
    }
    let (imported, updated, skipped) = (
        report.imported.len(),
        report.updated.len(),
        report.skipped.len(),
    );
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "imported": imported,
            "updated": updated,
            "skipped": skipped,
            "default_provider": report.default_provider,
            "imported_providers": report.imported,
            "updated_providers": report.updated,
            "skipped_providers": report.skipped,
        })),
    )
        .into_response()
}

async fn api_env_conflicts() -> Json<Value> {
    Json(json!({ "ok": true, "conflicts": scan_env_conflicts() }))
}

#[derive(Deserialize)]
struct ClearEnvReq {
    names: Vec<String>,
}

async fn api_clear_env_conflicts(Json(req): Json<ClearEnvReq>) -> Json<Value> {
    let cleared = clear_env_conflicts(&req.names);
    Json(json!({ "ok": true, "cleared": cleared, "conflicts": scan_env_conflicts() }))
}

#[derive(Deserialize)]
struct AutoStartReq {
    enabled: bool,
}

async fn api_autostart(Json(req): Json<AutoStartReq>) -> Response {
    match set_auto_start(req.enabled) {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "enabled": is_auto_start_enabled() })),
        )
            .into_response(),
        Err(msg) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "message": msg })),
        )
            .into_response(),
    }
}

// ---------------------------------------------------------------------------
// Activation & Client Wiring APIs
// ---------------------------------------------------------------------------
#[derive(Deserialize, Default)]
struct ActivateReq {
    via_proxy: Option<bool>,
    restart_app: Option<bool>,
}

async fn api_activate_provider(
    State(state): State<Arc<AppState>>,
    Path(pid): Path<String>,
    body: Option<Json<ActivateReq>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let res = state.update_config(|cfg| {
        let via_proxy = req.via_proxy.unwrap_or(cfg.wire_via_proxy);
        let restart_app = req.restart_app.unwrap_or(cfg.restart_codex_on_switch);
        wire_codex(cfg, Some(&pid), via_proxy, restart_app)
    });
    if res.is_ok() {
        if let Ok(mut w) = state.codex_watcher.lock() {
            w.invalidate();
        }
    }
    match res {
        Ok(msg) => (StatusCode::OK, Json(json!({ "ok": true, "message": msg }))).into_response(),
        Err(msg) => {
            (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "message": msg }))).into_response()
        }
    }
}

#[derive(Deserialize, Default)]
struct WireReq {
    provider_id: Option<String>,
    via_proxy: Option<bool>,
    restart_app: Option<bool>,
}

async fn api_wire_codex(
    State(state): State<Arc<AppState>>,
    body: Option<Json<WireReq>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let res = state.update_config(|cfg| {
        let via_proxy = req.via_proxy.unwrap_or(true);
        let restart_app = req.restart_app.unwrap_or(false);
        wire_codex(cfg, req.provider_id.as_deref(), via_proxy, restart_app)
    });
    if res.is_ok() {
        if let Ok(mut w) = state.codex_watcher.lock() {
            w.invalidate();
        }
    }
    match res {
        Ok(msg) => (StatusCode::OK, Json(json!({ "ok": true, "message": msg }))).into_response(),
        Err(msg) => {
            (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "message": msg }))).into_response()
        }
    }
}

async fn api_wire_codex_restore(State(state): State<Arc<AppState>>) -> Response {
    let res = restore_codex_backup();
    if res.is_ok() {
        if let Ok(mut w) = state.codex_watcher.lock() {
            w.invalidate();
        }
    }
    match res {
        Ok(msg) => (StatusCode::OK, Json(json!({ "ok": true, "message": msg }))).into_response(),
        Err(msg) => {
            (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "message": msg }))).into_response()
        }
    }
}

async fn api_wire_opencode(
    State(state): State<Arc<AppState>>,
    body: Option<Json<WireReq>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let cfg = state.config_snapshot();
    match wire_opencode(&cfg, req.provider_id.as_deref()) {
        Ok(msg) => (StatusCode::OK, Json(json!({ "ok": true, "message": msg }))).into_response(),
        Err(msg) => {
            (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "message": msg }))).into_response()
        }
    }
}

async fn api_wire_cli(
    State(state): State<Arc<AppState>>,
    body: Option<Json<WireReq>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let cfg = state.config_snapshot();
    match wire_cli_env(&cfg, req.provider_id.as_deref()) {
        Ok(msg) => (StatusCode::OK, Json(json!({ "ok": true, "message": msg }))).into_response(),
        Err(msg) => {
            (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "message": msg }))).into_response()
        }
    }
}

async fn api_wire_claude(
    State(state): State<Arc<AppState>>,
    body: Option<Json<WireReq>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let cfg = state.config_snapshot();
    match wire_claude_code(&cfg, req.provider_id.as_deref()) {
        Ok(msg) => (StatusCode::OK, Json(json!({ "ok": true, "message": msg }))).into_response(),
        Err(msg) => {
            (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "message": msg }))).into_response()
        }
    }
}

async fn api_wire_gemini(
    State(state): State<Arc<AppState>>,
    body: Option<Json<WireReq>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let cfg = state.config_snapshot();
    match wire_gemini_cli(&cfg, req.provider_id.as_deref()) {
        Ok(msg) => (StatusCode::OK, Json(json!({ "ok": true, "message": msg }))).into_response(),
        Err(msg) => {
            (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "message": msg }))).into_response()
        }
    }
}

async fn api_wire_deepseek(
    State(state): State<Arc<AppState>>,
    body: Option<Json<WireReq>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let cfg = state.config_snapshot();
    match wire_deepseek_harness(&cfg, req.provider_id.as_deref()) {
        Ok(msg) => (StatusCode::OK, Json(json!({ "ok": true, "message": msg }))).into_response(),
        Err(msg) => {
            (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "message": msg }))).into_response()
        }
    }
}

// ---------------------------------------------------------------------------
// Probing & Catalog Scanning APIs
// ---------------------------------------------------------------------------
async fn api_scan_one(State(state): State<Arc<AppState>>, Path(pid): Path<String>) -> Json<Value> {
    let st = state.clone();
    tokio::spawn(async move {
        scan_provider_catalog(st, pid).await;
    });
    Json(json!({ "ok": true }))
}

async fn api_scan_all(State(state): State<Arc<AppState>>) -> Json<Value> {
    let pids: Vec<String> = state.config_snapshot().providers.keys().cloned().collect();
    for pid in pids {
        let st = state.clone();
        tokio::spawn(async move {
            scan_provider_catalog(st, pid).await;
        });
    }
    Json(json!({ "ok": true }))
}

async fn api_test_provider(
    State(state): State<Arc<AppState>>,
    Path(pid): Path<String>,
) -> Json<Value> {
    let is_testing = state
        .probe_states
        .lock()
        .ok()
        .and_then(|m| m.get(&pid).map(|p| p.testing))
        .unwrap_or(false);

    if is_testing {
        if let Ok(mut set) = state.provider_cancel.lock() {
            set.insert(pid);
        }
        return Json(json!({ "ok": true, "testing": false }));
    }

    let st = state.clone();
    tokio::spawn(async move {
        test_provider_models(st, pid, 0).await;
    });
    Json(json!({ "ok": true, "testing": true }))
}

#[derive(Deserialize)]
struct TestModelReq {
    model: String,
}

async fn api_test_model(
    State(state): State<Arc<AppState>>,
    Path(pid): Path<String>,
    Json(req): Json<TestModelReq>,
) -> Json<Value> {
    let st = state.clone();
    tokio::spawn(async move {
        probe_one_model(st, pid, req.model).await;
    });
    Json(json!({ "ok": true }))
}

async fn api_test_all(State(state): State<Arc<AppState>>) -> Json<Value> {
    if state.batch_running.load(Ordering::Relaxed) {
        state.batch_cancel.store(true, Ordering::Relaxed);
        state.batch_running.store(false, Ordering::Relaxed);
        state.emit_event("batch_done", json!({ "cancelled": true }));
        return Json(json!({ "ok": true, "running": false }));
    }

    let pids: Vec<String> = state.config_snapshot().providers.keys().cloned().collect();
    if pids.is_empty() {
        return Json(json!({ "ok": false, "running": false }));
    }

    state.batch_cancel.store(false, Ordering::Relaxed);
    if let Ok(mut set) = state.provider_cancel.lock() {
        set.clear();
    }
    let run_id = state.batch_id.fetch_add(1, Ordering::AcqRel) + 1;
    state.batch_remaining.store(pids.len(), Ordering::Release);
    state.batch_running.store(true, Ordering::Relaxed);

    for pid in pids {
        let st = state.clone();
        tokio::spawn(async move {
            test_provider_models(st, pid, run_id).await;
        });
    }
    Json(json!({ "ok": true, "running": true, "run_id": run_id }))
}

// ---------------------------------------------------------------------------
// Native Desktop App Window Launcher (Zero Background UI RAM on Close)
// ---------------------------------------------------------------------------
enum PortStatus {
    Free,
    ExoSwitchRunning,
    OtherProcess,
}

fn check_port_status() -> PortStatus {
    use std::io::{Read, Write};
    let addr: SocketAddr = format!("{}:{}", local_host(), local_port()).parse().unwrap();
    // Instant when nothing listens; a refused connection is slow on Windows.
    if std::net::TcpListener::bind(addr).is_ok() {
        return PortStatus::Free;
    }
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(250)) else {
        return PortStatus::Free;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(350)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
    let req = format!(
        "GET /_api/health HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\n\r\n",
        local_host(), local_port()
    );
    if stream.write_all(req.as_bytes()).is_ok() {
        let mut buf = [0u8; 512];
        if let Ok(n) = stream.read(&mut buf) {
            let txt = String::from_utf8_lossy(&buf[..n]);
            if txt.contains("\"exo-switch\"") {
                return PortStatus::ExoSwitchRunning;
            }
        }
    }
    PortStatus::OtherProcess
}

fn free_port_if_occupied_by_legacy_proxy() {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        let ps = format!(
            "Get-NetTCPConnection -LocalPort {} -State Listen -ErrorAction SilentlyContinue | Select-Object -ExpandProperty OwningProcess -Unique | ForEach-Object {{ Stop-Process -Id $_ -Force -ErrorAction SilentlyContinue }}",
            local_port()
        );
        let _ = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
        for _ in 0..15 {
            if matches!(check_port_status(), PortStatus::Free) {
                break;
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }
}

pub(crate) fn launch_app_window() {
    // Tauri window (src-tauri/), installed next to this exe. The browser window
    // below is only the fallback for when it is missing.
    if overlay::window_exe().is_some_and(|ui| std::process::Command::new(ui).spawn().is_ok()) {
        return;
    }

    let url = format!("{}/_ui", base_local_url());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        let app_arg = format!("--app={}", url);
        let ui_profile = crate::config::data_dir().join("ui-window");
        let _ = std::fs::create_dir_all(&ui_profile);
        let profile_arg = format!("--user-data-dir={}", ui_profile.to_string_lossy());

        let browser_candidates = [
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
            "msedge.exe",
        ];

        for bin in browser_candidates {
            if bin.contains('\\') && !std::path::Path::new(bin).exists() {
                continue;
            }
            let launched = std::process::Command::new(bin)
                .args([
                    &app_arg,
                    &profile_arg,
                    "--window-size=1280,780",
                    "--no-first-run",
                    "--no-default-browser-check",
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
            if launched.is_ok() {
                return;
            }
        }
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", &url])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }

    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(&url).spawn();
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(&url).spawn();
    }
}

async fn shutdown_signal(notify: Arc<tokio::sync::Notify>) {
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = notify.notified() => {}
    }
}

/// 2 worker threads keep idle stack RAM minimal (~5-8 MB) while handling full localhost concurrency.
#[tokio::main(worker_threads = 2)]
async fn main() {
    std::panic::set_hook(Box::new(|info| {
        crate::config::trace_line(&format!("PANIC           | {}", info));
    }));
    let headless = std::env::args().any(|a| a == "--headless" || a == "--background");

    match check_port_status() {
        PortStatus::ExoSwitchRunning => {
            if !headless {
                launch_app_window();
            }
            return;
        }
        PortStatus::OtherProcess => {
            free_port_if_occupied_by_legacy_proxy();
        }
        PortStatus::Free => {}
    }

    let cfg = load_config();
    let state = AppState::new(cfg);
    notices::start(state.clone());

    // Debounced background usage stats persistence (zero disk I/O on the proxy hot path)
    {
        let st_flush = state.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(12));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            ticker.tick().await;
            loop {
                ticker.tick().await;
                st_flush.flush_usage_stats();
            }
        });
    }

    // Light startup: scan only the currently active Codex provider (keeps launch fast & quiet)
    {
        let st_boot = state.clone();
        tokio::spawn(async move {
            let active_pid = {
                let cfg_snap = st_boot.config_snapshot();
                let mut w = st_boot.codex_watcher.lock().unwrap();
                w.read_codex_provider(&cfg_snap)
                    .0
                    .unwrap_or_else(|| cfg_snap.default_provider.clone())
            };
            if !active_pid.is_empty() {
                scan_provider_catalog(st_boot, active_pid).await;
            }
        });
    }

    let app = Router::new()
        .route("/", get(serve_dashboard))
        .route("/_ui", get(serve_dashboard))
        .route("/_ui/fx.css", get(serve_fx_css))
        .route("/_ui/fx.js", get(serve_fx_js))
        .route("/_ui/brands.svg", get(serve_brand_icons))
        .route("/_ui/exa", get(serve_exa))
        .route("/_ui/exa.css", get(serve_exa_css))
        .route("/_ui/exa.js", get(serve_exa_js))
        .route("/_api/context", get(api_context))
        .route("/_api/load", get(api_load))
        .route("/_api/notices", get(api_notices))
        .route("/_api/notices/check", post(api_check_now))
        .route("/_api/notices/shown", post(api_notice_shown))
        .route("/_api/notices/open", post(api_notice_open))
        .route("/_api/locations", get(api_locations))
        .route("/_api/changelog", get(api_changelog))
        .route("/favicon.ico", get(serve_favicon))
        .route("/icon.png", get(serve_icon_png))
        .route("/_api/health", get(api_health))
        .route("/_api/update/check", get(api_update_check))
        .route("/_api/update/apply", post(api_update_apply))
        .route("/_api/events", get(api_events))
        .route("/_api/state", get(api_state))
        .route("/_api/trace", get(api_trace))
        .route("/_api/stats", get(api_state))
        .route("/_api/toggle", post(api_toggle))
        .route("/_api/settings", post(api_settings))
        .route("/_api/onboarding/seen", post(api_onboarding_seen))
        .route("/_api/providers/restore-presets", post(api_restore_presets))
        .route("/_api/breakers/reset", post(api_breakers_reset))
        .route("/_api/usage/reset", post(api_usage_reset))
        .route("/_api/usage-analytics", get(api_usage_analytics))
        .route("/_api/usage-sync", post(api_usage_sync))
        .route("/_api/provider", post(api_save_provider))
        .route(
            "/_api/provider/:pid",
            get(api_get_provider).delete(api_delete_provider),
        )
        .route("/_api/provider/:pid/agents-md", post(api_set_agents_md))
        .route("/_api/default/:pid", post(api_set_default))
        .route("/_api/activate/:pid", post(api_activate_provider))
        .route("/_api/balance/:pid", post(api_balance))
        .route("/_api/speedtest/:pid", post(api_speedtest))
        .route("/_api/verify-identity/:pid", post(api_verify_identity))
        .route("/_api/export", get(api_export))
        .route("/_api/import", post(api_import))
        .route("/_api/import/cc-switch", post(api_import_cc_switch))
        .route("/_api/env-conflicts", get(api_env_conflicts))
        .route("/_api/env-conflicts/clear", post(api_clear_env_conflicts))
        .route("/_api/autostart", post(api_autostart))
        .route("/_api/wire/codex", post(api_wire_codex))
        .route("/_api/wire/codex/restore", post(api_wire_codex_restore))
        .route("/_api/wire/opencode", post(api_wire_opencode))
        .route("/_api/wire/cli", post(api_wire_cli))
        .route("/_api/wire/claude", post(api_wire_claude))
        .route("/_api/wire/gemini", post(api_wire_gemini))
        .route("/_api/wire/deepseek", post(api_wire_deepseek))
        .route("/_api/scan/:pid", post(api_scan_one))
        .route("/_api/scan-all", post(api_scan_all))
        .route("/_api/test-provider/:pid", post(api_test_provider))
        .route("/_api/test-model/:pid", post(api_test_model))
        .route("/_api/test-all", post(api_test_all))
        .route("/p/:provider_id/v1beta/*subpath", any(route_named_provider))
        .route("/p/:provider_id/v1alpha/*subpath", any(route_named_provider))
        .route("/p/:provider_id/models/*subpath", any(route_named_gemini_models))
        .route("/v1beta/*subpath", any(route_default_provider))
        .route("/v1alpha/*subpath", any(route_default_provider))
        .route("/models/*subpath", any(route_default_gemini_models))
        .route("/p/:provider_id/v1/*subpath", any(route_named_provider))
        .route("/v1/*subpath", any(route_default_provider))
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
        .with_state(state.clone());

    let bind_host = local_host();
    let bind_port = local_port();
    let addr: SocketAddr = format!("{}:{}", bind_host, bind_port)
        .parse()
        .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], bind_port)));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("bind local proxy listener");

    let shutdown_notify = Arc::new(tokio::sync::Notify::new());
    tray::spawn_tray(state.clone(), shutdown_notify.clone());

    if !headless {
        // The port is already open, so the window can load straight away.
        tokio::task::spawn_blocking(launch_app_window);
    }

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal(shutdown_notify))
        .await
        .expect("serve exo-switch");

    state.flush_usage_stats();
}
