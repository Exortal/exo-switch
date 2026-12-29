//! b3 code, T3 Code's server written in Blood. Its provider `exo` asks Exo which
//! models there are, so its settings only hold an address. That address is b3 code's
//! own (`/p/<provider>/b3code/v1`), so Exo knows who is asking.

use crate::app_settings::merge;
use crate::config::{atomic_write_file, base_local_url, home_dir};
use crate::proxy::AppState;
use crate::{aggregation, app_settings, wire};
use axum::body::Bytes;
use axum::extract::{Path as UrlPath, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const APP: &str = "b3code";
/// The name of the entry and of the driver, as b3 code's `provider_exo` expects them.
const INSTANCE: &str = "exo";

/// The default folder, which T3 Code uses too, and the ones b3 code's guides suggest.
/// Another `--base-dir` can be given to Exo in `T3CODE_HOME`.
fn data_dirs() -> Vec<PathBuf> {
    let main = std::env::var_os("T3CODE_HOME")
        .filter(|dir| !dir.is_empty())
        .map_or_else(|| home_dir().join(".t3"), PathBuf::from);
    let local = std::env::var_os("LOCALAPPDATA")
        .map_or_else(|| home_dir().join("AppData").join("Local"), PathBuf::from);
    let mut others: Vec<PathBuf> = fs::read_dir(local)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("b3-code"))
        .map(|entry| entry.path())
        .collect();
    others.push(home_dir().join("b3-data"));
    others.retain(|dir| dir.join("userdata").is_dir() && *dir != main);
    others.sort();
    others.insert(0, main);
    others
}

pub fn settings_paths() -> Vec<PathBuf> {
    data_dirs()
        .iter()
        .map(|dir| dir.join("userdata").join("settings.json"))
        .collect()
}

fn object<'a>(
    parent: &'a mut Map<String, Value>,
    key: &str,
) -> Result<&'a mut Map<String, Value>, String> {
    parent
        .entry(key)
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| {
            format!("Nothing was changed. \"{key}\" in b3 code's settings isn't an object.")
        })
}

/// Points b3 code at Exo in every data folder it has.
pub fn wire(pid: &str) -> Result<(), String> {
    let address = format!("{}/p/{pid}/{APP}/v1", base_local_url());
    settings_paths()
        .iter()
        .try_for_each(|path| wire_file(path, &address))
}

fn wire_file(path: &Path, address: &str) -> Result<(), String> {
    let mut settings = match fs::read_to_string(path) {
        Ok(text) => merge::parse_json(&text)
            .map_err(|why| format!("Exo couldn't read {}: {why}.", path.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Map::new(),
        Err(e) => return Err(format!("Exo couldn't read {}: {e}.", path.display())),
    };
    let entry = object(object(&mut settings, "providerInstances")?, INSTANCE)?;
    entry.insert("driver".into(), json!(INSTANCE));
    entry.insert("enabled".into(), json!(true));
    let config = object(entry, "config")?;
    config.insert("baseUrl".into(), json!(address));
    // A key for another address doesn't belong to this one, and either switch turns it off.
    config.shift_remove("apiKey");
    config.shift_remove("enabled");
    atomic_write_file(path, merge::write_json(&settings).as_bytes())
        .map_err(|e| format!("Exo couldn't write {}: {e}.", path.display()))
}

/// Removes the entry if it still points at Exo.
pub fn strip(settings: &mut Map<String, Value>, is_exo: impl Fn(&str) -> bool) {
    let Some(all) = settings
        .get_mut("providerInstances")
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    if all
        .get(INSTANCE)
        .and_then(|e| e["config"]["baseUrl"].as_str())
        .is_some_and(is_exo)
    {
        all.shift_remove(INSTANCE);
        if all.is_empty() {
            settings.shift_remove("providerInstances");
        }
    }
}

pub fn is_asking(uri: &Uri) -> bool {
    uri.path()
        .strip_prefix("/p/")
        .and_then(|rest| rest.split('/').nth(1))
        == Some(APP)
}

/// Like the plain route, but the list of models is the one picked for b3 code.
pub async fn route(
    State(state): State<Arc<AppState>>,
    UrlPath((pid, subpath)): UrlPath<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !state.config_snapshot().providers.contains_key(&pid) {
        return wire::unknown_provider();
    }
    let picked = app_settings::models(APP);
    if method == Method::GET && subpath.trim_matches('/') == "models" && !picked.is_empty() {
        return Json(aggregation::app_model_list(
            &state.config_snapshot(),
            &picked,
        ))
        .into_response();
    }
    wire::serve(state, Some(pid), subpath, method, uri, headers, body).await
}
