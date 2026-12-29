//! The dashboard's view of app settings: what can be undone, Undo, and Remove Exo.

use super::{history, label, one_at_a_time, places, rewind, strip, APPS};
use crate::proxy::AppState;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use std::sync::Arc;

fn is_connected(app: &str) -> bool {
    places(app)
        .iter()
        .filter_map(|p| p.read().ok().flatten())
        .any(|text| strip::mentions_exo(&text))
}

pub(super) fn status() -> Vec<Value> {
    let _guard = one_at_a_time();
    APPS.iter()
        .map(|(id, name)| {
            let (steps, problem) = match history(id) {
                Ok(steps) => (steps, None),
                Err(e) => (Vec::new(), Some(e)),
            };
            let last = steps
                .last()
                .map(|(_, s)| json!({ "time": s.time, "what": s.what }));
            json!({
                "id": id,
                "name": name,
                "connected": is_connected(id),
                "steps": steps.len(),
                "last": last,
                "models": super::models(id),
                "problem": problem,
            })
        })
        .collect()
}

pub fn undo_last(app: &str) -> Result<String, String> {
    let name = label(app)?;
    let _guard = one_at_a_time();
    let Some((_, last)) = history(app)?.pop() else {
        return Err(format!("There is nothing to undo for {name}."));
    };
    rewind(app, 1, false)?;
    let what = last.what.trim_end_matches('.');
    if app == super::SHARED {
        return Ok(format!("Undone: {what}. Restart the apps that are open."));
    }
    Ok(format!(
        "Undone for {name}: {what}. Restart it if it's open."
    ))
}

/// The newest change that can be undone: when, and what.
pub fn last_change(app: &str) -> Result<Option<(String, String)>, String> {
    let _guard = one_at_a_time();
    Ok(history(app)?.pop().map(|(_, step)| (step.time, step.what)))
}

pub(super) fn remove_exo(app: &str) -> Result<String, String> {
    let name = label(app)?;
    let _guard = one_at_a_time();
    Ok(if rewind(app, usize::MAX, true)? {
        format!("Removed Exo from {name}. Restart it if it's open.")
    } else {
        format!("{name} wasn't using Exo, so nothing was changed.")
    })
}

fn answer(state: &AppState, result: Result<String, String>) -> Response {
    if let Ok(mut watcher) = state.codex_watcher.lock() {
        watcher.invalidate();
    }
    match result {
        Ok(message) => Json(json!({ "ok": true, "message": message })).into_response(),
        Err(message) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "message": message })),
        )
            .into_response(),
    }
}

pub async fn list() -> Response {
    Json(json!({ "apps": status() })).into_response()
}

pub async fn set_models(
    State(state): State<Arc<AppState>>,
    Path(app): Path<String>,
    Json(ids): Json<Vec<String>>,
) -> Response {
    let result = give(&state, &app, &ids);
    answer(&state, result)
}

fn give(state: &AppState, app: &str, ids: &[String]) -> Result<String, String> {
    if app == "codex" {
        state.update_config(|cfg| {
            let restart = cfg.restart_codex_on_switch;
            super::models::set(app, cfg, ids, restart)
        })
    } else {
        let mut cfg = (*state.config_snapshot()).clone();
        let restart = cfg.restart_codex_on_switch;
        super::models::set(app, &mut cfg, ids, restart)
    }
}

pub async fn undo(State(state): State<Arc<AppState>>, Path(app): Path<String>) -> Response {
    answer(&state, undo_last(&app))
}

pub async fn remove(State(state): State<Arc<AppState>>, Path(app): Path<String>) -> Response {
    answer(&state, remove_exo(&app))
}
