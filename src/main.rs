#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![recursion_limit = "256"]

mod agents_md;
mod aggregation;
mod anti_luna;
mod app_plugins;
mod app_settings;
mod auth_import;
mod b3code;
mod balance;
mod cc_compat;
mod changelog;
mod chats;
mod codex_tools;
mod config;
mod decache;
mod dubias;
mod endpoint;
use reqwest::Url;
mod external_cache;
mod features;
mod geo;
mod guard;
mod harnesses;
mod live;
mod notices;
mod overlay;
mod plugins;
mod presets;
mod privacy;
mod probe;
mod providers;
mod proxy;
mod reply;
#[cfg(test)]
mod routing_fixture;
mod session_filter;
mod shared;
mod thinking;
mod threadripper;
mod tray;
#[cfg(test)]
mod ui_tests;
mod updater;
mod upgrader;
mod usage_sync;
mod wire;
mod wiring;
mod workspace;

use crate::anti_luna::is_luna_model;
use crate::config::{
    base_local_url, codex_backup_path, codex_config_path, is_auto_start_enabled, load_config,
    normalize_base_url, read_trace_tail, resolve_provider_display_name, resolved_update_repo,
    save_config, set_auto_start, slugify_provider_id, ProviderEntry, ProxyConfig,
};
use crate::features::{
    clear_env_conflicts, scan_env_conflicts, speedtest_provider_mirrors, verify_model_identity,
};
use crate::probe::{
    probe_one_model, scan_provider_catalog, test_provider_models, test_provider_models_for_harness,
};
use crate::providers::{builtin_order_index, merge_builtin_providers};
use crate::proxy::AppState;
use crate::updater::{
    check_latest_release, download_and_stage_update, is_valid_repo_slug, ApplyUpdateReq,
    APP_VERSION, BUILD_NAME,
};
use crate::usage_sync::UsageQuery;
use crate::wiring::{
    restore_codex_backup, wire_claude_code, wire_cli_env, wire_codex, wire_deepseek_harness,
    wire_gemini_cli, wire_opencode,
};

use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{header, HeaderMap, Method, StatusCode, Uri};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use bytes::Bytes;
use futures_util::stream::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

const DASHBOARD_HTML: &str = include_str!("../ui/index.html");
const DASHBOARD_FX_CSS: &str = include_str!("../ui/fx.css");
const DASHBOARD_FX_JS: &str = include_str!("../ui/fx.js");
const EXA_HTML: &str = include_str!("../ui/exa.html");
const EXA_CSS: &str = include_str!("../ui/exa.css");
const EXA_JS: &str = include_str!("../ui/exa.js");
const CHATS_JS: &str = include_str!("../ui/chats.js");
const TOOLS_JS: &str = include_str!("../ui/tools.js");
const WIRE_MAP_JS: &str = include_str!("../ui/wire-map.js");
const WIRE_BOARD_JS: &str = include_str!("../ui/wire-board.js");
const DUBIAS_ASK_JS: &str = include_str!("../ui/dubias-ask.js");
const DUBIAS_PLAN_JS: &str = include_str!("../ui/dubias-plan.js");
const EDGE_LIGHT_JS: &str = include_str!("../ui/edge-light.js");
const TOOL_SCAN_JS: &str = include_str!("../ui/tool-scan.js");
const SKILL_USE_JS: &str = include_str!("../ui/skill-use.js");
const WIRE_RULES_JS: &str = include_str!("../ui/wire-rules.js");
const APP_RAIL_JS: &str = include_str!("../ui/app-rail.js");
const APP_ICONS: &str = include_str!("../ui/apps.svg");
const THINKING_JS: &str = include_str!("../ui/thinking.js");
const BALANCE_JS: &str = include_str!("../ui/balance.js");
const FINDER_JS: &str = include_str!("../ui/skill-finder.js");
const APP_PLUGINS_JS: &str = include_str!("../ui/app-plugins.js");
const PAGES_CSS: &str = include_str!("../ui/pages.css");
const USAGE_JS: &str = include_str!("../ui/usage.js");
const SETTINGS_JS: &str = include_str!("../ui/settings.js");
const USAGE_CSS: &str = include_str!("../ui/usage.css");
const DUBIAS_JS: &str = include_str!("../ui/dubias.js");
const DUBIAS_CSS: &str = include_str!("../ui/dubias.css");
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
    wire::serve(
        state,
        Some(provider_id),
        subpath,
        method,
        uri,
        headers,
        body,
    )
    .await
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

// ---------------------------------------------------------------------------
// Dashboard UI & SSE Stream
// ---------------------------------------------------------------------------
async fn serve_dashboard(State(state): State<Arc<AppState>>) -> Response {
    if state.config_snapshot().mascot_hidden() {
        guard::page(&DASHBOARD_HTML.replacen("<html ", "<html class=\"no-mascot\" ", 1))
    } else {
        guard::page(DASHBOARD_HTML)
    }
}

async fn serve_session_js() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        include_str!("../ui/session.js"),
    )
}

async fn serve_fx_css() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
        ],
        DASHBOARD_FX_CSS,
    )
}

async fn serve_brand_icons() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "image/svg+xml"),
        ],
        BRAND_ICONS,
    )
}

async fn serve_app_icons() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "image/svg+xml"),
        ],
        APP_ICONS,
    )
}

async fn serve_fx_js() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
        ],
        DASHBOARD_FX_JS,
    )
}

/// The page inside the desktop overlay.
async fn serve_exa(State(state): State<Arc<AppState>>) -> Response {
    if state.config_snapshot().mascot_hidden() {
        return StatusCode::NO_CONTENT.into_response();
    }
    guard::page(EXA_HTML)
}

async fn serve_exa_css() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
        ],
        EXA_CSS,
    )
}

/// Exa's pictures, one per mood.
async fn serve_exa_pic(Path(name): Path<String>) -> Response {
    let pic: &'static [u8] = match name.as_str() {
        "calm.webp" => include_bytes!("../ui/exa/calm.webp"),
        "luna.webp" => include_bytes!("../ui/exa/luna.webp"),
        "good.webp" => include_bytes!("../ui/exa/good.webp"),
        "bad.webp" => include_bytes!("../ui/exa/bad.webp"),
        "news.webp" => include_bytes!("../ui/exa/news.webp"),
        "busy.webp" => include_bytes!("../ui/exa/busy.webp"),
        "duo_real.webp" => include_bytes!("../ui/exa/duo_real.webp"),
        "duo_fake.webp" => include_bytes!("../ui/exa/duo_fake.webp"),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    (
        [
            (header::CACHE_CONTROL, "max-age=86400"),
            (header::CONTENT_TYPE, "image/webp"),
        ],
        pic,
    )
        .into_response()
}

async fn serve_exa_js() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
        ],
        EXA_JS,
    )
}

async fn serve_chats_js() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
        ],
        CHATS_JS,
    )
}

async fn serve_tools_js() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
        ],
        TOOLS_JS,
    )
}

async fn serve_finder_js() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
        ],
        FINDER_JS,
    )
}

async fn serve_balance_js() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
        ],
        BALANCE_JS,
    )
}
async fn serve_thinking_js() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
        ],
        THINKING_JS,
    )
}

async fn serve_app_rail_js() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
        ],
        APP_RAIL_JS,
    )
}

async fn serve_wire_rules_js() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
        ],
        WIRE_RULES_JS,
    )
}

async fn serve_skill_use_js() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
        ],
        SKILL_USE_JS,
    )
}

async fn serve_tool_scan_js() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
        ],
        TOOL_SCAN_JS,
    )
}

async fn serve_edge_light_js() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
        ],
        EDGE_LIGHT_JS,
    )
}

async fn serve_dubias_plan_js() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
        ],
        DUBIAS_PLAN_JS,
    )
}

async fn serve_dubias_ask_js() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
        ],
        DUBIAS_ASK_JS,
    )
}

async fn serve_wire_board_js() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
        ],
        WIRE_BOARD_JS,
    )
}

async fn serve_wire_map_js() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
        ],
        WIRE_MAP_JS,
    )
}

async fn serve_app_plugins_js() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
        ],
        APP_PLUGINS_JS,
    )
}

async fn serve_pages_css() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
        ],
        PAGES_CSS,
    )
}

async fn serve_usage_css() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
        ],
        USAGE_CSS,
    )
}

async fn serve_usage_js() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
        ],
        USAGE_JS,
    )
}

async fn serve_settings_js() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
        ],
        SETTINGS_JS,
    )
}

async fn serve_dubias_css() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
        ],
        DUBIAS_CSS,
    )
}

async fn serve_dubias_js() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
        ],
        DUBIAS_JS,
    )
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
    let cfg = state.config_snapshot();
    let repo = if q.refresh == Some(1) || cfg.background_updates {
        resolved_update_repo(&cfg.update_repo)
    } else {
        String::new()
    };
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
    if !cfg.location_lookups {
        return Json(json!({"ok":false,"disabled":true,"servers":[],"you":null}));
    }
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

#[derive(Deserialize)]
struct NoticeSayReq {
    title: String,
    body: String,
    good: bool,
    #[serde(default)]
    pid: String,
}

async fn api_notice_say(Json(req): Json<NoticeSayReq>) -> Json<Value> {
    notices::say(req.good, &req.title, &req.body, &req.pid);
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
    if config::sandboxed() {
        return Json(json!({ "ok": false, "message": "The demo can't update itself." }));
    }
    let repo = resolved_update_repo(&state.config_snapshot().update_repo);
    match download_and_stage_update(&state, &repo, &req).await {
        Ok(res) => {
            let restarting = res.restarting;
            let payload = serde_json::to_value(&res)
                .unwrap_or_else(|_| json!({ "ok": true, "status": "applying" }));
            if restarting {
                state.flush_usage_stats();
                let shutdown = state.shutdown.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(650)).await;
                    tray::shutdown_tray();
                    shutdown.notify_waiters();
                    tokio::time::sleep(Duration::from_millis(120)).await;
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
            (header::CACHE_CONTROL, "no-cache, no-store, must-revalidate"),
        ],
        FAVICON_ICO,
    )
}

async fn serve_icon_png() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "no-cache, no-store, must-revalidate"),
        ],
        ICON_PNG,
    )
}

async fn api_events(
    State(state): State<Arc<AppState>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let mut rx = state.events_tx.subscribe();
    let shutdown = state.shutdown.clone();
    let (tx, out_rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(64);
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = shutdown.notified() => break,
                msg = rx.recv() => match msg {
                    Ok(text) => {
                        if tx.send(Ok(Event::default().data(text))).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    });
    Sse::new(tokio_stream::wrappers::ReceiverStream::new(out_rx)).keep_alive(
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
            let session = cfg_snap.sessions.slots(&pid, entry);
            let keys_count = session
                .as_ref()
                .map(Vec::len)
                .unwrap_or_else(|| entry.keys.iter().filter(|k| !k.trim().is_empty()).count());
            let probe = probe_snap.get(&pid).cloned().unwrap_or_default();
            provs_out.push(json!({
                "id": pid,
                "name": resolve_provider_display_name(&pid, Some(entry)),
                "sub": entry.sub,
                "base_url": normalize_base_url(&entry.base_url),
                "env_key": entry.env_key,
                "accent": if entry.accent.is_empty() { "#E86A33" } else { &entry.accent },
                "key_count": keys_count,
                "session_only": session.is_some(),
                "session_service": cfg_snap.sessions.service(&pid, entry),
                "keyless_local": entry.relay_key() == Some(""),
                "usable": entry.usable(&cfg_snap, &pid),
                "default_model": entry.default_model,
                "fallback_model": entry.fallback_model,
                "header_count": entry.extra_headers.len(),
                "protocol": if entry.protocol.is_empty() { "auto" } else { &entry.protocol },
                "mirror_urls": entry.public_mirrors(),
                "agents_md_models": entry.model_agents_md.keys().collect::<Vec<_>>(),
                "user_agent": entry.user_agent,
                "stealth_mode": entry.stealth_mode,
                "session_filter_mode": entry.session_filter_mode,
                "decacher_mode": entry.decacher_mode,
                "is_default": pid == cfg_snap.default_provider,
                "is_codex_active": pid == codex_pid,
                "route": format!("/p/{}/v1", pid),
                "probe": probe,
            }));
        }
    }

    Json(json!({
        "version": APP_VERSION,
        "build_name": BUILD_NAME,
        "platform": std::env::consts::OS,
        "local_url": base_local_url(),
        "window_title": browser_window_title(),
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
            "session_filter_mode": cfg_snap.session_filter_mode,
            "session_rotate_after": cfg_snap.session_rotate_after,
            "session_compact_fallback": cfg_snap.session_compact_fallback,
            "max_retries": cfg_snap.max_retries,
            "auto_failover": cfg_snap.auto_failover,
            "strict_model_failover": cfg_snap.strict_model_failover,
            "failover_queue": cfg_snap.failover_queue,
            "circuit_failure_threshold": cfg_snap.circuit_failure_threshold,
            "circuit_cooldown_seconds": cfg_snap.circuit_cooldown_seconds,
            "privacy_filter_enabled": cfg_snap.privacy_filter_enabled,
            "privacy_policy": cfg_snap.privacy_policy,
            "decacher_enabled": cfg_snap.decacher_enabled,
            "decacher_mode": cfg_snap.decacher_mode,
            "plugins_enabled": cfg_snap.plugins.enabled,
            "plugins_disabled": cfg_snap.plugins.disabled,
            "external_cache_enabled": cfg_snap.external_cache_enabled,
            "external_cache_dir": cfg_snap.external_cache_dir,
            "external_cache_ttl_seconds": cfg_snap.external_cache_ttl_seconds,
            "external_cache_max_entries": cfg_snap.external_cache_max_entries,
            "update_repo": resolved_update_repo(&cfg_snap.update_repo),
            "notify_luna": cfg_snap.notify_luna,
            "history_sources": cfg_snap.history_sources,
            "location_lookups": cfg_snap.location_lookups,
            "automatic_catalogs": cfg_snap.automatic_catalogs,
            "test_on_wire": cfg_snap.test_on_wire,
            "background_updates": cfg_snap.background_updates,
            "log_proxy_events": cfg_snap.log_proxy_events,
            "show_balances": cfg_snap.show_balances,
            "blocked_models": cfg_snap.blocked_models,
            "hide_mascot": cfg_snap.hide_mascot,
            "exa_overlay": cfg_snap.exa_overlay,
            "auto_check": cfg_snap.auto_check,
            "dubias": cfg_snap.dubias,
            "model_upgrader_enabled": cfg_snap.model_upgrader_enabled,
            "model_upgrade_rules": cfg_snap.model_upgrade_rules,
        },
        "codex_config_path": codex_config_path().to_string_lossy(),
        "total_requests": state.total_requests.load(Ordering::Relaxed),
        "total_actual_calls": state.total_actual_calls.load(Ordering::Relaxed),
        "in_progress": state.in_progress.load(Ordering::Relaxed),
        "failed_requests": state.failed_requests.load(Ordering::Relaxed),
        "total_errors": state.total_errors.load(Ordering::Relaxed),
        "luna_blocks": state.luna_blocks.load(Ordering::Relaxed),
        "model_upgrades": state.model_upgrades.load(Ordering::Relaxed),
        "turns_folded": state.turns_folded.load(Ordering::Relaxed),
        "text_truncations": state.text_truncations.load(Ordering::Relaxed),
        "omitted_attachments": state.omitted_attachments.load(Ordering::Relaxed),
        "decrypt_repairs": state.decrypt_repairs.load(Ordering::Relaxed),
        "session_rotations": state.session_rotations.load(Ordering::Relaxed),
        "auto_compactions": state.auto_compactions.load(Ordering::Relaxed),
        "external_cache_hits": state.external_cache_hits.load(Ordering::Relaxed),
        "external_cache_misses": state.external_cache_misses.load(Ordering::Relaxed),
        "external_cache_writes": state.external_cache_writes.load(Ordering::Relaxed),
        "upgrader_hits": upgrader::hits_snapshot(),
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
        "settings_notice": config::settings_notice(),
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
    session_filter_mode: Option<String>,
    session_rotate_after: Option<u64>,
    session_compact_fallback: Option<bool>,
    max_retries: Option<usize>,
    wire_via_proxy: Option<bool>,
    restart_codex_on_switch: Option<bool>,
    auto_failover: Option<bool>,
    strict_model_failover: Option<bool>,
    failover_queue: Option<Vec<String>>,
    circuit_failure_threshold: Option<u32>,
    circuit_cooldown_seconds: Option<u64>,
    privacy_filter_enabled: Option<bool>,
    privacy_policy: Option<privacy::Policy>,
    decacher_enabled: Option<bool>,
    decacher_mode: Option<String>,
    plugins_enabled: Option<bool>,
    plugins_disabled: Option<Vec<String>>,
    external_cache_enabled: Option<bool>,
    external_cache_dir: Option<String>,
    external_cache_ttl_seconds: Option<u64>,
    external_cache_max_entries: Option<usize>,
    update_repo: Option<String>,
    blocked_models: Option<Vec<String>>,
    hide_mascot: Option<bool>,
    notify_luna: Option<bool>,
    history_sources: Option<std::collections::BTreeSet<String>>,
    location_lookups: Option<bool>,
    automatic_catalogs: Option<bool>,
    test_on_wire: Option<bool>,
    background_updates: Option<bool>,
    log_proxy_events: Option<bool>,
    show_balances: Option<bool>,
    exa_overlay: Option<bool>,
    auto_check: Option<notices::AutoCheck>,
    dubias: Option<dubias::AutoVerify>,
    model_upgrader_enabled: Option<bool>,
    model_upgrade_rules: Option<Vec<upgrader::ModelUpgradeRule>>,
}

async fn api_settings(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SettingsReq>,
) -> Json<Value> {
    if req.dubias.as_ref().is_some_and(|plan| !plan.valid()) {
        return Json(
            json!({"ok":false,"message":"Check the automatic audit plan and select at most 20 watched models."}),
        );
    }
    if req.blocked_models.as_ref().is_some_and(|ids| {
        ids.len() > 128
            || ids.iter().any(|id| {
                id.trim().is_empty() || id.len() > 200 || id.chars().any(char::is_control)
            })
    }) {
        return Json(
            json!({"ok":false,"message":"Enter at most 128 exact model IDs, up to 200 characters each."}),
        );
    }
    if let Some(ref repo) = req.update_repo {
        let trimmed = repo.trim();
        if !trimmed.is_empty() && !is_valid_repo_slug(trimmed) {
            return Json(json!({
                "ok": false,
                "message": "Invalid update repository. Use owner/repo format (e.g. Exortal/exo-switch)."
            }));
        }
    }
    let hide_mascot = req.hide_mascot;
    if let Err(message) = state.persist_config(|cfg| {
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
        if let Some(m) = req.session_filter_mode {
            cfg.session_filter_mode = session_filter::FilterMode::parse(&m).as_str().to_string();
        }
        if let Some(v) = req.session_rotate_after {
            cfg.session_rotate_after = if v == 0 { 0 } else { v.clamp(5, 1000) };
        }
        if let Some(v) = req.session_compact_fallback {
            cfg.session_compact_fallback = v;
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
        if let Some(ids) = req.blocked_models {
            cfg.blocked_models = ids.iter().map(|s| s.trim().to_ascii_lowercase()).collect();
            cfg.blocked_models.sort_unstable();
            cfg.blocked_models.dedup();
        }
        if let Some(v) = req.hide_mascot {
            cfg.hide_mascot = v;
        }
        if let Some(v) = req.notify_luna {
            cfg.notify_luna = v;
        }
        if let Some(sources) = req.history_sources {
            if sources
                .iter()
                .any(|s| !usage_sync::HISTORY_SOURCES.contains(&s.as_str()))
            {
                return Err("Unknown history source.".into());
            }
            cfg.history_sources = sources;
        }
        if let Some(v) = req.location_lookups {
            cfg.location_lookups = v;
        }
        if let Some(v) = req.automatic_catalogs {
            cfg.automatic_catalogs = v;
        }
        if let Some(v) = req.test_on_wire {
            cfg.test_on_wire = v;
        }
        if let Some(v) = req.background_updates {
            cfg.background_updates = v;
        }
        if let Some(v) = req.log_proxy_events {
            cfg.log_proxy_events = v;
        }
        if let Some(v) = req.show_balances {
            cfg.show_balances = v;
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
        if let Some(plan) = req.dubias {
            cfg.dubias = plan.tidy(|p| cfg.providers.contains_key(p));
        }
        if let Some(policy) = req.privacy_policy {
            cfg.privacy_policy = policy;
        }
        if let Some(v) = req.privacy_filter_enabled {
            cfg.privacy_filter_enabled = v;
        }
        if let Some(v) = req.decacher_enabled {
            cfg.decacher_enabled = v;
        }
        if let Some(mode) = req.decacher_mode {
            cfg.decacher_mode = decache::Mode::parse(&mode).as_str().to_string();
        }
        if let Some(v) = req.plugins_enabled {
            cfg.plugins.enabled = v;
        }
        if let Some(v) = req.external_cache_enabled {
            cfg.external_cache_enabled = v;
        }
        if let Some(dir) = req.external_cache_dir {
            external_cache::validate_namespace(&dir)?;
            cfg.external_cache_dir = dir.trim().to_string();
        }
        if let Some(v) = req.external_cache_ttl_seconds {
            cfg.external_cache_ttl_seconds = v.clamp(30, 7 * 24 * 3600);
        }
        if let Some(v) = req.external_cache_max_entries {
            cfg.external_cache_max_entries = v.clamp(1, 5000);
        }
        if let Some(ids) = req.plugins_disabled {
            let mut clean: Vec<String> = ids
                .into_iter()
                .map(|id| id.trim().to_ascii_lowercase())
                .filter(|id| {
                    !id.is_empty()
                        && id.len() <= 64
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                })
                .collect();
            clean.sort();
            clean.dedup();
            cfg.plugins.disabled = clean;
        }
        if let Some(v) = req.model_upgrader_enabled {
            cfg.model_upgrader_enabled = v;
        }
        if let Some(rules) = req.model_upgrade_rules {
            cfg.model_upgrade_rules = upgrader::sanitize_rules(rules, cfg);
        }
        if let Some(repo) = req.update_repo {
            cfg.update_repo = repo.trim().to_string();
        }
        Ok(())
    }) {
        return Json(json!({"ok":false,"message":message}));
    }
    if hide_mascot == Some(true) {
        // Close an overlay that was already visible when the setting changed.
        overlay::dismiss();
    }
    Json(json!({ "ok": true }))
}

#[derive(Deserialize)]
struct UpgraderTestReq {
    model: String,
    provider_id: Option<String>,
}

async fn api_test_upgrader(
    State(state): State<Arc<AppState>>,
    Json(req): Json<UpgraderTestReq>,
) -> Json<Value> {
    let cfg = state.config_snapshot();
    let req_model = req.model.trim();
    if req_model.is_empty() {
        return Json(json!({ "ok": false, "message": "Enter a model name to test." }));
    }
    if crate::anti_luna::blocked(req_model, &cfg.blocked_models) {
        return Json(json!({
            "ok": true,
            "matched": true,
            "via": "anti-luna",
            "from": req_model,
            "target": "Allowed provider default or flagship",
            "rule_name": "Blocked model policy",
            "strategy": "anti-luna"
        }));
    }
    let Some((pid, entry, display_name)) =
        crate::config::resolve_active_provider(&cfg, req.provider_id.as_deref())
    else {
        return Json(json!({
            "ok": false,
            "message": "Configure a provider with an API key first to test live resolution."
        }));
    };
    let probe_snap = state
        .probe_states
        .lock()
        .ok()
        .and_then(|m| m.get(&pid).cloned());
    if let Some(dec) = upgrader::evaluate_upgrade_with_rules(
        &cfg.model_upgrade_rules,
        &pid,
        entry,
        probe_snap.as_ref(),
        req_model,
    ) {
        Json(json!({
            "ok": true,
            "matched": true,
            "enabled": cfg.model_upgrader_enabled,
            "provider": display_name,
            "from": dec.from,
            "target": dec.target,
            "rule_id": dec.rule_id,
            "rule_name": dec.rule_name,
            "strategy": dec.strategy
        }))
    } else {
        Json(json!({
            "ok": true,
            "matched": false,
            "enabled": cfg.model_upgrader_enabled,
            "provider": display_name,
            "from": req_model
        }))
    }
}

#[derive(Default, Deserialize)]
struct OnboardingChoice {
    hide_mascot: Option<bool>,
}

async fn api_onboarding_seen(
    State(state): State<Arc<AppState>>,
    choice: Option<Json<OnboardingChoice>>,
) -> Json<Value> {
    let hide = choice.and_then(|req| req.hide_mascot);
    // A failed save or restart mid-wizard must not enable mascot overlays.
    let saved = state.update_config(|cfg| {
        let mut next = cfg.clone();
        if let Some(hide) = hide {
            next.hide_mascot = hide;
        }
        next.onboarding_seen = true;
        save_config(&next)?;
        *cfg = next;
        Ok::<_, String>(())
    });
    match saved {
        Ok(()) => {
            if hide == Some(true) {
                overlay::dismiss();
            }
            Json(json!({"ok":true}))
        }
        Err(_) => Json(
            json!({"ok":false,"message":"Could not save setup. Check the ExoProxy directory and try again."}),
        ),
    }
}

async fn api_restore_presets(State(state): State<Arc<AppState>>) -> Json<Value> {
    match state.persist_config(|cfg| {
        merge_builtin_providers(cfg);
        Ok(cfg.providers.len())
    }) {
        Ok(count) => Json(json!({ "ok": true, "count": count })),
        Err(message) => Json(json!({"ok":false, "message":message})),
    }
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

/// The same choices as the page, as a file for a spreadsheet.
async fn api_usage_export(
    State(state): State<Arc<AppState>>,
    Query(q): Query<UsageQuery>,
) -> Response {
    match tokio::task::spawn_blocking(move || state.usage_sync.export_csv(&q)).await {
        Ok(csv) => (
            [
                (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"exo-usage.csv\"",
                ),
            ],
            csv,
        )
            .into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn api_usage_sync(State(state): State<Arc<AppState>>) -> Json<Value> {
    let st = state.clone();
    let (files, events, synced_at) =
        tokio::task::spawn_blocking(move || st.usage_sync.sync_if_needed(true))
            .await
            .unwrap_or((0, 0, String::new()));
    Json(json!({
        "ok": true,
        "files_scanned": files,
        "total_events": events,
        "synced_at": synced_at,
    }))
}

#[derive(serde::Deserialize)]
struct PriceReq {
    model: String,
    /// Dollars per million tokens. `null` goes back to the built-in price.
    price: Option<usage_sync::prices::Price>,
}

async fn api_set_price(Json(req): Json<PriceReq>) -> Response {
    match usage_sync::prices::set(&req.model, req.price) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "message": e })),
        )
            .into_response(),
    }
}

async fn api_usage_reset(State(state): State<Arc<AppState>>) -> Json<Value> {
    state.reset_usage_stats();
    Json(json!({ "ok": true }))
}

async fn api_get_provider(State(state): State<Arc<AppState>>, Path(pid): Path<String>) -> Response {
    let cfg = state.config_snapshot();
    if let Some(entry) = cfg.providers.get(&pid) {
        let mut public = entry.clone();
        public.omit_credentials();
        let mut val = serde_json::to_value(public).unwrap_or_default();
        if let Some(map) = val.as_object_mut() {
            map.insert("id".to_string(), Value::String(pid));
            map.remove("keys");
            map.remove("extra_headers");
            map.insert("key_count".into(), json!(entry.keys.len()));
            map.insert("header_count".into(), json!(entry.extra_headers.len()));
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
    agents_md: Option<String>,
    mirror_urls: Option<Value>,
    #[serde(default)]
    user_agent: Option<String>,
    #[serde(default)]
    stealth_mode: Option<bool>,
    #[serde(default)]
    session_filter_mode: Option<String>,
    #[serde(default)]
    decacher_mode: Option<String>,
    #[serde(default)]
    stealth_pin_key: Option<bool>,
    #[serde(default)]
    stealth_skip_probes: Option<bool>,
    #[serde(default)]
    stealth_protocol_retry: Option<bool>,
}

fn parse_string_lines_or_array(val: Option<Value>, normalize_urls: bool) -> Option<Vec<String>> {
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
        let u = normalize_base_url(&item);
        if !u.is_empty() && !out.contains(&u) {
            out.push(u);
        }
    }
    Some(out)
}

fn save_error(message: String) -> Response {
    let status = if message == "Provider not found" {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    };
    (status, Json(json!({"ok":false,"message":message}))).into_response()
}

async fn api_save_provider(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SaveProviderReq>,
) -> Response {
    if req
        .user_agent
        .as_ref()
        .is_some_and(|ua| ua.len() > 256 || !ua.bytes().all(|c| c == b' ' || c.is_ascii_graphic()))
    {
        return (StatusCode::BAD_REQUEST, Json(json!({"ok":false,"message":"User-Agent must be at most 256 printable ASCII characters, without line breaks."}))).into_response();
    }
    let name = req.name.trim().to_string();
    let base_url = normalize_base_url(&req.base_url);
    if name.is_empty() || base_url.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "message": "Enter a provider name and an HTTPS URL without credentials, query or fragment. HTTP is allowed only on loopback." })),
        )
            .into_response();
    }

    let keys = parse_string_lines_or_array(req.keys, false);
    let mirrors_opt = parse_string_lines_or_array(req.mirror_urls, true);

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
                    Json(json!({"ok":false,"message":message})),
                )
                    .into_response()
            }
        },
        None => None,
    };

    let edited = req
        .id
        .as_deref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let is_new = edited.is_none();
    let pid = edited.unwrap_or_else(|| slugify_provider_id(&name));
    let taken =
        format!("You already have a provider named {name}. Edit that one, or choose another name.");

    let saved = state.persist_config(|cfg| {
        let prev = cfg.providers.get(&pid).cloned();
        let same = prev
            .as_ref()
            .filter(|old| normalize_base_url(&old.base_url) == base_url);
        // Missing means keep on the same destination only. An explicit empty
        // value clears this field. Never hand a stored credential to a new URL.
        let keys = keys
            .or_else(|| same.map(|p| p.keys.clone()))
            .unwrap_or_default();
        if same.is_none() {
            cfg.balance_providers.remove(&pid);
            cfg.sessions.remove(&pid);
        }
        // Saving over it would lose its keys.
        if is_new && prev.is_some() {
            return Err(taken.clone());
        }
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
            .or_else(|| same.map(|p| p.extra_headers.clone()))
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
        let user_agent = req
            .user_agent
            .or_else(|| prev.as_ref().map(|p| p.user_agent.clone()))
            .unwrap_or_default();
        let user_agent = user_agent.trim().to_string();
        let stealth_mode = req
            .stealth_mode
            .unwrap_or_else(|| prev.as_ref().map(|p| p.stealth_mode).unwrap_or(true));
        let session_filter_mode = req
            .session_filter_mode
            .map(|m| {
                let t = m.trim().to_ascii_lowercase();
                if t.is_empty() || t == "inherit" {
                    String::new()
                } else {
                    session_filter::FilterMode::parse(&t).as_str().to_string()
                }
            })
            .or_else(|| prev.as_ref().map(|p| p.session_filter_mode.clone()))
            .unwrap_or_default();
        let decacher_mode = req
            .decacher_mode
            .map(|m| {
                let t = m.trim().to_ascii_lowercase();
                if t.is_empty() || t == "inherit" {
                    String::new()
                } else {
                    decache::Mode::parse(&t).as_str().to_string()
                }
            })
            .or_else(|| prev.as_ref().map(|p| p.decacher_mode.clone()))
            .unwrap_or_default();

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
                user_agent,
                agents_md: agents_md
                    .or_else(|| prev.as_ref().map(|p| p.agents_md.clone()))
                    .unwrap_or_default(),
                model_agents_md: prev
                    .as_ref()
                    .map(|p| p.model_agents_md.clone())
                    .unwrap_or_default(),
                stealth_mode,
                session_filter_mode,
                decacher_mode,
                stealth_pin_key: req
                    .stealth_pin_key
                    .or_else(|| prev.as_ref().map(|p| p.stealth_pin_key))
                    .unwrap_or(true),
                stealth_protocol_retry: req
                    .stealth_protocol_retry
                    .or_else(|| prev.as_ref().map(|p| p.stealth_protocol_retry))
                    .unwrap_or(false),
                stealth_skip_probes: req
                    .stealth_skip_probes
                    .or_else(|| prev.as_ref().map(|p| p.stealth_skip_probes))
                    .unwrap_or(true),
            },
        );
        if cfg.default_provider.is_empty() {
            cfg.default_provider = pid.clone();
        }
        Ok(())
    });
    if let Err(message) = saved {
        if message == taken {
            return (
                StatusCode::CONFLICT,
                Json(json!({"ok":false,"message":message})),
            )
                .into_response();
        }
        return save_error(message);
    }

    if state.config_snapshot().automatic_catalogs {
        let st_clone = state.clone();
        let pid_clone = pid.clone();
        tokio::spawn(async move {
            scan_provider_catalog(st_clone, pid_clone).await;
        });
    }

    (StatusCode::OK, Json(json!({ "ok": true, "id": pid }))).into_response()
}

#[derive(Deserialize)]
struct AgentsMdReq {
    model: Option<String>,
    text: String,
}

async fn api_set_agents_md(
    State(state): State<Arc<AppState>>,
    Path(pid): Path<String>,
    Json(req): Json<AgentsMdReq>,
) -> Response {
    let outcome = state.update_config(|cfg| {
        let mut next = cfg.clone();
        let entry = next
            .providers
            .get_mut(&pid)
            .ok_or((StatusCode::NOT_FOUND, "Provider not found".to_string()))?;
        let set = agents_md::set_note(entry, req.model.as_deref(), &req.text)
            .map_err(|message| (StatusCode::BAD_REQUEST, message))?;
        save_config(&next).map_err(|message| (StatusCode::INTERNAL_SERVER_ERROR, message))?;
        *cfg = next;
        Ok(set)
    });
    match outcome {
        Ok(set) => (StatusCode::OK, Json(json!({"ok":true,"set":set}))).into_response(),
        Err((status, message)) => {
            (status, Json(json!({"ok":false,"message":message}))).into_response()
        }
    }
}

#[derive(Deserialize)]
struct RouterImportReq {
    payload: Value,
    #[serde(default)]
    apply: bool,
}

async fn api_import_router(
    State(state): State<Arc<AppState>>,
    Json(req): Json<RouterImportReq>,
) -> Json<Value> {
    let result = state.update_config(|cfg| {
        let mut next = cfg.clone();
        let report = cc_compat::import_from_router_json(&mut next, &req.payload)?;
        if req.apply && report["imported"].as_u64().unwrap_or(0) > 0 {
            save_config(&next)?;
            *cfg = next;
        }
        Ok::<_, String>(report)
    });
    Json(result.unwrap_or_else(|message| json!({"ok":false,"message":message})))
}

async fn api_delete_provider(
    State(state): State<Arc<AppState>>,
    Path(pid): Path<String>,
) -> Response {
    let saved = state.persist_config(|cfg| {
        if cfg.providers.remove(&pid).is_none() {
            return Err("Provider not found".to_string());
        }
        // Imported OAuth/API credentials are session-only. Drop them when the
        // corresponding provider is removed rather than retaining secrets in
        // the backend's in-memory rotation pool.
        cfg.sessions.remove(&pid);
        cfg.balance_providers.remove(&pid);
        cfg.failover_queue.retain(|x| x != &pid);
        if cfg.default_provider == pid {
            cfg.default_provider = cfg.providers.keys().next().cloned().unwrap_or_default();
        }
        Ok(())
    });
    if let Err(message) = saved {
        return save_error(message);
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

async fn api_set_default(State(state): State<Arc<AppState>>, Path(pid): Path<String>) -> Response {
    let saved = state.persist_config(|cfg| {
        if !cfg.providers.contains_key(&pid) {
            return Err("Provider not found".to_string());
        }
        cfg.default_provider = pid.clone();
        Ok(())
    });
    if let Err(message) = saved {
        return save_error(message);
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
#[derive(Deserialize, Default)]
struct SpeedtestReq {
    promote: Option<bool>,
    approved_url: Option<String>,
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
        // Latency tests never send credentials. Only test configured addresses.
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
        let Some(best) = results
            .iter()
            .find(|r| r.ok && !r.is_primary && Some(&r.url) == req.approved_url.as_ref())
        else {
            return (
                StatusCode::BAD_REQUEST,
                Json(
                    json!({"ok":false,"message":"Choose the exact reachable mirror to authorize."}),
                ),
            )
                .into_response();
        };
        let best_url = best.url.clone();
        if let Err(message) = state.persist_config(|cfg| {
            if let Some(p) = cfg.providers.get_mut(&pid) {
                if p.base_url != entry.base_url || !p.public_mirrors().contains(&best_url) {
                    return Err("Provider changed during speed test. Try again.".into());
                }
                let old_primary = normalize_base_url(&p.base_url);
                p.base_url = best_url.clone();
                cfg.balance_providers.remove(&pid);
                cfg.sessions.remove(&pid);
                p.mirror_urls.retain(|u| normalize_base_url(u) != best_url);
                if !old_primary.is_empty()
                    && !p
                        .mirror_urls
                        .iter()
                        .any(|u| normalize_base_url(u) == old_primary)
                {
                    p.mirror_urls.push(old_primary);
                }
                Ok(())
            } else {
                Err("Provider not found".into())
            }
        }) {
            return save_error(message);
        }
        promoted = Some(best_url);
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
            p.omit_credentials();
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
    config: Value,
    #[serde(default)]
    preview: bool,
    revision: Option<u64>,
    #[serde(default = "default_merge_true")]
    merge: bool,
}

fn default_merge_true() -> bool {
    true
}

/// Describe the effective changes after validation and permission filtering.
/// No values, including old keys, custom headers and local paths, cross the API.
fn import_preview(before: &ProxyConfig, after: &ProxyConfig) -> Value {
    use std::collections::BTreeSet;
    fn fields(a: &Value, b: &Value) -> BTreeSet<String> {
        [a, b]
            .into_iter()
            .filter_map(Value::as_object)
            .flat_map(|obj| obj.keys())
            .filter(|&key| a.get(key) != b.get(key))
            .cloned()
            .collect()
    }
    let old = json!(before);
    let new = json!(after);
    let mut settings = fields(&old, &new);
    settings.remove("initialized");
    settings.remove("providers");
    let mut provider_fields = BTreeSet::new();
    let (mut added, mut updated, mut removed, mut redirected) = (0, 0, 0, 0);
    for id in before.providers.keys() {
        if !after.providers.contains_key(id) {
            removed += 1;
        }
    }
    for id in after.providers.keys() {
        if !before.providers.contains_key(id) {
            added += 1;
        } else {
            let changes = fields(&old["providers"][id], &new["providers"][id]);
            if changes.contains("base_url") {
                redirected += 1;
            }
            if !changes.is_empty() {
                updated += 1;
                provider_fields.extend(changes);
            }
        }
    }
    json!({"added":added, "updated":updated, "removed":removed, "redirected":redirected,
           "settings":settings, "provider_fields":provider_fields})
}

async fn api_import(State(state): State<Arc<AppState>>, Json(req): Json<ImportReq>) -> Json<Value> {
    let refused = |message: String| Json(json!({ "ok": false, "message": message }));
    let has: std::collections::HashSet<String> = req
        .config
        .as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default();
    let mut file: ProxyConfig = match serde_json::from_value(req.config) {
        Ok(file) => file,
        Err(_) => return refused("This file is not a valid Exo backup.".into()),
    };
    let submitted = file.providers.len();
    for entry in file.providers.values_mut() {
        entry.base_url = normalize_base_url(&entry.base_url);
    }
    file.providers.retain(|pid, entry| {
        entry.mirror_urls = entry
            .mirror_urls
            .iter()
            .map(|url| normalize_base_url(url))
            .filter(|url| !url.is_empty())
            .collect();
        !entry.base_url.is_empty()
            && !pid.is_empty()
            && pid.len() <= 128
            && !pid
                .chars()
                .any(|c| c.is_control() || matches!(c, '/' | '?' | '#' | '@' | '%' | '\\'))
    });
    let imported = file.providers.len();
    if imported == 0 {
        return refused("This file has no providers with an address.".to_string());
    }
    if req.preview {
        let (before, revision) = {
            let current = state.cfg.read().unwrap();
            (
                Arc::clone(&current),
                state.config_revision.load(Ordering::Relaxed),
            )
        };
        let mut draft = (*before).clone();
        merge_import(&mut draft, file, &has, req.merge);
        return Json(
            json!({ "ok": true, "revision":revision, "imported":imported,
            "skipped":submitted-imported, "changes":import_preview(&before, &draft) }),
        );
    }
    if let Err(message) = state.persist_config(|cfg| {
        if req
            .revision
            .is_some_and(|revision| revision != state.config_revision.load(Ordering::Relaxed))
        {
            return Err(
                "Settings changed while you were reviewing this backup. Choose the file again."
                    .into(),
            );
        }
        merge_import(cfg, file, &has, req.merge);
        Ok(())
    }) {
        return refused(message);
    }
    Json(
        json!({ "ok": true, "imported": imported, "skipped":submitted-imported, "merged":req.merge }),
    )
}

/// Takes over the settings the file `has`, and leaves the rest alone.
fn merge_import(
    cfg: &mut ProxyConfig,
    file: ProxyConfig,
    has: &std::collections::HashSet<String>,
    merge: bool,
) {
    let before = cfg.providers.clone();
    if !merge {
        cfg.providers.clear();
        cfg.sessions.clear();
    }
    for (pid, mut entry) in file.providers {
        if is_luna_model(&entry.fallback_model) {
            entry.fallback_model.clear();
        }
        // Files made for sharing leave out keys and headers. Yours still belong to
        // this provider as long as its address is the same.
        let same = before
            .get(&pid)
            .filter(|old| normalize_base_url(&old.base_url) == entry.base_url);
        entry.stealth_protocol_retry = same.is_some_and(|old| old.stealth_protocol_retry);
        if let Some(old) = same {
            if entry.keys.is_empty() {
                entry.keys = old.keys.clone();
            }
            if entry.extra_headers.is_empty() {
                entry.extra_headers = old.extra_headers.clone();
            }
        }
        if same.is_none() {
            cfg.sessions.remove(&pid);
            cfg.balance_providers.remove(&pid);
        }
        cfg.providers.insert(pid, entry);
    }
    let has = |name: &str| has.contains(name);
    if has("cooldown_seconds") {
        cfg.cooldown_seconds = file.cooldown_seconds.clamp(5, 600);
    }
    if has("turn_limit_max") {
        cfg.turn_limit_max = file.turn_limit_max.min(500);
    }
    if has("turn_limit_keep_recent") {
        cfg.turn_limit_keep_recent = file.turn_limit_keep_recent.min(200);
    }
    if has("max_retries") {
        cfg.max_retries = file.max_retries.clamp(1, 50);
    }
    if has("session_rotate_after") {
        cfg.session_rotate_after = file.session_rotate_after.min(1000);
    }
    if has("wire_via_proxy") {
        cfg.wire_via_proxy = file.wire_via_proxy;
    }
    if has("session_compact_fallback") {
        cfg.session_compact_fallback = file.session_compact_fallback;
    }
    if has("session_filter_mode") {
        cfg.session_filter_mode = file.session_filter_mode;
    }
    if has("blocked_models") {
        cfg.blocked_models = file.blocked_models;
    }
    if has("aggregated_models") {
        cfg.aggregated_models = file.aggregated_models;
    }
    if has("hide_mascot") {
        cfg.hide_mascot = file.hide_mascot;
    }
    if has("notify_luna") {
        cfg.notify_luna = file.notify_luna;
    }
    if has("exa_overlay") {
        cfg.exa_overlay = file.exa_overlay;
    }
    if has("model_upgrader_enabled") {
        cfg.model_upgrader_enabled = file.model_upgrader_enabled;
    }
    if has("model_upgrade_rules") {
        cfg.model_upgrade_rules = upgrader::sanitize_rules(file.model_upgrade_rules, cfg);
    }
    cfg.aggregated_models.retain(|id| {
        aggregation::parse(id).is_some_and(|(pid, _)| cfg.providers.contains_key(pid))
    });
    cfg.auto_check.minutes = cfg.auto_check.minutes.clamp(5, 24 * 60);
    // A provider id alone isn't permission to send periodic prompts to a
    // replacement endpoint. Nor should a removed watch turn into "any model".
    let unchanged = |pid: &str| {
        before
            .get(pid)
            .zip(cfg.providers.get(pid))
            .is_some_and(|(old, new)| normalize_base_url(&old.base_url) == new.base_url)
    };
    cfg.auto_check.providers.retain(|pid| unchanged(pid));
    cfg.balance_providers
        .retain(|pid| cfg.providers.contains_key(pid));
    let explicit_watch = !cfg.dubias.watch.is_empty();
    cfg.dubias = cfg.dubias.clone().tidy(unchanged);
    if explicit_watch && cfg.dubias.watch.is_empty() {
        cfg.dubias.enabled = false;
    }
    if has("auto_failover") {
        cfg.auto_failover = file.auto_failover;
    }
    if has("strict_model_failover") {
        cfg.strict_model_failover = file.strict_model_failover;
    }
    if has("circuit_failure_threshold") {
        cfg.circuit_failure_threshold = file.circuit_failure_threshold.clamp(1, 20);
    }
    if has("circuit_cooldown_seconds") {
        cfg.circuit_cooldown_seconds = file.circuit_cooldown_seconds.clamp(10, 600);
    }
    if has("privacy_filter_enabled") {
        cfg.privacy_filter_enabled = file.privacy_filter_enabled;
    }
    if has("decacher_enabled") {
        cfg.decacher_enabled = file.decacher_enabled;
    }
    if has("privacy_policy") {
        cfg.privacy_policy = file.privacy_policy;
    }
    if has("decacher_mode") {
        cfg.decacher_mode = file.decacher_mode;
    }
    if has("external_cache_ttl_seconds") {
        cfg.external_cache_ttl_seconds = file.external_cache_ttl_seconds.clamp(30, 7 * 24 * 3600);
    }
    if has("external_cache_max_entries") {
        cfg.external_cache_max_entries = file.external_cache_max_entries.clamp(1, 5000);
    }
    if has("failover_queue") {
        cfg.failover_queue = file.failover_queue;
    }
    cfg.failover_queue
        .retain(|id| cfg.providers.contains_key(id));
    if cfg.providers.contains_key(&file.default_provider) {
        cfg.default_provider = file.default_provider;
    } else if !cfg.providers.contains_key(&cfg.default_provider) {
        cfg.default_provider = cfg.providers.keys().next().cloned().unwrap_or_default();
    }
    cfg.initialized = true;
}

#[derive(Deserialize, Default)]
struct CcSwitchImportDbReq {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    import_usage: bool,
}

async fn api_cc_switch_status() -> Json<Value> {
    let mut info = cc_compat::detect_cc_switch_status();
    if let Some(obj) = info.as_object_mut() {
        obj.insert("ok".to_string(), Value::Bool(true));
    }
    Json(info)
}

async fn api_cc_switch_import_db(
    State(state): State<Arc<AppState>>,
    req: Option<Json<CcSwitchImportDbReq>>,
) -> Json<Value> {
    let opts = req.map(|Json(r)| r).unwrap_or_default();
    let import_usage = opts.import_usage;
    let custom_path = opts.path;
    match cc_compat::import_from_cc_switch_db(&state, custom_path.as_deref(), import_usage) {
        Ok(summary) => Json(summary.to_json("db")),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

async fn api_cc_switch_import_json(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<Value>,
) -> Json<Value> {
    match cc_compat::import_from_cc_switch_json(&state, &payload) {
        Ok(summary) => Json(summary.to_json("json")),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

async fn api_cc_switch_export(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ExportQuery>,
) -> axum::response::Response {
    use axum::http::header;
    use axum::response::IntoResponse;
    let include_keys = q.include_keys.unwrap_or(0) == 1;
    let cfg = state.config_snapshot();
    let data = cc_compat::export_cc_switch_json(&cfg, include_keys);
    let body = serde_json::to_string_pretty(&data).unwrap_or_else(|_| "{}".to_string());
    (
        [
            (header::CONTENT_TYPE, "application/json; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"cc-switch-export.json\"",
            ),
        ],
        body,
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
fn provider_models_for_wiring(
    state: &AppState,
    cfg: &ProxyConfig,
    target_pid: Option<&str>,
) -> Vec<String> {
    let Some((pid, _, _)) = crate::config::resolve_active_provider(cfg, target_pid) else {
        return Vec::new();
    };
    let Ok(map) = state.probe_states.lock() else {
        return Vec::new();
    };
    let Some(pr) = map.get(&pid) else {
        return Vec::new();
    };
    let mut ok_models = Vec::new();
    let mut rl_models = Vec::new();
    let mut fallback_models = Vec::new();
    for m in &pr.models {
        if let Some(res) = pr.model_results.get(m) {
            if res.state == "ok" {
                ok_models.push(m.clone());
            } else if res.state == "ratelimit" {
                rl_models.push(m.clone());
            } else if !matches!(
                res.state.as_str(),
                "fail" | "auth401" | "netfail" | "mismatch"
            ) {
                fallback_models.push(m.clone());
            }
        } else {
            fallback_models.push(m.clone());
        }
    }
    if !ok_models.is_empty() || !rl_models.is_empty() {
        ok_models.extend(rl_models);
        return ok_models;
    }
    if !fallback_models.is_empty() {
        return fallback_models;
    }
    let mut out = Vec::new();
    for (m, res) in &pr.model_results {
        if res.state == "ok" || res.state == "ratelimit" {
            out.push(m.clone());
        }
    }
    out.sort();
    out
}

fn harness_display_label(kind: &str) -> &str {
    match kind {
        "codex" => "Codex",
        "claude" => "Claude",
        "deepseek" => "DeepSeek",
        "opencode" => "OpenCode",
        "gemini" => "Gemini CLI",
        "cli" => "CLI Env",
        "grok" => "Grok Build",
        "openclaw" => "OpenClaw",
        "hermes" => "Hermes",
        "pi" => "Pi",
        "omp" => "Oh My Pi",
        "mcode" => "MCode",
        "kimi" => "Kimi Code",
        "agy" => "Antigravity",
        "copilot" => "Copilot CLI",
        "workbuddy" => "WorkBuddy",
        "codebuddy" => "CodeBuddy",
        "zcode" => "ZCode",
        "qoder" => "Qoder",
        "b3code" => "b3 code",
        _ => kind,
    }
}

async fn ensure_models_tested_for_wiring(
    state: &Arc<AppState>,
    cfg: &ProxyConfig,
    target_pid: Option<&str>,
    harness_kind: &str,
    skip_test: bool,
) -> Result<Vec<String>, String> {
    let resolved = crate::config::resolve_active_provider(cfg, target_pid);
    if let Some((pid, entry, _)) = &resolved {
        wiring::check_wiring(cfg, pid, entry, harness_kind, true)?;
    }
    let is_stealth = resolved
        .as_ref()
        .and_then(|(pid, _, _)| cfg.providers.get(pid))
        .map(|p| p.stealth_mode && p.stealth_skip_probes)
        .unwrap_or(false);
    if !skip_test && cfg.test_on_wire {
        if let Some((pid, _, _)) = resolved.as_ref() {
            if is_stealth {
                // Stealth mode: never fire synthetic POST "Reply with OK." probes; only fetch GET /v1/models if catalog is empty.
                let has_catalog = state
                    .probe_states
                    .lock()
                    .ok()
                    .and_then(|map| map.get(pid).map(|pr| !pr.models.is_empty()))
                    .unwrap_or(false);
                if !has_catalog {
                    scan_provider_catalog(state.clone(), pid.clone()).await;
                }
            } else {
                test_provider_models_for_harness(state.clone(), pid.clone(), 0, Some(harness_kind))
                    .await;
            }
        }
    }
    let available = provider_models_for_wiring(state, cfg, target_pid);
    if let Some((pid, _, display_name)) = resolved {
        let (ok_count, rl_count, fail_count, tested_count) = state
            .probe_states
            .lock()
            .ok()
            .and_then(|map| map.get(&pid).cloned())
            .map(|pr| {
                let mut ok = 0usize;
                let mut rl = 0usize;
                let mut fail = 0usize;
                let fam_models: Vec<&String> = pr
                    .models
                    .iter()
                    .filter(|m| crate::wiring::matches_harness_family(harness_kind, m))
                    .collect();
                let scope: Vec<&String> = if fam_models.is_empty() {
                    pr.models.iter().collect()
                } else {
                    fam_models
                };
                for m in scope {
                    if let Some(res) = pr.model_results.get(m) {
                        match res.state.as_str() {
                            "ok" => ok += 1,
                            "ratelimit" => rl += 1,
                            "fail" | "auth401" | "netfail" | "mismatch" => fail += 1,
                            _ => {}
                        }
                    }
                }
                (ok, rl, fail, ok + rl + fail)
            })
            .unwrap_or((0, 0, 0, 0));

        // Abort activation when ALL matching models failed (never fall back to bundled/all models)
        if cfg.test_on_wire
            && !skip_test
            && !is_stealth
            && tested_count > 0
            && ok_count == 0
            && rl_count == 0
            && fail_count > 0
        {
            return Err(format!(
                "All {} {} models on {} failed live testing (0 OK, {} failed). Activation aborted so {} isn't loaded with broken or default models.",
                fail_count,
                harness_display_label(harness_kind),
                display_name,
                fail_count,
                harness_display_label(harness_kind),
            ));
        }
    }
    Ok(available)
}

#[derive(Deserialize, Default)]
struct ActivateReq {
    via_proxy: Option<bool>,
    restart_app: Option<bool>,
    model: Option<String>,
    skip_test: Option<bool>,
}

async fn api_activate_provider(
    State(state): State<Arc<AppState>>,
    Path(pid): Path<String>,
    body: Option<Json<ActivateReq>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let cfg_snap = state.config_snapshot();
    let available_models = match ensure_models_tested_for_wiring(
        &state,
        &cfg_snap,
        Some(&pid),
        "codex",
        req.skip_test.unwrap_or(false),
    )
    .await
    {
        Ok(m) => m,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "message": msg })),
            )
                .into_response();
        }
    };
    let via_proxy = req.via_proxy.unwrap_or(cfg_snap.wire_via_proxy);
    let restart = req.restart_app.unwrap_or(cfg_snap.restart_codex_on_switch);
    let res = app_settings::activate_codex(
        || {
            wire_codex(
                &cfg_snap,
                Some(&pid),
                via_proxy,
                req.model.as_deref(),
                &available_models,
            )
        },
        || {
            state.persist_config(|cfg| {
                if cfg.providers.get(&pid).map(|p| &p.base_url)
                    != cfg_snap.providers.get(&pid).map(|p| &p.base_url)
                {
                    return Err("The selected provider changed. Try activating it again.".into());
                }
                cfg.default_provider = pid.clone();
                Ok(())
            })
        },
    );
    let res = wiring::after_wiring("codex", restart, res);
    if res.is_ok() {
        if let Ok(mut w) = state.codex_watcher.lock() {
            w.invalidate();
        }
    }
    match res {
        Ok(msg) => (StatusCode::OK, Json(json!({ "ok": true, "message": msg }))).into_response(),
        Err(msg) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "message": msg })),
        )
            .into_response(),
    }
}

#[derive(Deserialize, Default)]
struct WireReq {
    provider_id: Option<String>,
    via_proxy: Option<bool>,
    restart_app: Option<bool>,
    model: Option<String>,
    skip_test: Option<bool>,
}

async fn api_wire_codex(
    State(state): State<Arc<AppState>>,
    body: Option<Json<WireReq>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let cfg_snap = state.config_snapshot();
    let available_models = match ensure_models_tested_for_wiring(
        &state,
        &cfg_snap,
        req.provider_id.as_deref(),
        "codex",
        req.skip_test.unwrap_or(false),
    )
    .await
    {
        Ok(m) => m,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "message": msg })),
            )
                .into_response()
        }
    };
    let via_proxy = req.via_proxy.unwrap_or(cfg_snap.wire_via_proxy);
    let restart = req.restart_app.unwrap_or(cfg_snap.restart_codex_on_switch);
    let res = app_settings::apply("codex", || {
        wire_codex(
            &cfg_snap,
            req.provider_id.as_deref(),
            via_proxy,
            req.model.as_deref(),
            &available_models,
        )
    });
    let res = wiring::after_wiring("codex", restart, res);
    if res.is_ok() {
        if let Ok(mut w) = state.codex_watcher.lock() {
            w.invalidate();
        }
    }
    match res {
        Ok(msg) => (StatusCode::OK, Json(json!({ "ok": true, "message": msg }))).into_response(),
        Err(msg) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "message": msg })),
        )
            .into_response(),
    }
}

async fn api_wire_codex_restore(State(state): State<Arc<AppState>>) -> Response {
    let res = app_settings::replace("codex", restore_codex_backup);
    if res.is_ok() {
        if let Ok(mut w) = state.codex_watcher.lock() {
            w.invalidate();
        }
    }
    match res {
        Ok(msg) => (StatusCode::OK, Json(json!({ "ok": true, "message": msg }))).into_response(),
        Err(msg) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "message": msg })),
        )
            .into_response(),
    }
}

async fn api_wire_opencode(
    State(state): State<Arc<AppState>>,
    body: Option<Json<WireReq>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let cfg = state.config_snapshot();
    let available_models = match ensure_models_tested_for_wiring(
        &state,
        &cfg,
        req.provider_id.as_deref(),
        "opencode",
        req.skip_test.unwrap_or(false),
    )
    .await
    {
        Ok(m) => m,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "message": msg })),
            )
                .into_response()
        }
    };
    let restart_app = req.restart_app.unwrap_or(cfg.restart_codex_on_switch);
    let result = app_settings::apply("opencode", || {
        wire_opencode(
            &cfg,
            req.provider_id.as_deref(),
            req.model.as_deref(),
            &available_models,
        )
    });
    let result = wiring::after_wiring("opencode", restart_app, result);
    match result {
        Ok(msg) => (StatusCode::OK, Json(json!({ "ok": true, "message": msg }))).into_response(),
        Err(msg) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "message": msg })),
        )
            .into_response(),
    }
}

async fn api_wire_cli(State(state): State<Arc<AppState>>, body: Option<Json<WireReq>>) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let cfg = state.config_snapshot();
    let available_models = match ensure_models_tested_for_wiring(
        &state,
        &cfg,
        req.provider_id.as_deref(),
        "cli",
        req.skip_test.unwrap_or(false),
    )
    .await
    {
        Ok(m) => m,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "message": msg })),
            )
                .into_response()
        }
    };
    let result = app_settings::apply("cli", || {
        wire_cli_env(
            &cfg,
            req.provider_id.as_deref(),
            req.model.as_deref(),
            &available_models,
        )
    });
    match result {
        Ok(msg) => (StatusCode::OK, Json(json!({ "ok": true, "message": msg }))).into_response(),
        Err(msg) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "message": msg })),
        )
            .into_response(),
    }
}

async fn api_wire_claude(
    State(state): State<Arc<AppState>>,
    body: Option<Json<WireReq>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let cfg = state.config_snapshot();
    let available_models = match ensure_models_tested_for_wiring(
        &state,
        &cfg,
        req.provider_id.as_deref(),
        "claude",
        req.skip_test.unwrap_or(false),
    )
    .await
    {
        Ok(m) => m,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "message": msg })),
            )
                .into_response()
        }
    };
    let restart_app = req.restart_app.unwrap_or(cfg.restart_codex_on_switch);
    let result = app_settings::apply("claude", || {
        wire_claude_code(
            &cfg,
            req.provider_id.as_deref(),
            req.model.as_deref(),
            &available_models,
        )
    });
    let result = wiring::after_wiring("claude", restart_app, result);
    match result {
        Ok(msg) => (StatusCode::OK, Json(json!({ "ok": true, "message": msg }))).into_response(),
        Err(msg) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "message": msg })),
        )
            .into_response(),
    }
}

async fn api_wire_gemini(
    State(state): State<Arc<AppState>>,
    body: Option<Json<WireReq>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let cfg = state.config_snapshot();
    let available_models = match ensure_models_tested_for_wiring(
        &state,
        &cfg,
        req.provider_id.as_deref(),
        "gemini",
        req.skip_test.unwrap_or(false),
    )
    .await
    {
        Ok(m) => m,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "message": msg })),
            )
                .into_response()
        }
    };
    let restart_app = req.restart_app.unwrap_or(cfg.restart_codex_on_switch);
    let result = app_settings::apply("gemini", || {
        wire_gemini_cli(
            &cfg,
            req.provider_id.as_deref(),
            req.model.as_deref(),
            &available_models,
        )
    });
    let result = wiring::after_wiring("gemini", restart_app, result);
    match result {
        Ok(msg) => (StatusCode::OK, Json(json!({ "ok": true, "message": msg }))).into_response(),
        Err(msg) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "message": msg })),
        )
            .into_response(),
    }
}

async fn api_wire_deepseek(
    State(state): State<Arc<AppState>>,
    body: Option<Json<WireReq>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let cfg = state.config_snapshot();
    let available_models = match ensure_models_tested_for_wiring(
        &state,
        &cfg,
        req.provider_id.as_deref(),
        "deepseek",
        req.skip_test.unwrap_or(false),
    )
    .await
    {
        Ok(m) => m,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "message": msg })),
            )
                .into_response()
        }
    };
    let restart_app = req.restart_app.unwrap_or(cfg.restart_codex_on_switch);
    let result = app_settings::apply("deepseek", || {
        wire_deepseek_harness(
            &cfg,
            req.provider_id.as_deref(),
            req.model.as_deref(),
            &available_models,
        )
    });
    let result = wiring::after_wiring("deepseek", restart_app, result);
    match result {
        Ok(msg) => (StatusCode::OK, Json(json!({ "ok": true, "message": msg }))).into_response(),
        Err(msg) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "message": msg })),
        )
            .into_response(),
    }
}

async fn api_wire_extra_harness(
    State(state): State<Arc<AppState>>,
    Path(kind): Path<String>,
    body: Option<Json<WireReq>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let cfg = state.config_snapshot();
    let available_models = match ensure_models_tested_for_wiring(
        &state,
        &cfg,
        req.provider_id.as_deref(),
        &kind,
        req.skip_test.unwrap_or(false),
    )
    .await
    {
        Ok(m) => m,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "message": msg })),
            )
                .into_response();
        }
    };
    let result = app_settings::apply(&kind, || {
        harnesses::wire_extra_harness(
            &kind,
            &cfg,
            req.provider_id.as_deref(),
            req.model.as_deref(),
            &available_models,
        )
    });
    match result {
        Ok(msg) => (StatusCode::OK, Json(json!({ "ok": true, "message": msg }))).into_response(),
        Err(msg) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "message": msg })),
        )
            .into_response(),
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
/// Keep the actual listener; probing a free port and rebinding races other apps.
/// Prefer `preferred` (default 127.0.0.1:8791) whenever available so wired tools
/// stay on the canonical address; fall back to `last` or an ephemeral port only
/// while `preferred` is occupied.
fn allocate_listener(
    preferred: SocketAddr,
    last: Option<SocketAddr>,
) -> std::io::Result<TcpListener> {
    let mut addrs = vec![preferred];
    if let Some(prev) = last.filter(|a| *a != preferred) {
        addrs.push(prev);
    }
    addrs.push(SocketAddr::new(preferred.ip(), 0));
    for addr in addrs {
        match TcpListener::bind(addr) {
            Ok(listener) => return Ok(listener),
            Err(e) if addr.port() != 0 && e.kind() == std::io::ErrorKind::AddrInUse => continue,
            #[cfg(windows)]
            Err(e) if addr.port() != 0 && e.raw_os_error() == Some(10013) => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

#[cfg(test)]
mod port_tests {
    use super::*;
    #[test]
    fn occupied_listener_survives_and_discovered_port_is_reused() {
        let busy = TcpListener::bind("127.0.0.1:0").unwrap();
        let wanted = busy.local_addr().unwrap();
        let allocated = allocate_listener(wanted, None).unwrap();
        let active = allocated.local_addr().unwrap();
        assert_ne!(wanted, active);
        assert!(std::net::TcpStream::connect(wanted).is_ok());
        drop(allocated);
        assert_eq!(
            allocate_listener(wanted, Some(active))
                .unwrap()
                .local_addr()
                .unwrap(),
            active
        );
        // Once the preferred port is free again, return to it instead of staying stranded.
        drop(busy);
        assert_eq!(
            allocate_listener(wanted, Some(active))
                .unwrap()
                .local_addr()
                .unwrap(),
            wanted
        );
    }
}

// This public identifier is unrelated to management credentials. Only a paired
// dashboard applies it, so tray reuse cannot select a stale or unpaired window.
fn browser_window_title() -> &'static str {
    static TITLE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TITLE.get_or_init(|| {
        let id = uuid::Uuid::new_v4().simple().to_string();
        format!("Exo Switch [{}]", &id[..12])
    })
}

/// Brings up this backend's paired browser dashboard. False if there is none.
#[cfg(windows)]
fn show_browser_window() -> bool {
    use std::ffi::c_void;
    #[link(name = "user32")]
    extern "system" {
        fn FindWindowExW(
            parent: *mut c_void,
            after: *mut c_void,
            class: *const u16,
            title: *const u16,
        ) -> *mut c_void;
        fn IsWindowVisible(window: *mut c_void) -> i32;
        fn IsIconic(window: *mut c_void) -> i32;
        fn ShowWindow(window: *mut c_void, how: i32) -> i32;
        fn SetForegroundWindow(window: *mut c_void) -> i32;
    }
    const SW_RESTORE: i32 = 9;
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    // Only an app window has the page's title alone. A tab adds the browser's name.
    let (class, title) = (wide("Chrome_WidgetWin_1"), wide(browser_window_title()));
    let mut window = std::ptr::null_mut();
    // SAFETY: both strings end in a zero, and every handle comes from the system.
    unsafe {
        loop {
            window = FindWindowExW(std::ptr::null_mut(), window, class.as_ptr(), title.as_ptr());
            if window.is_null() {
                return false;
            }
            if IsWindowVisible(window) != 0 {
                break;
            }
        }
        if IsIconic(window) != 0 {
            ShowWindow(window, SW_RESTORE);
        }
        SetForegroundWindow(window);
    }
    true
}

pub(crate) fn launch_app_window() {
    if crate::config::sandboxed() {
        return;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let has_display = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
            || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
        if !has_display {
            return;
        }
    }

    // Tauri window (src-tauri/), installed next to this exe. The browser window
    // below is only the fallback for when it is missing.
    if let Some(ui) = overlay::window_exe() {
        let mut cmd = std::process::Command::new(ui);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .process_group(0);
        }
        if let Ok(child) = cmd.spawn() {
            #[cfg(unix)]
            {
                let mut child = child;
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
            #[cfg(not(unix))]
            let _ = child;
            return;
        }
    }

    let Some(url) = endpoint::launcher_url() else {
        return;
    };

    #[cfg(windows)]
    {
        static ASKED: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
        let mut asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
        // A new backend has a new pairing session. Its first launch must
        // deliver the private launcher even if an old dashboard is still open.
        if asked.is_some_and(|at| at.elapsed() < Duration::from_secs(8))
            || (asked.is_some() && show_browser_window())
        {
            return;
        }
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
                *asked = Some(std::time::Instant::now());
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
        use std::os::unix::process::CommandExt;
        let app_arg = format!("--app={}", url);
        let ui_profile = crate::config::data_dir().join("ui-window");
        let _ = std::fs::create_dir_all(&ui_profile);
        let profile_arg = format!("--user-data-dir={}", ui_profile.to_string_lossy());
        for bin in [
            "chromium",
            "chromium-browser",
            "google-chrome",
            "google-chrome-stable",
            "brave-browser",
            "microsoft-edge",
        ] {
            let launched = std::process::Command::new(bin)
                .args([
                    &app_arg,
                    &profile_arg,
                    "--window-size=1280,780",
                    "--no-first-run",
                    "--no-default-browser-check",
                ])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .process_group(0)
                .spawn();
            if let Ok(mut child) = launched {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                return;
            }
        }
        if let Ok(mut child) = std::process::Command::new("xdg-open")
            .arg(&url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .spawn()
        {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}

async fn shutdown_signal(notify: Arc<tokio::sync::Notify>) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                notify.notify_waiters();
            }
            _ = async {
                if let Some(ref mut s) = sigterm {
                    let _ = s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                notify.notify_waiters();
            }
            _ = notify.notified() => {}
        }
    }
    #[cfg(not(unix))]
    {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                notify.notify_waiters();
            }
            _ = notify.notified() => {}
        }
    }
}

/// Everything Exo answers: its own page, its settings and the proxy.
fn app_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(serve_dashboard))
        .route("/_ui", get(serve_dashboard))
        .route("/_ui/fx.css", get(serve_fx_css))
        .route("/_ui/session.js", get(serve_session_js))
        .route("/_ui/fx.js", get(serve_fx_js))
        .route("/_ui/presets.json", get(presets::list))
        .route("/_ui/brands.svg", get(serve_brand_icons))
        .route("/_ui/exa", get(serve_exa))
        .route("/_ui/exa.css", get(serve_exa_css))
        .route("/_ui/exa.js", get(serve_exa_js))
        .route("/_ui/exa/:name", get(serve_exa_pic))
        .route("/_api/context", get(api_context))
        .route("/_api/load", get(api_load))
        .route("/_api/notices", get(api_notices))
        .route("/_api/notices/check", post(api_check_now))
        .route("/_api/notices/shown", post(api_notice_shown))
        .route("/_api/notices/open", post(api_notice_open))
        .route("/_api/notices/say", post(api_notice_say))
        .merge(dubias::routes())
        .route("/_ui/chats.js", get(serve_chats_js))
        .route("/_ui/tools.js", get(serve_tools_js))
        .route("/_ui/skill-finder.js", get(serve_finder_js))
        .route("/_ui/wire-map.js", get(serve_wire_map_js))
        .route("/_ui/wire-board.js", get(serve_wire_board_js))
        .route("/_ui/dubias-ask.js", get(serve_dubias_ask_js))
        .route("/_ui/dubias-plan.js", get(serve_dubias_plan_js))
        .route("/_ui/edge-light.js", get(serve_edge_light_js))
        .route("/_ui/tool-scan.js", get(serve_tool_scan_js))
        .route("/_ui/skill-use.js", get(serve_skill_use_js))
        .route("/_ui/wire-rules.js", get(serve_wire_rules_js))
        .route("/_ui/app-rail.js", get(serve_app_rail_js))
        .route("/_ui/apps.svg", get(serve_app_icons))
        .route("/_ui/thinking.js", get(serve_thinking_js))
        .route("/_ui/balance.js", get(serve_balance_js))
        .route("/_ui/app-plugins.js", get(serve_app_plugins_js))
        .route("/_ui/pages.css", get(serve_pages_css))
        .route("/_ui/usage.js", get(serve_usage_js))
        .route("/_ui/settings.js", get(serve_settings_js))
        .route("/_ui/usage.css", get(serve_usage_css))
        .route("/_ui/dubias.js", get(serve_dubias_js))
        .route("/_ui/dubias.css", get(serve_dubias_css))
        .route("/_api/locations", get(api_locations))
        .route("/_api/changelog", get(api_changelog))
        .route("/favicon.ico", get(serve_favicon))
        .route("/icon.png", get(serve_icon_png))
        .route("/_api/update/check", get(api_update_check))
        .route("/_api/update/apply", post(api_update_apply))
        .route("/_api/events", get(api_events))
        .route("/_api/state", get(api_state))
        .route("/_api/trace", get(api_trace))
        .route("/_api/stats", get(api_state))
        .route("/_api/toggle", post(api_toggle))
        .route("/_api/settings", post(api_settings))
        .route("/_api/aggregation/catalog", get(aggregation::catalog))
        .route("/_api/upgrader/test", post(api_test_upgrader))
        .route("/_api/onboarding/seen", post(api_onboarding_seen))
        .route("/_api/providers/restore-presets", post(api_restore_presets))
        .route("/_api/breakers/reset", post(api_breakers_reset))
        .route("/_api/usage/reset", post(api_usage_reset))
        .route("/_api/usage-analytics", get(api_usage_analytics))
        .route("/_api/usage-export", get(api_usage_export))
        .route("/_api/usage-sync", post(api_usage_sync))
        .route("/_api/usage-prices", post(api_set_price))
        .route("/_api/provider", post(api_save_provider))
        .route(
            "/_api/provider/:pid",
            get(api_get_provider).delete(api_delete_provider),
        )
        .route("/_api/provider/:pid/agents-md", post(api_set_agents_md))
        .route("/_api/default/:pid", post(api_set_default))
        .route("/_api/activate/:pid", post(api_activate_provider))
        .route("/_api/balance/:pid", post(balance::one))
        .route("/_api/balances", get(balance::list))
        .route("/_api/speedtest/:pid", post(api_speedtest))
        .route("/_api/verify-identity/:pid", post(api_verify_identity))
        .route("/_api/export", get(api_export))
        .route("/_api/import", post(api_import))
        .route("/_api/cc-switch/status", get(api_cc_switch_status))
        .route("/_api/plugins", get(plugins::api_list))
        .route("/_api/cache/status", get(external_cache::api_status))
        .route("/_api/cc-switch/import-db", post(api_cc_switch_import_db))
        .route(
            "/_api/cc-switch/import-json",
            post(api_cc_switch_import_json),
        )
        .route("/_api/cc-switch/export", get(api_cc_switch_export))
        .route("/_api/env-conflicts", get(api_env_conflicts))
        .route("/_api/env-conflicts/clear", post(api_clear_env_conflicts))
        .route("/_api/autostart", post(api_autostart))
        .route("/_api/app-settings", get(app_settings::list))
        .route(
            "/_api/app-settings/:app/models",
            post(app_settings::set_models),
        )
        .route("/_api/app-settings/:app/undo", post(app_settings::undo))
        .route("/_api/app-settings/:app/remove", post(app_settings::remove))
        .route("/_api/wire/codex", post(api_wire_codex))
        .route("/_api/wire/codex/restore", post(api_wire_codex_restore))
        .route("/_api/wire/opencode", post(api_wire_opencode))
        .route("/_api/wire/cli", post(api_wire_cli))
        .route("/_api/wire/claude", post(api_wire_claude))
        .route("/_api/wire/gemini", post(api_wire_gemini))
        .route("/_api/wire/deepseek", post(api_wire_deepseek))
        .route("/_api/wire/harness/:kind", post(api_wire_extra_harness))
        .route("/_api/scan/:pid", post(api_scan_one))
        .route("/_api/scan-all", post(api_scan_all))
        .route("/_api/test-provider/:pid", post(api_test_provider))
        .route("/_api/test-model/:pid", post(api_test_model))
        .route("/_api/test-all", post(api_test_all))
        .merge(
            Router::new()
                .route("/_api/codex/threadripper", post(threadripper::run))
                .route("/_api/workspace", post(workspace::edit))
                .route("/_api/workspace/manifest", post(workspace::manifest))
                .route("/_api/import/router", post(api_import_router))
                .route("/_api/import/oauth", post(auth_import::import))
                .route("/_api/plugins/toggle", post(plugins::api_toggle))
                .route("/_api/plugins/action", post(plugins::api_action))
                .route("/_api/cache/clear", post(external_cache::api_clear))
                .route("/_api/aggregation/catalog", post(aggregation::save))
                .route("/_api/chats/list", post(chats::list))
                .route("/_api/chats/read", post(chats::read))
                .route("/_api/chats/skills", post(chats::skills))
                .route("/_api/chats/save", post(chats::save))
                .route("/_api/chats/open", post(chats::open))
                .route("/_api/shared/list", post(shared::list))
                .route("/_api/shared/rules", post(shared::list_rules))
                .route("/_api/shared/skills", post(shared::list_skills))
                .route("/_api/shared/scan", post(shared::scan_computer))
                .route("/_api/shared/change", post(shared::change))
                .route("/_api/skill-finder/list", post(shared::list_finder))
                .route("/_api/skill-finder/change", post(shared::change_finder))
                .route("/_api/app-plugins/list", post(app_plugins::list))
                .route("/_api/app-plugins/change", post(app_plugins::change))
                .layer(DefaultBodyLimit::max(4 * 1024 * 1024))
                .layer(axum::middleware::from_fn(guard::local_editor)),
        )
        .route_layer(axum::middleware::from_fn(guard::management))
        .route("/_api/health", get(api_health))
        .route("/p/:provider_id/v1beta/*subpath", any(route_named_provider))
        .route("/p/:provider_id/v1/*subpath", any(route_named_provider))
        .route("/p/:provider_id/b3code/v1/*subpath", any(b3code::route))
        .route("/v1beta/*subpath", any(route_default_provider))
        .route("/v1/*subpath", any(route_default_provider))
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
        .layer(axum::middleware::from_fn(guard::only_local))
        .with_state(state)
}

/// 2 worker threads keep idle stack RAM minimal (~5-8 MB) while handling full localhost concurrency.
#[tokio::main(worker_threads = 2)]
async fn main() {
    std::panic::set_hook(Box::new(|info| {
        crate::config::trace_line(&format!("PANIC           | {}", info));
    }));
    let headless = std::env::args().any(|a| a == "--headless" || a == "--background");

    let preferred = endpoint::preferred();
    let record = endpoint::record_path(preferred);
    std::fs::create_dir_all(record.parent().unwrap()).expect("create proxy discovery directory");
    let instance = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(record.with_extension("lock"))
        .expect("open proxy instance lock");
    match instance.try_lock() {
        Ok(()) => (),
        Err(std::fs::TryLockError::WouldBlock) => {
            if !headless {
                for _ in 0..30 {
                    let addr = endpoint::remembered(preferred).unwrap_or(preferred);
                    if endpoint::healthy(addr) {
                        config::set_active_addr(addr);
                        launch_app_window();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            return;
        }
        Err(e) => panic!("proxy instance lock: {e}"),
    }
    let previous = endpoint::remembered(preferred);
    let reserved = allocate_listener(preferred, previous).expect("allocate proxy listener");
    let active = reserved.local_addr().expect("bound proxy address");
    config::set_active_addr(active);
    guard::write_launcher(&record, active).expect("publish private dashboard launcher");
    config::atomic_write_file(&record, active.port().to_string().as_bytes())
        .expect("publish proxy port");
    updater::clear_updating_marker();
    if active != preferred {
        config::trace_line(&format!(
            "LISTEN          | preferred={preferred} | active={active}"
        ));
    }
    reserved
        .set_nonblocking(true)
        .expect("configure proxy listener");
    let listener =
        tokio::net::TcpListener::from_std(reserved).expect("use reserved proxy listener");
    let cfg = load_config();
    let state = AppState::new(cfg);
    notices::start(state.clone());
    dubias::start(state.clone());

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

    // Startup should never contact an upstream without the local user's consent.
    if state.config_snapshot().automatic_catalogs {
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

    let app = app_router(state.clone());

    let shutdown_notify = state.shutdown.clone();
    tray::spawn_tray(state.clone(), shutdown_notify.clone());

    if !headless {
        // The port is already open, so the window can load straight away.
        tokio::task::spawn_blocking(launch_app_window);
    }

    axum::serve(listener, app)
        // Send every piece of text at once; waiting for more adds about 40 ms.
        .tcp_nodelay(true)
        .with_graceful_shutdown(shutdown_signal(shutdown_notify))
        .await
        .expect("serve exo-switch");

    state.flush_usage_stats();
    if active.ip().is_loopback() {
        let _ = std::fs::remove_file(record.with_extension("html"));
    }
}

#[cfg(test)]
mod demo;
#[cfg(test)]
mod settings_api_tests;
