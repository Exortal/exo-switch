//! Each app's own way to write down an MCP server. Learned from CC Switch
//! (see THIRD_PARTY_NOTICES.md).

use super::spec::Spec;
use super::{app_dir, app_name, need_installed, Shown};
use crate::app_settings::merge::{parse_json, parse_toml, write_json, Format};
use crate::app_settings::{problem, Draft};
use crate::config::{claude_settings_path, codex_config_path, opencode_config_path};
use crate::harnesses::grok_config_path;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use toml_edit::{Item, Table, TableLike};

/// Everything that says how to reach a server. The rest of an entry, such as a
/// time limit, is the user's and stays.
const CONNECTION: &[&str] = &[
    "type",
    "transport",
    "command",
    "args",
    "env",
    "environment",
    "cwd",
    "url",
    "httpUrl",
    "headers",
    "http_headers",
];
/// Servers that Codex adds and updates by itself.
const CODEX_OWN: &[&str] = &["node_repl", "computer-use"];
const DEEPSEEK_CLIENT: &str = "@deepseek-ai/dsh-mcp-client";

/// The files with the app's servers. Only DeepSeek Harness has more than one.
pub(super) fn files(app: &str) -> Vec<PathBuf> {
    let one = match app {
        "codex" => codex_config_path(),
        "grok" => grok_config_path(),
        "opencode" => opencode_config_path(),
        "gemini" => app_dir(app).join("settings.json"),
        // Next to ~/.claude, unless the folder was moved.
        "claude" => {
            let dir = app_dir(app);
            let usual = Some(dir.as_path()) == claude_settings_path().parent();
            if usual {
                dir.with_file_name(".claude.json")
            } else {
                dir.join(".claude.json")
            }
        }
        "deepseek" => return crate::wiring::dsh_patch_targets(),
        _ => app_dir(app).join("mcp.json"),
    };
    vec![one]
}

fn format(app: &str) -> Format {
    match app {
        "codex" | "grok" => Format::Toml,
        "deepseek" => Format::Yaml,
        _ => Format::Json,
    }
}

fn section(app: &str) -> &'static str {
    match app {
        "codex" | "grok" => "mcp_servers",
        "opencode" => "mcp",
        _ => "mcpServers",
    }
}

/// Is there anything in this server that the app can't do?
pub fn check(app: &str, name: &str, spec: &Spec) -> Result<(), String> {
    let app_name = app_name(app)?;
    if matches!(spec, Spec::Sse { .. }) && matches!(app, "codex" | "pi" | "deepseek") {
        return Err(format!(
            "{app_name} doesn't support SSE servers. Use the server's HTTP address."
        ));
    }
    if matches!(spec, Spec::Stdio { cwd: Some(_), .. }) && app == "opencode" {
        return Err(format!(
            "{app_name} can't start a server in a chosen folder. Leave the folder empty."
        ));
    }
    if app == "codex" && CODEX_OWN.contains(&name) {
        return Err(format!(
            "Codex uses the name {name} for a server of its own. Choose another name."
        ));
    }
    Ok(())
}

/// Windows can't start these without its command line, and Claude Code says so.
const SCRIPTS: &[&str] = &["npx", "npm", "yarn", "pnpm"];

pub(super) fn wrap(command: &str, args: &[String], windows: bool) -> (String, Vec<String>) {
    let name = command.to_ascii_lowercase();
    if !windows || !SCRIPTS.contains(&name.trim_end_matches(".cmd")) {
        return (command.to_string(), args.to_vec());
    }
    let first = ["/c".to_string(), command.to_string()];
    (
        "cmd".to_string(),
        first.into_iter().chain(args.iter().cloned()).collect(),
    )
}

fn unwrap(spec: Spec) -> Spec {
    match spec {
        Spec::Stdio {
            command,
            args,
            env,
            cwd,
        } if command.eq_ignore_ascii_case("cmd")
            && args.len() > 1
            && args[0].eq_ignore_ascii_case("/c")
            && wrap(&args[1], &[], true).0 == "cmd" =>
        {
            Spec::Stdio {
                command: args[1].clone(),
                args: args[2..].to_vec(),
                env,
                cwd,
            }
        }
        other => other,
    }
}

/// The connection as this app writes it.
fn entry(app: &str, spec: &Spec) -> Map<String, Value> {
    let mut out = Map::new();
    let mut put = |key: &str, value: Value| {
        let empty = value.as_array().is_some_and(Vec::is_empty)
            || value.as_object().is_some_and(Map::is_empty);
        if !empty {
            out.insert(key.to_string(), value);
        }
    };
    // Apps that want to be told; the others see it from `command` or `url`.
    let says_type = matches!(app, "claude" | "mcode" | "pi" | "omp");
    match spec {
        Spec::Stdio {
            command, args, env, ..
        } if app == "opencode" => {
            put("type", json!("local"));
            let all: Vec<&String> = std::iter::once(command).chain(args).collect();
            put("command", json!(all));
            put("environment", json!(env));
        }
        Spec::Stdio {
            command,
            args,
            env,
            cwd,
        } => {
            let (command, args) = wrap(command, args, cfg!(windows) && app == "claude");
            if says_type {
                put("type", json!("stdio"));
            }
            put("command", json!(command));
            put("args", json!(args));
            put("env", json!(env));
            if let Some(cwd) = cwd {
                put("cwd", json!(cwd));
            }
        }
        Spec::Http { url, headers } | Spec::Sse { url, headers } => {
            let sse = matches!(spec, Spec::Sse { .. });
            let kind = if sse { "sse" } else { "http" };
            match app {
                "opencode" => put("type", json!("remote")),
                "kimi" if sse => put("transport", json!(kind)),
                _ if says_type => put("type", json!(kind)),
                _ => {}
            }
            put(
                if app == "gemini" && !sse {
                    "httpUrl"
                } else {
                    "url"
                },
                json!(url),
            );
            put(
                if app == "codex" {
                    "http_headers"
                } else {
                    "headers"
                },
                json!(headers),
            );
        }
    }
    out
}

fn parse(app: &str, entry: &Map<String, Value>) -> Option<Spec> {
    let mut plain = entry.clone();
    let mut rename = |from: &str, to: &str| {
        if let Some(value) = plain.shift_remove(from) {
            plain.insert(to.to_string(), value);
        }
    };
    match app {
        "codex" | "grok" => rename("http_headers", "headers"),
        "opencode" => rename("environment", "env"),
        "gemini" if entry.contains_key("httpUrl") => {
            rename("httpUrl", "url");
            plain.shift_remove("type");
        }
        "gemini" if entry.contains_key("url") => {
            plain.entry("type").or_insert_with(|| json!("sse"));
        }
        _ => {}
    }
    if let Some(Value::Array(words)) = plain.get("command").cloned() {
        plain.insert("command".to_string(), words.first()?.clone());
        plain.insert("args".to_string(), words[1..].to_vec().into());
    }
    let spec = Spec::parse(&plain)?;
    Some(if app == "claude" { unwrap(spec) } else { spec })
}

/// The server as it reads after a round trip through the app's file.
pub fn as_seen(app: &str, spec: &Spec) -> Spec {
    match spec {
        // These two find out by themselves which kind a web server is.
        Spec::Sse { url, headers } if matches!(app, "opencode" | "grok") => Spec::Http {
            url: url.clone(),
            headers: headers.clone(),
        },
        other => other.clone(),
    }
}

/// Does the app's entry reach the same server?
fn same(app: &str, native: &Map<String, Value>, spec: &Spec) -> bool {
    parse(app, native) == Some(as_seen(app, spec))
}

fn is_enabled(entry: &Map<String, Value>) -> bool {
    entry.get("enabled") != Some(&json!(false)) && entry.get("disabled") != Some(&json!(true))
}

type Entries = Map<String, Value>;

fn object(doc: &Map<String, Value>, key: &str, file: &Path) -> Result<Entries, String> {
    match doc.get(key) {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::Object(map)) => Ok(map.clone()),
        Some(_) => Err(problem(file, &format!("\"{key}\" isn't a list of servers"))),
    }
}

/// All servers in one file, in the app's own form.
fn entries(draft: &mut Draft, app: &str, file: &Path) -> Result<Entries, String> {
    let text = draft.read(file, format(app))?.unwrap_or_default();
    match format(app) {
        Format::Toml => {
            let doc = parse_toml(&text).map_err(|why| problem(file, &why))?;
            let doc: Value = toml::from_str::<toml::Table>(&doc.to_string())
                .map_err(|e| problem(file, e.message()))
                .and_then(|t| serde_json::to_value(t).map_err(|e| problem(file, &e.to_string())))?;
            object(doc.as_object().unwrap_or(&Map::new()), section(app), file)
        }
        Format::Yaml => Ok(deepseek_entries(&text)),
        _ => object(
            &parse_json(&text).map_err(|why| problem(file, &why))?,
            section(app),
            file,
        ),
    }
}

/// Every server in an app that Exo could share: its name and how to reach it.
pub fn found(draft: &mut Draft, app: &str) -> Result<Vec<(String, Spec)>, String> {
    let mut out: Vec<(String, Spec)> = Vec::new();
    for file in files(app) {
        for (name, entry) in entries(draft, app, &file)? {
            let Some(entry) = entry.as_object().filter(|e| is_enabled(e)) else {
                continue;
            };
            let skip = app == "codex" && CODEX_OWN.contains(&name.as_str());
            if let Some(spec) = parse(app, entry).filter(|_| !skip) {
                if !out.iter().any(|(n, _)| *n == name) {
                    out.push((name, spec));
                }
            }
        }
    }
    Ok(out)
}

/// How a server that is switched on (or not) for this app looks in its files.
pub fn shown(draft: &mut Draft, app: &str, name: &str, spec: &Spec, on: bool) -> Shown {
    let mut all = Vec::new();
    for file in files(app) {
        let Ok(entries) = entries(draft, app, &file) else {
            return Shown::Unknown;
        };
        let state = match entries.get(name).and_then(Value::as_object) {
            None => Shown::Missing,
            Some(entry) if same(app, entry, spec) && is_enabled(entry) => Shown::On,
            Some(_) => Shown::Changed,
        };
        all.push(state);
    }
    let any = |state: Shown| all.contains(&state);
    match on {
        true if any(Shown::Changed) => Shown::Changed,
        true if any(Shown::Missing) => Shown::Missing,
        true => Shown::On,
        false if any(Shown::Changed) || any(Shown::On) => Shown::Own,
        false => Shown::Off,
    }
}

/// Puts a server into an app, replaces it, or takes it out. `old` is the name of
/// the entry that Exo wrote before; any other entry with the new name is the
/// user's and must stay.
pub fn write(
    draft: &mut Draft,
    app: &str,
    old: Option<&str>,
    new: Option<(&str, &Spec)>,
) -> Result<(), String> {
    let app_name = if new.is_some() {
        need_installed(app)?
    } else {
        app_name(app)?
    };
    for file in files(app) {
        let entries = entries(draft, app, &file)?;
        if let Some((name, spec)) = new.filter(|(name, _)| old != Some(*name)) {
            let theirs = entries.get(name).and_then(Value::as_object);
            if theirs.is_some_and(|entry| !same(app, entry, spec)) {
                return Err(format!(
                    "Nothing was changed. {app_name} already has its own server called {name}. Choose another name, or remove that one first."
                ));
            }
        }
        if new.is_none() && old.is_none_or(|name| !entries.contains_key(name)) {
            continue;
        }
        // Settings the app or the user added to the entry move along with it.
        let base = [old, new.map(|(name, _)| name)]
            .into_iter()
            .flatten()
            .find_map(|n| entries.get(n));
        let next = new.map(|(name, spec)| {
            let mut next = base.and_then(Value::as_object).cloned().unwrap_or_default();
            next.retain(|key, _| !CONNECTION.contains(&key.as_str()));
            let mut out = entry(app, spec);
            out.extend(next);
            let switch = matches!(app, "opencode" | "kimi" | "mcode" | "omp");
            if switch || out.contains_key("enabled") {
                out.insert("enabled".to_string(), json!(true));
            }
            out.shift_remove("disabled");
            (name, out)
        });
        write_file(draft, app, &file, old, next)?;
    }
    Ok(())
}

fn write_file(
    draft: &mut Draft,
    app: &str,
    file: &Path,
    old: Option<&str>,
    new: Option<(&str, Map<String, Value>)>,
) -> Result<(), String> {
    let text = draft.read(file, format(app))?.unwrap_or_default();
    let text = match format(app) {
        Format::Toml => toml_text(app, &text, old, new).map_err(|why| problem(file, &why))?,
        Format::Yaml => deepseek_text(&text, old, new).map_err(|why| problem(file, &why))?,
        _ => {
            let mut doc = parse_json(&text).map_err(|why| problem(file, &why))?;
            let mut all = object(&doc, section(app), file)?;
            let names: Vec<&str> = [old, new.as_ref().map(|(n, _)| *n)]
                .into_iter()
                .flatten()
                .collect();
            if app == "omp" {
                for key in ["disabledServers", "enabledServers"] {
                    if let Some(Value::Array(list)) = doc.get_mut(key) {
                        list.retain(|v| !v.as_str().is_some_and(|n| names.contains(&n)));
                    }
                }
            }
            if let Some(old) = old.filter(|old| new.as_ref().is_none_or(|(name, _)| name != old)) {
                all.shift_remove(old);
            }
            if let Some((name, entry)) = new {
                all.insert(name.to_string(), entry.into());
            }
            doc.insert(section(app).to_string(), all.into());
            write_json(&doc)
        }
    };
    draft.set(file, format(app), Some(text))
}

fn toml_text(
    app: &str,
    text: &str,
    old: Option<&str>,
    new: Option<(&str, Map<String, Value>)>,
) -> Result<String, String> {
    let mut doc = parse_toml(text)?;
    let section = section(app);
    if !doc.contains_key(section) {
        let mut empty = Table::new();
        // No line of its own above the servers.
        empty.set_implicit(true);
        doc.insert(section, Item::Table(empty));
    }
    let not_a_table = || format!("\"{section}\" isn't a list of servers");
    let all = doc
        .get_mut(section)
        .and_then(Item::as_table_like_mut)
        .ok_or_else(not_a_table)?;
    let mut entry = old
        .or(new.as_ref().map(|(n, _)| *n))
        .and_then(|n| all.get(n).cloned());
    if let Some(old) = old.filter(|old| new.as_ref().is_none_or(|(name, _)| name != old)) {
        all.remove(old);
    }
    if let Some((name, values)) = new {
        // Edits the entry that is there, so its comments stay.
        let mut item = entry
            .take()
            .filter(Item::is_table_like)
            .unwrap_or_else(toml_edit::table);
        if let Some(table) = item.as_table_like_mut() {
            CONNECTION
                .iter()
                .filter(|key| !values.contains_key(**key))
                .for_each(|key| {
                    table.remove(key);
                });
            let changed = CONNECTION.iter().chain(&["enabled", "disabled"]);
            for (key, value) in changed.filter_map(|key| Some((*key, values.get(*key)?))) {
                put_toml(table, key, value);
            }
            if !values.contains_key("disabled") {
                table.remove("disabled");
            }
        }
        all.insert(name, item);
    }
    Ok(doc.to_string())
}

fn put_toml(table: &mut dyn TableLike, key: &str, value: &Value) {
    let new = match value {
        Value::Bool(b) => toml_edit::value(*b),
        Value::Array(list) => {
            let texts = list.iter().filter_map(Value::as_str);
            toml_edit::value(texts.collect::<toml_edit::Array>())
        }
        Value::Object(map) => {
            let pairs = map
                .iter()
                .filter_map(|(k, v)| Some((k.as_str(), v.as_str()?)));
            toml_edit::value(pairs.collect::<toml_edit::InlineTable>())
        }
        other => toml_edit::value(other.as_str().unwrap_or_default()),
    };
    table.insert(key, new);
}

/// Exo's line for one server. JSON is YAML too, and one line per server is easy to
/// find again without rewriting the rest of the file.
fn deepseek_line(name: &str, entry: &Map<String, Value>) -> String {
    let mut config = entry.clone();
    let transport = if entry.contains_key("url") {
        "streamable-http"
    } else {
        "stdio"
    };
    config.insert("serverName".to_string(), json!(name));
    config.insert("transport".to_string(), json!(transport));
    let plugin =
        json!({ "id": format!("exo-mcp-{name}"), "name": DEEPSEEK_CLIENT, "config": config });
    format!("- {}", json!({ "insert": [plugin] }))
}

fn deepseek_own(line: &str) -> Option<(String, Value)> {
    let patch: Value = serde_json::from_str(line.strip_prefix("- ")?).ok()?;
    let plugin = &patch["insert"][0];
    plugin["id"]
        .as_str()
        .filter(|id| id.starts_with("exo-mcp-"))?;
    let mut config = plugin["config"].as_object()?.clone();
    config.shift_remove("transport");
    let name = config.shift_remove("serverName")?.as_str()?.to_string();
    Some((name, config.into()))
}

/// Exo's own entries, and the names of the user's (with nothing else known).
fn deepseek_entries(text: &str) -> Entries {
    let mut out: Entries = text.lines().filter_map(deepseek_own).collect();
    for line in text.lines().filter(|line| deepseek_own(line).is_none()) {
        if let Some((_, name)) = line.split_once("serverName:") {
            let name = name.trim().trim_matches(['"', '\'']);
            out.insert(name.to_string(), json!({}));
        }
    }
    out
}

fn deepseek_text(
    text: &str,
    old: Option<&str>,
    new: Option<(&str, Map<String, Value>)>,
) -> Result<String, String> {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let first = text
        .lines()
        .find(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'));
    if first.is_some_and(|l| !l.starts_with("- ")) {
        return Err("it isn't a list of plugins".to_string());
    }
    let names = [old, new.as_ref().map(|(n, _)| *n)];
    let ours =
        |line: &str| deepseek_own(line).is_some_and(|(n, _)| names.contains(&Some(n.as_str())));
    let mut lines: Vec<String> = text
        .lines()
        .filter(|line| !ours(line))
        .map(str::to_string)
        .collect();
    if let Some((name, entry)) = new {
        lines.push(deepseek_line(name, &entry));
    }
    Ok(if lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", lines.join("\n"))
    })
}
