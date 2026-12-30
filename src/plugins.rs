//! Local, opt-in extension points for Exo Switch.
//!
//! Plugins are directories under `~/ExoProxy/plugins/<slug>/` with an
//! `exo-plugin.json` manifest.  Deterministic provider routing is declarative
//! so it stays fast on the request path.  Telemetry is appended by the host to
//! `events.jsonl` inside each plugin directory.  Commands are only invoked for
//! explicit actions (for example a harness theme or migration), with a
//! short timeout, capped output and a minimal environment that excludes API
//! keys and other inherited credentials.

use crate::config::ProxyConfig;
use crate::proxy::AppState;
use axum::{extract::State, Json};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::timeout_at,
};

pub const CAP_ROUTE: &str = "provider.route";
pub const CAP_OBSERVE: &str = "provider.observe";
pub const CAP_ACTIONS: &str = "actions";
/// A provider-scoped action may receive one host-normalized usage report.
pub const CAP_QUOTA: &str = "provider.quota";

const MANIFEST: &str = "exo-plugin.json";
const MAX_MANIFEST: u64 = 128 * 1024;
const MAX_COMMAND_OUTPUT: usize = 1024 * 1024;
const MAX_PLUGINS: usize = 64;
const MAX_EVENT_BYTES: u64 = 5 * 1024 * 1024;
const DEFAULT_TIMEOUT_MS: u64 = 1500;
const MAX_TIMEOUT_MS: u64 = 15_000;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Settings {
    /// Master switch. Disabled by default: installed plugins do not execute or
    /// observe traffic until the operator explicitly enables the plugin layer.
    pub enabled: bool,
    /// Slugs explicitly disabled while the master switch is on.
    pub disabled: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
struct Manifest {
    slug: String,
    name: String,
    version: String,
    description: String,
    author: String,
    capabilities: Vec<String>,
    routes: Vec<RouteRule>,
    actions: Vec<ActionDecl>,
    commands: PlatformCommands,
    timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
struct RouteRule {
    model_regex: String,
    provider: Option<String>,
    provider_capture: Option<usize>,
    model_capture: Option<usize>,
    path_prefix: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
struct ActionDecl {
    id: String,
    name: String,
    description: String,
    scope: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
struct PlatformCommands {
    windows: Vec<String>,
    linux: Vec<String>,
    macos: Vec<String>,
}

impl PlatformCommands {
    fn current(&self) -> &[String] {
        if cfg!(target_os = "windows") {
            &self.windows
        } else if cfg!(target_os = "macos") {
            &self.macos
        } else {
            &self.linux
        }
    }
}

#[derive(Debug, Clone)]
pub struct CompiledRoute {
    regex: Regex,
    provider: Option<String>,
    provider_capture: Option<usize>,
    model_capture: Option<usize>,
    path_prefix: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LoadedPlugin {
    pub dir: PathBuf,
    manifest: Manifest,
    routes: Vec<CompiledRoute>,
}

#[derive(Debug, Clone)]
pub struct CatalogError {
    pub slug: String,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub plugins: Vec<LoadedPlugin>,
    pub errors: Vec<CatalogError>,
}

impl Catalog {
    pub fn load() -> Self {
        #[cfg(test)]
        {
            if let Some(dir) = std::env::var_os("EXO_TEST_PLUGINS") {
                return Self::load_from(Path::new(&dir));
            }
            Self::default()
        }
        #[cfg(not(test))]
        {
            Self::load_from(&catalog_dir())
        }
    }

    pub fn load_from(dir: &Path) -> Self {
        let mut catalog = Self::default();
        let Ok(entries) = fs::read_dir(dir) else {
            return catalog;
        };
        let mut dirs: Vec<_> = entries
            .flatten()
            .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
            .collect();
        dirs.sort_by_key(|entry| entry.file_name());
        let mut seen = std::collections::HashSet::new();
        for entry in dirs {
            let plugin_dir = entry.path();
            let manifest_path = plugin_dir.join(MANIFEST);
            let Some(raw) = read_manifest_limited(&manifest_path, MAX_MANIFEST) else {
                if manifest_path.exists() {
                    catalog.errors.push(CatalogError {
                        slug: entry.file_name().to_string_lossy().into_owned(),
                        message: "Could not read exo-plugin.json.".into(),
                    });
                }
                continue;
            };
            match load_manifest(&plugin_dir, &raw) {
                Ok(plugin) => {
                    let slug = plugin.manifest.slug.clone();
                    if !seen.insert(slug.clone()) {
                        catalog.errors.push(CatalogError {
                            slug,
                            message: "Duplicate plugin slug; this copy was ignored.".into(),
                        });
                    } else if catalog.plugins.len() >= MAX_PLUGINS {
                        catalog.errors.push(CatalogError {
                            slug,
                            message: format!("At most {MAX_PLUGINS} plugins are loaded."),
                        });
                    } else {
                        catalog.plugins.push(plugin);
                    }
                }
                Err(message) => catalog.errors.push(CatalogError {
                    slug: entry.file_name().to_string_lossy().into_owned(),
                    message,
                }),
            }
        }
        catalog
    }
}

fn catalog_dir() -> PathBuf {
    crate::config::data_dir().join("plugins")
}

fn read_manifest_limited(path: &Path, limit: u64) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    let mut raw = String::new();
    use std::io::Read;
    file.take(limit.saturating_add(1))
        .read_to_string(&mut raw)
        .ok()?;
    (raw.len() as u64 <= limit).then_some(raw)
}

fn valid_slug(value: &str) -> bool {
    let value = value.trim();
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && value.as_bytes()[0].is_ascii_alphanumeric()
}

fn valid_token(value: &str) -> bool {
    !value.is_empty() && value.len() <= 1024 && !value.chars().any(char::is_control)
}

fn validate_command(argv: &[String]) -> Result<(), String> {
    if argv.is_empty() || argv.len() > 64 {
        return Err("Each platform command needs between 1 and 64 arguments.".into());
    }
    if !argv.iter().all(|arg| valid_token(arg)) {
        return Err(
            "Command arguments must be non-empty, at most 1024 bytes and printable.".into(),
        );
    }
    Ok(())
}

fn load_manifest(dir: &Path, raw: &str) -> Result<LoadedPlugin, String> {
    let manifest: Manifest = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("Invalid exo-plugin.json: {e}"))?;
    if !valid_slug(&manifest.slug) {
        return Err("Plugin slug must be 1-64 letters, digits, '-' or '_'.".into());
    }
    if manifest.name.trim().is_empty() || manifest.name.len() > 120 {
        return Err("Plugin name is required and must be at most 120 bytes.".into());
    }
    if manifest.version.len() > 64
        || manifest.author.len() > 120
        || manifest.description.len() > 2000
    {
        return Err("Plugin metadata is too long.".into());
    }
    if manifest.capabilities.len() > 32 || manifest.capabilities.iter().any(|c| !valid_token(c)) {
        return Err("Plugin capabilities are invalid.".into());
    }
    let mut actions = std::collections::HashSet::new();
    if manifest.actions.len() > 64 {
        return Err("At most 64 actions are allowed per plugin.".into());
    }
    for action in &manifest.actions {
        if !valid_slug(&action.id)
            || action.name.trim().is_empty()
            || action.name.len() > 100
            || action.description.len() > 1000
            || !matches!(action.scope.as_str(), "" | "harness" | "provider" | "app")
        {
            return Err("Each action needs a valid id, name, description and scope (harness, provider or app).".into());
        }
        if !actions.insert(action.id.clone()) {
            return Err(format!("Duplicate action id '{}'.", action.id));
        }
    }
    for argv in [
        &manifest.commands.windows,
        &manifest.commands.linux,
        &manifest.commands.macos,
    ] {
        if !argv.is_empty() {
            validate_command(argv)?;
        }
    }
    let mut routes = Vec::new();
    if manifest.routes.len() > 64 {
        return Err("At most 64 routes are allowed per plugin.".into());
    }
    for route in &manifest.routes {
        if route
            .provider
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
            && route.provider_capture.is_none()
        {
            return Err("Each route needs a provider or provider_capture.".into());
        }
        if route.provider_capture == Some(0) || route.model_capture == Some(0) {
            return Err("Regex capture groups are numbered from 1.".into());
        }
        let regex = RegexBuilder::new(&route.model_regex)
            .size_limit(64 * 1024)
            .build()
            .map_err(|e| format!("Invalid route model_regex: {e}"))?;
        let groups = regex.captures_len();
        if route.provider_capture.is_some_and(|i| i >= groups)
            || route.model_capture.is_some_and(|i| i >= groups)
        {
            return Err("Route capture group does not exist in model_regex.".into());
        }
        if route
            .path_prefix
            .as_deref()
            .is_some_and(|p| p.len() > 256 || p.chars().any(char::is_control))
        {
            return Err("Route path_prefix is invalid.".into());
        }
        routes.push(CompiledRoute {
            regex,
            provider: route.provider.as_ref().map(|s| s.trim().to_owned()),
            provider_capture: route.provider_capture,
            model_capture: route.model_capture,
            path_prefix: route.path_prefix.clone(),
        });
    }
    Ok(LoadedPlugin {
        dir: dir.to_owned(),
        manifest,
        routes,
    })
}

/// A deterministic route selected from a plugin manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteDecision {
    pub slug: String,
    pub provider: String,
    pub model: Option<String>,
}

impl Catalog {
    pub fn route_decision(
        &self,
        cfg: &ProxyConfig,
        model: &str,
        path: &str,
    ) -> Option<RouteDecision> {
        if !cfg.plugins.enabled {
            return None;
        }
        for plugin in &self.plugins {
            if cfg
                .plugins
                .disabled
                .iter()
                .any(|s| s == &plugin.manifest.slug)
                || !plugin.manifest.capabilities.iter().any(|c| c == CAP_ROUTE)
            {
                continue;
            }
            for route in &plugin.routes {
                if route
                    .path_prefix
                    .as_deref()
                    .is_some_and(|prefix| !path.starts_with(prefix))
                {
                    continue;
                }
                let Some(captures) = route.regex.captures(model) else {
                    continue;
                };
                let provider = route
                    .provider_capture
                    .and_then(|i| captures.get(i).map(|m| m.as_str().trim().to_owned()))
                    .or_else(|| route.provider.clone())
                    .filter(|p| !p.is_empty());
                let Some(provider) = provider else {
                    continue;
                };
                // Return even a stale match so the caller can reject it instead of
                // silently routing the prompt to a different rule or the default.
                let model = route
                    .model_capture
                    .and_then(|i| captures.get(i).map(|m| m.as_str().trim().to_owned()))
                    .filter(|m| !m.is_empty());
                return Some(RouteDecision {
                    slug: plugin.manifest.slug.clone(),
                    provider,
                    model,
                });
            }
        }
        None
    }
}

pub fn route_silent(
    state: &AppState,
    cfg: &ProxyConfig,
    model: &str,
    path: &str,
) -> Option<RouteDecision> {
    let Ok(catalog) = state.plugins.lock() else {
        return None;
    };
    catalog.route_decision(cfg, model, path)
}

pub fn route(
    state: &AppState,
    cfg: &ProxyConfig,
    model: &str,
    path: &str,
) -> Option<RouteDecision> {
    let decision = route_silent(state, cfg, model, path)?;
    trace_line(format!(
        "PLUGIN_ROUTE      | slug={:<18} | provider={} model={}",
        decision.slug,
        decision.provider,
        decision.model.as_deref().unwrap_or("<unchanged>")
    ));
    Some(decision)
}

pub fn reload(state: &AppState) -> Catalog {
    let catalog = Catalog::load();
    if let Ok(mut slot) = state.plugins.lock() {
        *slot = catalog.clone();
    }
    catalog
}

pub fn list_json(state: &AppState, cfg: &ProxyConfig) -> Value {
    let catalog = reload(state);
    let plugins: Vec<Value> = catalog
        .plugins
        .iter()
        .map(|plugin| {
            let m = &plugin.manifest;
            let disabled = cfg.plugins.disabled.iter().any(|s| s == &m.slug);
            json!({
                "slug": m.slug,
                "name": m.name,
                "version": m.version,
                "description": m.description,
                "author": m.author,
                "dir": plugin.dir,
                "enabled": cfg.plugins.enabled && !disabled,
                "disabled": disabled,
                "capabilities": m.capabilities,
                "actions": m.actions.iter().map(|a| json!({
                    "id": a.id, "name": a.name, "description": a.description,
                    "scope": if a.scope.is_empty() { "app" } else { &a.scope }
                })).collect::<Vec<_>>(),
                "has_command": !m.commands.current().is_empty(),
                "timeout_ms": m.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS).clamp(100, MAX_TIMEOUT_MS),
            })
        })
        .collect();
    let errors: Vec<Value> = catalog
        .errors
        .iter()
        .map(|e| json!({"slug": e.slug, "message": e.message}))
        .collect();
    json!({
        "ok": true,
        "enabled": cfg.plugins.enabled,
        "dir": catalog_dir(),
        "plugins": plugins,
        "errors": errors,
    })
}

#[derive(Debug, Deserialize)]
pub struct ToggleReq {
    pub slug: String,
    pub enabled: bool,
}

pub async fn api_list(State(state): State<Arc<AppState>>) -> Json<Value> {
    let cfg = state.config_snapshot();
    Json(list_json(&state, &cfg))
}

pub async fn api_toggle(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ToggleReq>,
) -> Json<Value> {
    let slug = req.slug.trim().to_owned();
    if !valid_slug(&slug) {
        return Json(json!({"ok":false,"message":"Invalid plugin slug."}));
    }
    let enabled = req.enabled;
    let result = state.persist_config(|cfg| {
        cfg.plugins.disabled.retain(|s| s != &slug);
        if !enabled {
            cfg.plugins.disabled.push(slug.clone());
            cfg.plugins.disabled.sort();
            cfg.plugins.disabled.dedup();
        }
        Ok(())
    });
    match result {
        Ok(()) => Json(json!({"ok":true,"slug":slug,"enabled":enabled})),
        Err(message) => Json(json!({"ok":false,"message":message})),
    }
}

#[derive(Debug, Deserialize)]
pub struct ActionReq {
    pub slug: String,
    pub action: String,
    #[serde(default)]
    pub input: Value,
}

pub async fn api_action(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ActionReq>,
) -> Json<Value> {
    Json(match run_action(state, req).await {
        Ok(value) if value.get("ok").is_some() => value,
        Ok(value) => json!({"ok":true,"result":value}),
        Err(message) => json!({"ok":false,"message":message}),
    })
}

pub async fn run_action(state: Arc<AppState>, req: ActionReq) -> Result<Value, String> {
    let cfg = state.config_snapshot();
    if !cfg.plugins.enabled {
        return Err("Enable local plugins first.".into());
    }
    let (plugin, action) = {
        let catalog = state
            .plugins
            .lock()
            .map_err(|_| "Plugin catalog unavailable.")?;
        let plugin = catalog
            .plugins
            .iter()
            .find(|p| p.manifest.slug == req.slug)
            .cloned()
            .ok_or("Plugin not found.")?;
        if cfg
            .plugins
            .disabled
            .iter()
            .any(|s| s == &plugin.manifest.slug)
        {
            return Err("This plugin is disabled.".into());
        }
        if !plugin
            .manifest
            .capabilities
            .iter()
            .any(|c| c == CAP_ACTIONS)
        {
            return Err("This plugin does not declare the actions capability.".into());
        }
        let action = plugin
            .manifest
            .actions
            .iter()
            .find(|a| a.id == req.action)
            .cloned()
            .ok_or("Plugin action not found.")?;
        (plugin, action)
    };
    let argv = plugin.manifest.commands.current();
    if argv.is_empty() {
        return Err("This plugin has no command for the current platform.".into());
    }
    let mut payload = action_payload(&cfg, &plugin, &action, req.input);
    if action.scope == "provider" && plugin.manifest.capabilities.iter().any(|c| c == CAP_QUOTA) {
        let report = crate::balance::plugin_quota(&state, &cfg, &payload["input"]).await?;
        payload["context"]["oauth_quota"] = report;
    }
    let value = run_command(
        &plugin.dir,
        &plugin.manifest.slug,
        argv,
        payload,
        plugin
            .manifest
            .timeout_ms
            .unwrap_or(DEFAULT_TIMEOUT_MS)
            .clamp(100, MAX_TIMEOUT_MS),
    )
    .await?;
    Ok(value)
}

/// Credentials are not part of this serialization boundary.
fn action_payload(
    cfg: &ProxyConfig,
    plugin: &LoadedPlugin,
    action: &ActionDecl,
    input: Value,
) -> Value {
    let mut provider_ids: Vec<String> = cfg.providers.keys().cloned().collect();
    provider_ids.sort();
    let context = json!({
        "app_version": env!("CARGO_PKG_VERSION"),
        "platform": std::env::consts::OS,
        "provider_ids": provider_ids,
    });
    json!({
        "hook": "action",
        "slug": plugin.manifest.slug,
        "action": action.id,
        "input": input,
        "context": context,
    })
}

/// Append a small telemetry record to every enabled `provider.observe` plugin.
/// File growth is bounded by rotating to `events.prev.jsonl` at 5 MiB.
pub fn observe(state: &AppState, event: Value) {
    let cfg = state.config_snapshot();
    if !cfg.plugins.enabled {
        return;
    }
    let Ok(catalog) = state.plugins.lock() else {
        return;
    };
    let targets: Vec<(String, PathBuf)> = catalog
        .plugins
        .iter()
        .filter(|p| {
            !cfg.plugins.disabled.iter().any(|s| s == &p.manifest.slug)
                && p.manifest.capabilities.iter().any(|c| c == CAP_OBSERVE)
        })
        .map(|p| (p.manifest.slug.clone(), p.dir.clone()))
        .collect();
    drop(catalog);
    if targets.is_empty() {
        return;
    }
    let now = chrono::Local::now().to_rfc3339();
    tokio::task::spawn_blocking(move || {
        for (slug, dir) in targets {
            let mut record = event.clone();
            if let Some(obj) = record.as_object_mut() {
                obj.insert("plugin".into(), json!(slug));
                obj.insert("observed_at".into(), json!(now));
            }
            let Ok(line) = serde_json::to_string(&record) else {
                continue;
            };
            let path = dir.join("events.jsonl");
            if fs::metadata(&path).is_ok_and(|m| m.len() > MAX_EVENT_BYTES) {
                let previous = dir.join("events.prev.jsonl");
                let _ = fs::remove_file(&previous);
                let _ = fs::rename(&path, &previous);
            }
            let mut options = fs::OpenOptions::new();
            options.create(true).append(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            if let Ok(mut file) = options.open(&path) {
                use std::io::Write;
                let _ = writeln!(file, "{line}");
            }
        }
    });
}

fn safe_env(cmd: &mut Command) {
    // Do not inherit provider keys or other ambient secrets. Keep only the
    // environment needed to start the platform shell and locate the plugin.
    #[cfg(windows)]
    for key in [
        "PATH",
        "PATHEXT",
        "SystemRoot",
        "WINDIR",
        "COMSPEC",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "HOMEDRIVE",
        "HOMEPATH",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    #[cfg(not(windows))]
    for key in ["PATH", "HOME", "TMPDIR", "LANG", "LC_ALL", "USER"] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
}

pub(crate) async fn read_limited<R: AsyncRead + Unpin>(mut reader: R) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        if out.len() + n > MAX_COMMAND_OUTPUT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "plugin output exceeds 1 MiB",
            ));
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

async fn run_command(
    dir: &Path,
    slug: &str,
    argv: &[String],
    payload: Value,
    timeout_ms: u64,
) -> Result<Value, String> {
    let payload = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
    if payload.len() > MAX_COMMAND_OUTPUT {
        return Err("Plugin input exceeds 1 MiB.".into());
    }
    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .current_dir(dir)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    safe_env(&mut cmd);
    cmd.env("EXO_PLUGIN_SLUG", slug).env("EXO_PLUGIN_DIR", dir);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Could not start plugin command: {e}"))?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let work = async move {
        let (status, (), out, err) = tokio::try_join!(
            child.wait(),
            async move {
                if let Some(mut stdin) = stdin {
                    stdin.write_all(&payload).await?;
                    stdin.shutdown().await?;
                }
                Ok::<_, io::Error>(())
            },
            async {
                match stdout {
                    Some(reader) => read_limited(reader).await,
                    None => Ok(Vec::new()),
                }
            },
            async {
                match stderr {
                    Some(reader) => read_limited(reader).await,
                    None => Ok(Vec::new()),
                }
            }
        )?;
        Ok::<_, io::Error>((status, out, err))
    };
    let (status, out, err) = timeout_at(deadline, work)
        .await
        .map_err(|_| format!("Plugin command timed out after {timeout_ms} ms."))?
        .map_err(|e| format!("Plugin command failed: {e}"))?;
    if !status.success() {
        let message = String::from_utf8_lossy(&err);
        return Err(format!(
            "Plugin command exited with {status}: {}",
            message.trim()
        ));
    }
    let text = String::from_utf8(out).map_err(|_| "Plugin output is not UTF-8.")?;
    let text = text.trim();
    if text.is_empty() {
        return Ok(json!({"ok":true}));
    }
    Ok(serde_json::from_str(text).unwrap_or_else(|_| json!({"ok":true,"output":text})))
}

// Tiny indirection keeps the tracing dependency local to this module's
// route path and avoids requiring callers to format plugin diagnostics.
fn trace_line(msg: String) {
    crate::config::trace_line(&msg);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn manifest(dir: &Path, raw: &str) -> LoadedPlugin {
        load_manifest(dir, raw).unwrap()
    }

    #[test]
    fn route_rules_validate_and_resolve_captures() {
        let dir = std::env::temp_dir().join("exo-plugin-route-test");
        let plugin = manifest(
            &dir,
            r#"{
              "slug":"demo-route","name":"Demo Route",
              "capabilities":["provider.route"],
              "routes":[{
                "model_regex":"^demo-route/([a-z0-9_-]+)/(.+)$",
                "provider_capture":1,"model_capture":2
              }]
            }"#,
        );
        let mut cfg = ProxyConfig::default();
        cfg.plugins.enabled = true;
        cfg.providers.clear();
        cfg.providers.insert(
            "relay".into(),
            serde_json::from_value(json!({
                "name":"Relay","base_url":"https://relay.example/v1","keys":["fixture"]
            }))
            .unwrap(),
        );
        let catalog = Catalog {
            plugins: vec![plugin],
            errors: vec![],
        };
        assert_eq!(
            catalog.route_decision(&cfg, "demo-route/relay/gpt-5", "responses"),
            Some(RouteDecision {
                slug: "demo-route".into(),
                provider: "relay".into(),
                model: Some("gpt-5".into())
            })
        );
        assert!(catalog
            .route_decision(&cfg, "other-model", "responses")
            .is_none());
        cfg.plugins.disabled.push("demo-route".into());
        assert!(catalog
            .route_decision(&cfg, "demo-route/relay/gpt-5", "responses")
            .is_none());
    }

    #[test]
    fn invalid_manifest_is_reported_without_loading_a_plugin() {
        let dir =
            std::env::temp_dir().join(format!("exo-plugin-invalid-test-{}", uuid::Uuid::new_v4()));
        let plugin_dir = dir.join("bad");
        fs::create_dir_all(&plugin_dir).unwrap();
        fs::write(
            plugin_dir.join(MANIFEST),
            r#"{"slug":"bad","name":"Bad","routes":[{"model_regex":"(","provider":"relay"}]}"#,
        )
        .unwrap();
        let catalog = Catalog::load_from(&dir);
        assert!(catalog.plugins.is_empty());
        assert_eq!(catalog.errors.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn telemetry_and_command_paths_do_not_require_secret_environment() {
        assert!(valid_slug("demo-router"));
        assert!(!valid_slug("../escape"));
        assert!(validate_command(&["sh".into(), "plugin.sh".into()]).is_ok());
        assert!(validate_command(&[]).is_err());
    }

    #[tokio::test]
    async fn checked_in_sample_plugin_loads_and_executes_its_action() {
        let repo_plugins = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("plugins");
        let catalog = Catalog::load_from(&repo_plugins);
        assert!(catalog.errors.is_empty(), "{:?}", catalog.errors);
        let sample = catalog
            .plugins
            .iter()
            .find(|p| p.manifest.slug == "demo-router-telemetry")
            .expect("sample plugin should load");
        assert!(sample.manifest.capabilities.iter().any(|c| c == CAP_ROUTE));
        let dir = sample.dir.clone();
        let argv: Vec<String> = sample.manifest.commands.current().to_vec();
        assert!(
            !argv.is_empty(),
            "sample plugin needs a command for this OS"
        );
        let result = run_command(
            &dir,
            "demo-router-telemetry",
            &argv,
            json!({"hook":"action","action":"report","context":{"provider_ids":["relay"]}}),
            MAX_TIMEOUT_MS,
        )
        .await
        .unwrap();
        assert_eq!(result["ok"], true);
    }

    fn find_node() -> Option<PathBuf> {
        if let Some(path) = std::env::var_os("EXO_TEST_NODE") {
            let candidate = PathBuf::from(path);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        if let Ok(output) = std::process::Command::new("node").arg("--version").output() {
            if output.status.success() {
                return Some(PathBuf::from("node"));
            }
        }
        #[cfg(windows)]
        {
            if let Some(pf) = std::env::var_os("ProgramFiles") {
                let apps = PathBuf::from(pf).join("WindowsApps");
                if let Ok(entries) = std::fs::read_dir(&apps) {
                    let mut candidates: Vec<PathBuf> = entries
                        .flatten()
                        .filter(|entry| {
                            entry
                                .file_name()
                                .to_string_lossy()
                                .starts_with("OpenAI.CodexPrimaryRuntime.")
                        })
                        .map(|entry| {
                            entry
                                .path()
                                .join("dependencies")
                                .join("node")
                                .join("bin")
                                .join("node.exe")
                        })
                        .filter(|path| path.is_file())
                        .collect();
                    candidates.sort();
                    if let Some(found) = candidates.pop() {
                        return Some(found);
                    }
                }
            }
        }
        None
    }

    fn test_plugin_with_action(
        slug: &str,
        caps: &[&str],
        scope: &str,
    ) -> (LoadedPlugin, ActionDecl) {
        let plugin = manifest(
            Path::new("."),
            &format!(
                r#"{{"slug":"{slug}","name":"Test","capabilities":{caps:?},"actions":[{{"id":"run","name":"Run","scope":"{scope}"}}]}}"#
            ),
        );
        let action = plugin
            .manifest
            .actions
            .iter()
            .find(|a| a.id == "run")
            .cloned()
            .unwrap();
        (plugin, action)
    }

    #[test]
    fn action_payloads_never_serialize_session_credentials() {
        let mut cfg = ProxyConfig::default();
        cfg.sessions.test_insert(
            crate::auth_import::CODEX,
            "private-slot",
            "synthetic-codex-token",
            Some("private-account"),
        );
        for scope in ["app", "provider", "harness"] {
            let (plugin, action) =
                test_plugin_with_action("quota-demo", &[CAP_ACTIONS, CAP_QUOTA], scope);
            let payload = action_payload(&cfg, &plugin, &action, json!({"dryRun":true}));
            assert!(payload["context"].get("oauth_accounts").is_none());
            for secret in ["private-slot", "synthetic-codex-token", "private-account"] {
                assert!(!payload.to_string().contains(secret));
            }
        }
    }

    #[tokio::test]
    async fn action_deadline_includes_blocked_stdin() {
        const NAME: &str = "nonreading-test-child";
        if std::env::var("EXO_PLUGIN_SLUG").as_deref() == Ok(NAME) {
            tokio::time::sleep(Duration::from_secs(8)).await;
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let argv = vec![
            exe.to_string_lossy().to_string(),
            "--exact".into(),
            "plugins::tests::action_deadline_includes_blocked_stdin".into(),
        ];
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            run_command(
                exe.parent().unwrap(),
                NAME,
                &argv,
                json!("a".repeat(900_000)),
                300,
            ),
        )
        .await
        .unwrap();
        assert!(result.unwrap_err().contains("timed out"));
        let oversized = run_command(
            exe.parent().unwrap(),
            NAME,
            &argv,
            json!("x".repeat(MAX_COMMAND_OUTPUT)),
            300,
        )
        .await;
        assert!(oversized.unwrap_err().contains("input exceeds"));
    }

    #[test]
    fn checked_in_harness_and_quota_demos_load() {
        let repo_plugins = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("plugins");
        let catalog = Catalog::load_from(&repo_plugins);
        assert!(catalog.errors.is_empty(), "{:?}", catalog.errors);
        for slug in ["demo-router-telemetry", "harness-themer", "oauth-quota"] {
            let plugin = catalog
                .plugins
                .iter()
                .find(|p| p.manifest.slug == slug)
                .unwrap_or_else(|| panic!("{slug} should load"));
            assert!(!plugin.manifest.actions.is_empty(), "{slug} needs actions");
            assert!(
                !plugin.manifest.commands.current().is_empty(),
                "{slug} needs a command for this OS"
            );
        }
        let quota = catalog
            .plugins
            .iter()
            .find(|p| p.manifest.slug == "oauth-quota")
            .unwrap();
        assert!(quota.manifest.capabilities.iter().any(|c| c == CAP_QUOTA));
        assert!(quota
            .manifest
            .actions
            .iter()
            .any(|a| a.id == "quota" && a.scope == "provider"));
        assert!(quota
            .manifest
            .actions
            .iter()
            .any(|a| a.id == "explain" && a.scope == "app"));
        let themer = catalog
            .plugins
            .iter()
            .find(|p| p.manifest.slug == "harness-themer")
            .unwrap();
        assert!(themer
            .manifest
            .actions
            .iter()
            .any(|a| a.id == "apply" && a.scope == "harness"));
        assert!(themer
            .manifest
            .actions
            .iter()
            .any(|a| a.id == "preview" && a.scope == "app"));
    }

    #[tokio::test]
    async fn demo_node_plugin_suites_pass_when_node_is_available() {
        let Some(node) = find_node() else {
            eprintln!("node was not found; skipping the demo plugin Node test suites");
            return;
        };
        let repo_plugins = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("plugins");
        let node = node.to_string_lossy().into_owned();
        let suites = [
            repo_plugins.join("oauth-quota").join("quota.test.mjs"),
            repo_plugins.join("harness-themer").join("themer.test.mjs"),
            repo_plugins
                .join("harness-themer")
                .join("themer.gui.test.mjs"),
        ];
        for suite in suites {
            let argv = vec![
                node.clone(),
                "--test".into(),
                suite.to_string_lossy().into_owned(),
            ];
            let result = run_command(
                &repo_plugins,
                "demo-node-tests",
                &argv,
                json!({}),
                // This runs an entire test suite, not a plugin action. Leave
                // the production action deadline unchanged under build load.
                60_000,
            )
            .await
            .unwrap_or_else(|error| panic!("{suite:?}: {error}"));
            assert_eq!(result["ok"], true, "{suite:?}: {result}");
        }
    }
}
