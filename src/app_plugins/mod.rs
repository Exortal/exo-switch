//! The plugins of each app. An app keeps its own plugins in its own way, which
//! changes between versions, so Exo asks the app's command-line program for
//! everything, as CC Switch does. Exo only writes a file itself to switch a plugin
//! in Codex or Pi, which have no command for it, and that can be undone.

mod cli;
pub(crate) use cli::CommandScope;
mod pi;
mod read;
#[cfg(test)]
mod tests;

use crate::app_settings::merge::{parse_json, parse_toml, write_json, Format};
use crate::app_settings::{change as change_files, SHARED};
use crate::config::codex_config_path;
use crate::harnesses as h;
use crate::shared::app_dir;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use cli::{LIST, NETWORK, QUICK};
use read::{Lists, Plugin};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;

#[derive(Debug, PartialEq)]
pub struct App {
    pub id: &'static str,
    pub name: &'static str,
    pub command: &'static str,
    /// Plugins come from sources the user can add.
    markets: bool,
    updates: bool,
}

const fn app(id: &'static str, name: &'static str, markets: bool, updates: bool) -> App {
    App {
        id,
        name,
        command: id,
        markets,
        updates,
    }
}

const APPS: [App; 6] = [
    app("claude", "Claude Code", true, true),
    app("codex", "Codex", true, true),
    app("grok", "Grok Build", true, true),
    app("mcode", "MCode", false, false),
    app("openclaw", "OpenClaw", false, true),
    app("pi", "Pi", false, true),
];

impl App {
    fn get(id: &str) -> Result<&'static App, String> {
        APPS.iter()
            .find(|a| a.id == id)
            .ok_or_else(|| format!("Exo can't manage plugins for '{id}'."))
    }

    fn dir(&self) -> PathBuf {
        match self.id {
            "openclaw" => h::openclaw_config_path()
                .parent()
                .map(PathBuf::from)
                .unwrap_or_default(),
            id => app_dir(id),
        }
    }

    fn settings(&self) -> PathBuf {
        match self.id {
            "codex" => codex_config_path(),
            "grok" => h::grok_config_path(),
            _ => self.dir().join("settings.json"),
        }
    }

    fn settings_text(&self) -> String {
        std::fs::read_to_string(self.settings()).unwrap_or_default()
    }
}

fn is_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphanumeric())
        && text.len() <= 200
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn is_package(text: &str) -> bool {
    match text.strip_prefix('@') {
        Some(rest) => rest
            .split_once('/')
            .is_some_and(|(scope, name)| is_name(scope) && is_name(name)),
        None => is_name(text),
    }
}

/// Nothing that a command could take for an option, or a terminal for something else.
fn is_source(text: &str) -> bool {
    let ok = |c: char| c.is_alphanumeric() || "-_./:@#~+\\ ".contains(c);
    if text.is_empty()
        || text.len() > 512
        || text.starts_with(['-', ' '])
        || text.ends_with(' ')
        || !text.chars().all(ok)
        || text.starts_with("//")
        || text.starts_with(r"\\")
        || text.split_whitespace().any(|word| word.starts_with('-'))
    {
        return false;
    }
    if text.contains("://") {
        let remote = text.strip_prefix("git:").unwrap_or(text);
        return !remote.contains(' ')
            && reqwest::Url::parse(remote).is_ok_and(|url| {
                matches!(url.scheme(), "https" | "git+https" | "ssh" | "git+ssh")
                    && url.host_str().is_some()
                    && (url.username().is_empty()
                        || (matches!(url.scheme(), "ssh" | "git+ssh") && url.username() == "git"))
                    && url.password().is_none()
            });
    }
    // Local folders with spaces remain a single argument. Pi also accepts
    // npm: and git: coordinates; neither is an arbitrary URI scheme.
    if let Some((prefix, rest)) = text.split_once(':') {
        return !rest.is_empty()
            && !rest.starts_with('-')
            && (matches!(prefix, "npm" | "git")
                || prefix.starts_with("git@")
                || (prefix.len() == 1
                    && prefix.as_bytes()[0].is_ascii_alphabetic()
                    && rest.starts_with(['/', '\\'])));
    }
    !text.contains(' ') || text.contains(['/', '\\'])
}

fn check_id(app: &App, id: &str) -> Result<(), String> {
    let ok = match app.id {
        "claude" | "codex" | "mcode" => id
            .split_once('@')
            .is_some_and(|(n, m)| is_name(n) && is_name(m)),
        "grok" => is_name(id),
        "openclaw" => is_package(id),
        // `pi update self` would update Pi.
        _ => is_source(id) && !matches!(id, "pi" | "self"),
    };
    ok.then_some(())
        .ok_or_else(|| format!("Invalid plugin ID for {}.", app.name))
}

#[derive(Debug, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Action {
    Install { id: String },
    Remove { id: String },
    Switch { id: String, on: bool },
    Update { id: String },
    AddMarket { source: String },
    RemoveMarket { name: String },
    Refresh,
}

async fn lists(app: &App, with_catalog: bool) -> Result<Lists, String> {
    let args: &[&str] = if with_catalog {
        &["plugin", "list", "--available", "--json"]
    } else {
        &["plugin", "list", "--json"]
    };
    let value = cli::json(app, args, LIST).await?;
    Ok(match app.id {
        "claude" => read::claude(&value),
        "codex" => read::codex(&value),
        "mcode" => read::mcode(&value),
        _ => read::grok(&value, &app.settings_text()),
    })
}

async fn installed(app: &App) -> Result<Vec<Plugin>, String> {
    match app.id {
        "openclaw" => Ok(read::openclaw(
            &cli::json(app, &["plugins", "list", "--json"], LIST).await?,
        )),
        "pi" => {
            let output = cli::run(app, &["list"], LIST).await?;
            if !output.ok {
                return Err(cli::detail(&output));
            }
            let settings = parse_json(&app.settings_text()).unwrap_or_default();
            Ok(pi::installed(
                pi::parse_list(&output.out)?,
                &Value::Object(settings),
            ))
        }
        _ => Ok(lists(app, false).await?.installed),
    }
}

async fn catalog(app: &App) -> Result<Vec<Plugin>, String> {
    match app.id {
        "openclaw" => {
            let value =
                cli::json(app, &["plugins", "marketplace", "entries", "--json"], LIST).await?;
            Ok(read::openclaw_catalog(&value))
        }
        "pi" => pi::catalog().await,
        _ => {
            // Installed ones too, so they show up again after they are removed.
            let Lists {
                installed,
                mut available,
            } = lists(app, true).await?;
            let missing: Vec<Plugin> = installed
                .into_iter()
                .filter(|i| i.removable && !available.iter().any(|a| a.id == i.id))
                .collect();
            available.extend(missing);
            Ok(available)
        }
    }
}

async fn markets(app: &App) -> Result<Vec<read::Market>, String> {
    if !app.markets {
        return Ok(Vec::new());
    }
    let value = cli::json(app, &["plugin", "marketplace", "list", "--json"], LIST).await?;
    Ok(read::markets(app.id, &value, &app.settings_text()))
}

/// Runs a command that changes something. Returns what it printed.
async fn act(app: &App, args: &[&str], limit: std::time::Duration) -> Result<String, String> {
    let output = cli::run(app, args, limit).await?;
    let answer = if app.id == "claude" {
        cli::json_in(&output.out).unwrap_or_default()
    } else {
        Value::Null
    };
    if answer["shownCommand"].is_object() {
        return Err(format!(
            "This plugin runs a command on your computer to install itself, and Claude Code wants you to agree to it first. Run this in a terminal: claude {}",
            args.iter().filter(|a| **a != "--json").copied().collect::<Vec<_>>().join(" ")
        ));
    }
    if answer["outcome"] == "failed" {
        return Err(read::or(read::text(&answer, "message"), || {
            cli::detail(&output)
        }));
    }
    if output.ok {
        Ok(output.out)
    } else {
        Err(cli::detail(&output))
    }
}

async fn install(app: &App, id: &str) -> Result<String, String> {
    let from_hub = format!("clawhub:{id}");
    let args: &[&str] = match app.id {
        "claude" => &["plugin", "install", id, "--scope", "user", "--json"],
        "grok" => &["plugin", "install", id, "--trust"],
        "openclaw" => &["plugins", "install", &from_hub, "--accept-capabilities"],
        "pi" => &["install", id],
        _ => &["plugin", "add", id, "--json"],
    };
    act(app, args, NETWORK)
        .await
        .map(|_| format!("Installed {id} in {}", app.name))
}

async fn remove(app: &App, id: &str) -> Result<String, String> {
    let args: &[&str] = match app.id {
        "claude" => &[
            "plugin",
            "uninstall",
            id,
            "--scope",
            "user",
            "--keep-data",
            "--json",
        ],
        "grok" => &["plugin", "uninstall", id, "--confirm"],
        "openclaw" => &["plugins", "uninstall", id, "--force"],
        "pi" => &["remove", id],
        _ => &["plugin", "remove", id, "--json"],
    };
    act(app, args, NETWORK)
        .await
        .map(|_| format!("Removed {id} from {}", app.name))
}

/// Codex and Pi only have a line in their settings for this.
fn switch_in_file(app: &App, id: &str, on: bool) -> Result<String, String> {
    let path = app.settings();
    let wrong = |why: String| {
        format!(
            "{} can't be read: {why}. Nothing was changed.",
            path.display()
        )
    };
    change_files(SHARED, |draft| {
        if app.id == "codex" {
            let mut doc =
                parse_toml(&draft.read(&path, Format::Toml)?.unwrap_or_default()).map_err(wrong)?;
            let plugins = doc.entry("plugins").or_insert_with(toml_edit::table);
            let plugins = plugins
                .as_table_like_mut()
                .ok_or_else(|| wrong("\"plugins\" isn't a table".into()))?;
            let plugin = plugins.entry(id).or_insert_with(toml_edit::table);
            let plugin = plugin
                .as_table_like_mut()
                .ok_or_else(|| wrong(format!("\"{id}\" isn't a table")))?;
            plugin.insert("enabled", toml_edit::value(on));
            draft.set(&path, Format::Toml, Some(doc.to_string()))?;
        } else {
            let mut doc =
                parse_json(&draft.read(&path, Format::Json)?.unwrap_or_default()).map_err(wrong)?;
            if pi::switch(&mut doc, id, on)? {
                draft.set(&path, Format::Json, Some(write_json(&doc)))?;
            }
        }
        Ok(switched(app, id, on))
    })
}

fn switched(app: &App, id: &str, on: bool) -> String {
    format!(
        "Switched the plugin {id} {} in {}",
        if on { "on" } else { "off" },
        app.name
    )
}

async fn switch(app: &'static App, id: &str, on: bool) -> Result<String, String> {
    let word = if on { "enable" } else { "disable" };
    let args: &[&str] = match app.id {
        "codex" | "pi" => {
            let id = id.to_string();
            let done = tokio::task::spawn_blocking(move || switch_in_file(app, &id, on)).await;
            return done.unwrap_or_else(|_| Err("Something went wrong in Exo.".to_string()));
        }
        "claude" => &["plugin", word, id, "--scope", "user", "--json"],
        "mcode" => &["plugin", word, id, "--json"],
        "openclaw" => &["plugins", word, id],
        _ => &["plugin", word, id],
    };
    act(app, args, QUICK).await.map(|_| switched(app, id, on))
}

/// What Codex's settings say about a plugin or marketplace.
fn codex_setting(group: &str, name: &str, key: &str) -> Option<toml::Value> {
    let doc: toml::Table = App::get("codex").ok()?.settings_text().parse().ok()?;
    doc.get(group)?.get(name)?.get(key).cloned()
}

async fn update(app: &'static App, id: &str) -> Result<String, String> {
    if !app.updates {
        return Err(format!("{} has no command to update a plugin.", app.name));
    }
    let changed = match app.id {
        "claude" => {
            let out = act(
                app,
                &["plugin", "update", id, "--scope", "user", "--json"],
                NETWORK,
            )
            .await?;
            cli::json_in(&out).unwrap_or_default()["updateOutcome"] != "up_to_date"
        }
        "codex" => {
            let market = id.rsplit('@').next().unwrap_or_default();
            if codex_setting("marketplaces", market, "source_type")
                .is_some_and(|t| t.as_str() == Some("git"))
            {
                act(
                    app,
                    &["plugin", "marketplace", "upgrade", market, "--json"],
                    NETWORK,
                )
                .await?;
            }
            // Adding it again gets the new version, but also switches it on.
            let was_off =
                codex_setting("plugins", id, "enabled") == Some(toml::Value::Boolean(false));
            act(app, &["plugin", "add", id, "--json"], NETWORK).await?;
            if was_off {
                switch(app, id, false).await?;
            }
            true
        }
        "openclaw" => read::updated(
            app.id,
            &act(app, &["plugins", "update", id], NETWORK).await?,
        ),
        "pi" => read::updated(app.id, &act(app, &["update", id], NETWORK).await?),
        _ => read::updated(app.id, &act(app, &["plugin", "update", id], NETWORK).await?),
    };
    Ok(if changed {
        format!("Updated {id} in {}", app.name)
    } else {
        format!("{id} is up to date.")
    })
}

async fn refresh(app: &App) -> Result<String, String> {
    let mut problems = Vec::new();
    match app.id {
        "claude" | "grok" => {
            for market in markets(app).await? {
                if !is_name(&market.name) {
                    problems.push("Skipped a marketplace with an invalid name.".into());
                    continue;
                }
                let named = ["plugin", "marketplace", "update", &market.name, "--json"];
                let args = if app.id == "claude" {
                    &named[..]
                } else {
                    &named[..4]
                };
                if let Err(why) = act(app, args, NETWORK).await {
                    problems.push(format!("{}: {why}", market.name));
                }
            }
        }
        "codex" => drop(
            act(
                app,
                &["plugin", "marketplace", "upgrade", "--json"],
                NETWORK,
            )
            .await?,
        ),
        "openclaw" => drop(
            act(
                app,
                &["plugins", "marketplace", "refresh", "--json"],
                NETWORK,
            )
            .await?,
        ),
        _ => {}
    }
    if problems.is_empty() {
        Ok(format!("{}'s list of plugins is up to date", app.name))
    } else {
        Err(problems.join("\n"))
    }
}

async fn market(app: &App, verb: &str, what: &str) -> Result<(), String> {
    if !app.markets {
        return Err(format!("{} has no marketplaces to choose.", app.name));
    }
    let args = ["plugin", "marketplace", verb, what, "--json"];
    // Grok's command doesn't know --json here.
    act(
        app,
        if app.id == "grok" { &args[..4] } else { &args },
        NETWORK,
    )
    .await
    .map(|_| ())
}

async fn perform(app: &'static App, action: Action) -> Result<String, String> {
    // One change at a time: two could overwrite each other's settings.
    static BUSY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    if let Action::Install { id }
    | Action::Remove { id }
    | Action::Switch { id, .. }
    | Action::Update { id } = &action
    {
        check_id(app, id)?;
    }
    let _guard = BUSY.lock().await;
    match action {
        Action::Install { id } => install(app, &id).await,
        Action::Remove { id } => remove(app, &id).await,
        Action::Switch { id, on } => switch(app, &id, on).await,
        Action::Update { id } => update(app, &id).await,
        Action::AddMarket { source } => {
            let source = source.trim_matches(' ');
            if !is_source(source) {
                return Err("Write the marketplace as owner/name, a link, or a folder.".to_string());
            }
            market(app, "add", source)
                .await
                .map(|()| format!("Added {source} to {}", app.name))
        }
        Action::RemoveMarket { name } => {
            if !is_name(&name) {
                return Err(format!("\"{name}\" isn't a marketplace."));
            }
            market(app, "remove", &name)
                .await
                .map(|()| format!("Removed {name} from {}", app.name))
        }
        Action::Refresh => refresh(app).await,
    }
}

fn overview() -> Value {
    let row = |a: &App| {
        json!({ "id": a.id, "name": a.name, "markets": a.markets, "updates": a.updates,
            "ready": cli::find(a).is_some() && a.dir().is_dir() })
    };
    json!({ "ok": true, "apps": APPS.iter().map(row).collect::<Vec<_>>() })
}

#[derive(Deserialize)]
pub struct Ask {
    #[serde(default)]
    app: String,
    #[serde(default)]
    catalog: bool,
}

async fn answer_list(ask: Ask) -> Result<Value, String> {
    if ask.app.is_empty() {
        return Ok(overview());
    }
    let app = App::get(&ask.app)?;
    if ask.catalog {
        return Ok(json!({ "ok": true, "plugins": catalog(app).await? }));
    }
    let (plugins, markets) = tokio::join!(installed(app), markets(app));
    // Without its marketplaces the list is still useful.
    let (markets, problem) = markets.map_or_else(|why| (Vec::new(), Some(why)), |m| (m, None));
    Ok(json!({ "ok": true, "plugins": plugins?, "markets": markets, "problem": problem }))
}

fn respond(result: Result<Value, String>) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(why) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "message": why })),
        )
            .into_response(),
    }
}

pub async fn list(Json(ask): Json<Ask>) -> Response {
    respond(answer_list(ask).await)
}

#[derive(Deserialize)]
pub struct Order {
    app: String,
    #[serde(flatten)]
    action: Action,
}

pub async fn change(Json(order): Json<Order>) -> Response {
    // Its own task: closing the page must not stop an install halfway.
    let done =
        tokio::spawn(async move { perform(App::get(&order.app)?, order.action).await }).await;
    let done = done.unwrap_or_else(|_| Err("Something went wrong in Exo.".to_string()));
    respond(done.map(|message| json!({ "ok": true, "message": message })))
}
