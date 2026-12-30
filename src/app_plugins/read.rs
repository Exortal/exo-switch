//! Turns what each app prints about its plugins into one form.

use serde::Serialize;
use serde_json::Value;
use std::path::Path;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Plugin {
    /// What the app's own command takes.
    pub id: String,
    pub name: String,
    pub version: String,
    pub about: String,
    pub market: String,
    pub on: bool,
    /// Belongs to one project, so Exo only shows it.
    pub project: bool,
    /// Can be removed and updated. Built-in ones can only be switched.
    pub removable: bool,
    pub installable: bool,
    /// Its ID in the other list, when that is different.
    pub also: String,
}

#[derive(Debug, Default, PartialEq)]
pub struct Lists {
    pub installed: Vec<Plugin>,
    pub available: Vec<Plugin>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Market {
    pub name: String,
    pub source: String,
    pub removable: bool,
}

/// Claude Code's name for the plugins that come with it.
const BUILT_IN: &str = "builtin";

pub fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().trim().to_string()
}

fn first(value: &Value, keys: &[&str]) -> String {
    keys.iter()
        .map(|k| text(value, k))
        .find(|t| !t.is_empty())
        .unwrap_or_default()
}

pub fn or(text: String, other: impl FnOnce() -> String) -> String {
    if text.is_empty() {
        other()
    } else {
        text
    }
}

fn items<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    let list = if key.is_empty() { value } else { &value[key] };
    list.as_array().map_or(&[], Vec::as_slice)
}

/// `(title, description)` from the plugin's own file.
fn manifest(dir: &str, folders: &[&str]) -> (String, String) {
    let read = |folder: &&str| {
        let text = std::fs::read_to_string(Path::new(dir).join(folder).join("plugin.json")).ok()?;
        serde_json::from_str::<Value>(&text).ok()
    };
    if dir.is_empty() {
        return Default::default();
    }
    let found = folders.iter().find_map(read).unwrap_or_default();
    let face = &found["interface"];
    (
        or(text(face, "displayName"), || text(&found, "displayName")),
        or(text(face, "shortDescription"), || {
            text(&found, "description")
        }),
    )
}

/// `name@market`, as Claude Code, Codex and MCode write it.
fn with_market(item: &Value, id: String) -> Plugin {
    let (name, market) = id.rsplit_once('@').unwrap_or((&id, ""));
    Plugin {
        name: or(first(item, &["displayName", "name"]), || name.to_string()),
        market: or(text(item, "marketplaceName"), || market.to_string()),
        version: text(item, "version"),
        about: first(item, &["description", "summary"]),
        on: item["enabled"].as_bool().unwrap_or(false),
        removable: true,
        installable: text(item, "installPolicy") != "NOT_AVAILABLE",
        id,
        ..Default::default()
    }
}

fn collect(list: &[Value], read: impl Fn(&Value) -> Plugin) -> Vec<Plugin> {
    list.iter().map(read).filter(|p| !p.id.is_empty()).collect()
}

pub fn claude(value: &Value) -> Lists {
    let available = collect(items(value, "available"), |i| {
        with_market(i, text(i, "pluginId"))
    });
    let list = if value.is_array() {
        items(value, "")
    } else {
        items(value, "installed")
    };
    let installed = collect(list, |item| {
        let plugin = with_market(item, first(item, &["id", "pluginId"]));
        let (title, about) = manifest(&text(item, "installPath"), &[".claude-plugin"]);
        let listed = available
            .iter()
            .find(|a| a.id == plugin.id)
            .map(|a| a.about.clone());
        let mine = matches!(text(item, "scope").as_str(), "" | "user");
        Plugin {
            name: or(title, || plugin.name.clone()),
            about: or(or(about, || plugin.about.clone()), || {
                listed.unwrap_or_default()
            }),
            project: !mine,
            removable: mine && plugin.market != BUILT_IN,
            ..plugin
        }
    });
    Lists {
        installed,
        available,
    }
}

pub fn codex(value: &Value) -> Lists {
    let read = |item: &Value| {
        let plugin = with_market(item, text(item, "pluginId"));
        let source = &item["source"];
        let dir = if source["source"] == "local" {
            text(source, "path")
        } else {
            String::new()
        };
        let (title, about) = manifest(&dir, &[".codex-plugin"]);
        Plugin {
            name: or(title, || plugin.name.clone()),
            about: or(plugin.about.clone(), || about),
            ..plugin
        }
    };
    let available = items(value, "available")
        .iter()
        .filter(|i| i["installed"] != true)
        .cloned()
        .collect::<Vec<_>>();
    Lists {
        installed: collect(items(value, "installed"), read),
        available: collect(&available, read),
    }
}

pub fn mcode(value: &Value) -> Lists {
    let read = |item: &Value| with_market(item, text(item, "pluginId"));
    let available = items(value, "available")
        .iter()
        .filter(|i| i["installed"] != true)
        .cloned()
        .collect::<Vec<_>>();
    Lists {
        installed: collect(items(value, "installed"), read),
        available: collect(&available, read),
    }
}

/// Grok keeps the switches in its settings, as names or as `scope/hash/name`.
fn grok_is_on(settings: &str, name: &str) -> bool {
    let doc: toml::Table = settings.parse().unwrap_or_default();
    let listed = |key: &str| {
        let list = doc
            .get("plugins")
            .and_then(|p| p.get(key))
            .and_then(toml::Value::as_array);
        list.is_some_and(|l| {
            l.iter()
                .filter_map(toml::Value::as_str)
                .any(|i| i.rsplit('/').next() == Some(name))
        })
    };
    !listed("disabled") || listed("enabled")
}

pub fn grok(value: &Value, settings: &str) -> Lists {
    let read = |item: &Value| {
        let (id, here) = (text(item, "name"), text(item, "status") == "installed");
        let dir = if here {
            text(item, "path")
        } else {
            String::new()
        };
        let (title, about) = manifest(&dir, &[".grok-plugin", ".claude-plugin", ""]);
        Plugin {
            name: or(title, || id.clone()),
            version: text(item, "version"),
            market: text(item, "marketplace"),
            about: or(text(item, "description"), || about),
            on: here && grok_is_on(settings, &id),
            removable: true,
            installable: true,
            id,
            ..Default::default()
        }
    };
    let (here, there): (Vec<Value>, Vec<Value>) = items(value, "")
        .iter()
        .cloned()
        .partition(|i| text(i, "status") == "installed");
    Lists {
        installed: collect(&here, read),
        available: collect(&there, read),
    }
}

pub fn openclaw(value: &Value) -> Vec<Plugin> {
    collect(items(value, "plugins"), |item| Plugin {
        id: text(item, "id"),
        name: first(item, &["name", "id"]),
        version: text(item, "version"),
        about: text(item, "description"),
        on: item["enabled"].as_bool().unwrap_or(false),
        removable: text(item, "origin") == "global",
        installable: true,
        ..Default::default()
    })
}

/// The catalog has package names. Once installed, only the part after the `/` is left.
pub fn openclaw_catalog(value: &Value) -> Vec<Plugin> {
    collect(items(value, "entries"), |item| {
        let id = text(item, "id");
        Plugin {
            name: first(item, &["label", "id"]),
            version: text(item, "version"),
            market: "clawhub".into(),
            also: id.rsplit('/').next().unwrap_or_default().to_string(),
            removable: true,
            installable: true,
            id,
            ..Default::default()
        }
    })
}

pub fn markets(app: &str, value: &Value, settings: &str) -> Vec<Market> {
    let doc: toml::Table = settings.parse().unwrap_or_default();
    let list = if app == "codex" {
        items(value, "marketplaces")
    } else {
        items(value, "")
    };
    let read = |item: &Value| {
        let name = text(item, "name");
        // Codex's built-in ones aren't in its settings and can't be removed.
        let own = doc.get("marketplaces").and_then(|m| m.get(&name));
        let in_settings = own
            .and_then(|m| m.get("source"))
            .and_then(toml::Value::as_str)
            .unwrap_or_default();
        let source = match app {
            "codex" => in_settings.trim_start_matches(r"\\?\").to_string(),
            "grok" => or(
                first(&item["source"], &["url", "repo", "git", "path"]),
                || text(item, "source"),
            ),
            _ => first(item, &["repo", "url", "path", "source"]),
        };
        Market {
            name,
            source,
            removable: app != "codex" || own.is_some(),
        }
    };
    list.iter()
        .map(read)
        .filter(|m| !m.name.is_empty())
        .collect()
}

/// Whether an update changed anything, from what the app prints.
pub fn updated(app: &str, out: &str) -> bool {
    let low = out.to_ascii_lowercase();
    match app {
        "pi" => out.lines().any(|l| l.trim_start().starts_with("Updating ")),
        "openclaw" => !["skipping", "up to date", "already"]
            .iter()
            .any(|w| low.contains(w)),
        "grok" => {
            let steps: Vec<(&str, &str)> = out
                .lines()
                .filter_map(|l| {
                    l.trim()
                        .strip_suffix(')')?
                        .rsplit_once('(')?
                        .1
                        .split_once(" -> ")
                })
                .collect();
            if steps.is_empty() {
                !(low.contains("up to date") || low.contains("no update"))
            } else {
                steps.iter().any(|(from, to)| from.trim() != to.trim())
            }
        }
        _ => true,
    }
}
