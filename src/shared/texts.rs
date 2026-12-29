//! Standing instructions for the apps (CLAUDE.md, AGENTS.md, GEMINI.md): written
//! once in Exo and switched on where they are wanted. An app reads one at a time.

use super::{app_dir, app_name, need_installed, toggled, Shown, Store, APPS};
use crate::app_settings::merge::Format;
use crate::app_settings::Draft;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;

/// MCode ignores anything longer.
const MCODE_BYTES: usize = 32 * 1024;
const MAX_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Instructions {
    pub id: String,
    pub name: String,
    pub text: String,
    #[serde(default)]
    pub apps: Vec<String>,
}

pub fn file(app: &str) -> PathBuf {
    app_dir(app).join(match app {
        "claude" => "CLAUDE.md",
        "gemini" => "GEMINI.md",
        _ => "AGENTS.md",
    })
}

/// CC Switch keeps the rules of ECC between these lines in the same files.
const BLOCK_START: &str = "<!-- BEGIN CC-SWITCH ECC MANAGED -->";
const BLOCK_END: &str = "<!-- END CC-SWITCH ECC MANAGED -->";

/// Splits a file into its own text and the block that belongs to CC Switch.
fn split(text: &str) -> (String, &str) {
    let start = text.find(BLOCK_START);
    let block = start.and_then(|start| {
        let end = start + text[start..].find(BLOCK_END)? + BLOCK_END.len();
        Some((start, end))
    });
    let Some((start, end)) = block else {
        return (text.to_string(), "");
    };
    let (before, after) = (text[..start].trim_end(), text[end..].trim_start());
    let gap = if before.is_empty() || after.is_empty() {
        ""
    } else {
        "\n\n"
    };
    (format!("{before}{gap}{after}"), &text[start..end])
}

/// Whether the app has text of the user's own, and the block that belongs to CC Switch.
pub(super) fn parts(draft: &mut Draft, app: &str) -> Result<(bool, String), String> {
    let text = draft.read(&file(app), Format::Text)?.unwrap_or_default();
    let (own, block) = split(&text);
    Ok((
        !own.trim_start_matches('\u{feff}').trim().is_empty(),
        block.to_string(),
    ))
}

fn same(a: &str, b: &str) -> bool {
    let clean = |t: &str| {
        t.trim_start_matches('\u{feff}')
            .replace("\r\n", "\n")
            .trim()
            .to_string()
    };
    clean(a) == clean(b)
}

/// The text in the app's file, if there is any, without CC Switch's block.
fn live(draft: &mut Draft, app: &str) -> Result<Option<String>, String> {
    let text = draft.read(&file(app), Format::Text)?;
    Ok(text
        .map(|t| split(&t).0)
        .filter(|t| !t.trim_start_matches('\u{feff}').trim().is_empty()))
}

fn position(store: &Store, id: &str) -> Result<usize, String> {
    let found = store.instructions.iter().position(|i| i.id == id);
    found.ok_or_else(|| "These instructions aren't there any more.".to_string())
}

fn active(store: &Store, app: &str) -> Option<usize> {
    store
        .instructions
        .iter()
        .position(|i| i.apps.iter().any(|a| a == app))
}

fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn free_name(store: &Store, wanted: String) -> String {
    let taken = |name: &str| store.instructions.iter().any(|i| i.name == name);
    let numbered = (2..).map(|n| format!("{wanted} {n}"));
    std::iter::once(wanted.clone())
        .chain(numbered)
        .find(|n| !taken(n))
        .unwrap_or(wanted)
}

/// Keeps a text that is about to be replaced and that Exo doesn't have yet.
fn keep(store: &mut Store, app: &str, text: Option<String>) -> Result<(), String> {
    let Some(text) = text.filter(|t| !store.instructions.iter().any(|i| same(&i.text, t))) else {
        return Ok(());
    };
    let name = free_name(store, format!("From {}", app_name(app)?));
    store.instructions.push(Instructions {
        id: new_id(),
        name,
        text,
        apps: Vec::new(),
    });
    Ok(())
}

fn put(draft: &mut Draft, app: &str, text: &str) -> Result<(), String> {
    let name = need_installed(app)?;
    let now = draft.read(&file(app), Format::Text)?.unwrap_or_default();
    let block = split(&now).1;
    let gap = if block.is_empty() { "" } else { "\n\n" };
    let text = format!("{}{gap}{block}\n", text.trim_end());
    if app == "mcode" && text.len() > MCODE_BYTES {
        return Err(format!(
            "{name} only reads instructions up to 32 KB. These are longer."
        ));
    }
    draft.set(&file(app), Format::Text, Some(text))
}

/// Takes the text out of an app again, unless someone changed it there.
fn take_out(draft: &mut Draft, app: &str, text: &str) -> Result<(), String> {
    if live(draft, app)?.is_some_and(|now| same(&now, text)) {
        let all = draft.read(&file(app), Format::Text)?.unwrap_or_default();
        let block = split(&all).1;
        if !block.is_empty() {
            return draft.set(&file(app), Format::Text, Some(format!("{block}\n")));
        }
        // Where the file is a link, what it points at may belong to something else.
        let is_link = std::fs::symlink_metadata(file(app)).is_ok_and(|m| m.is_symlink());
        draft.set(&file(app), Format::Text, is_link.then(String::new))?;
    }
    Ok(())
}

pub fn save(draft: &mut Draft, id: Option<&str>, name: &str, text: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() || text.trim().is_empty() {
        return Err("Instructions need a name and a text.".to_string());
    }
    if text.len() > MAX_BYTES {
        return Err("These instructions are too long. 1 MB is the most.".to_string());
    }
    let mut store = Store::load(draft)?;
    let Some(id) = id else {
        let (id, name, text) = (new_id(), name.to_string(), text.to_string());
        let message = format!("Added the instructions {name}");
        store.instructions.push(Instructions {
            id,
            name,
            text,
            apps: Vec::new(),
        });
        store.save(draft)?;
        return Ok(message);
    };
    let at = position(&store, id)?;
    let old = store.instructions[at].clone();
    store.instructions[at] = Instructions {
        name: name.to_string(),
        text: text.to_string(),
        ..old.clone()
    };
    if !same(&old.text, text) {
        for app in &old.apps {
            let now = live(draft, app)?.filter(|now| !same(now, &old.text));
            keep(&mut store, app, now)?;
            put(draft, app, text)?;
        }
    }
    store.save(draft)?;
    Ok(format!("Changed the instructions {name}"))
}

pub fn toggle(draft: &mut Draft, id: &str, app: &str, on: bool) -> Result<String, String> {
    let app_name = app_name(app)?;
    let mut store = Store::load(draft)?;
    let at = position(&store, id)?;
    let (name, text) = (
        store.instructions[at].name.clone(),
        store.instructions[at].text.clone(),
    );
    if on {
        let now = live(draft, app)?;
        keep(&mut store, app, now)?;
        put(draft, app, &text)?;
        if let Some(other) = active(&store, app).filter(|i| *i != at) {
            store.instructions[other].apps = toggled(&store.instructions[other].apps, app, false);
        }
    } else if store.instructions[at].apps.iter().any(|a| a == app) {
        take_out(draft, app, &text)?;
    }
    store.instructions[at].apps = toggled(&store.instructions[at].apps, app, on);
    store.save(draft)?;
    Ok(format!(
        "Switched the instructions {name} {} for {app_name}",
        if on { "on" } else { "off" }
    ))
}

pub fn delete(draft: &mut Draft, id: &str) -> Result<String, String> {
    let mut store = Store::load(draft)?;
    let gone = store.instructions.remove(position(&store, id)?);
    for app in &gone.apps {
        take_out(draft, app, &gone.text)?;
    }
    store.save(draft)?;
    Ok(format!("Removed the instructions {}", gone.name))
}

/// Takes over what an app reads now. Its file stays as it is.
pub fn copy(draft: &mut Draft, app: &str) -> Result<String, String> {
    let app_name = app_name(app)?;
    let mut store = Store::load(draft)?;
    let text = live(draft, app)?.ok_or_else(|| format!("{app_name} has no instructions yet."))?;
    if text.len() > MAX_BYTES {
        return Err("These instructions are too long. 1 MB is the most.".to_string());
    }
    if let Some(other) = active(&store, app) {
        store.instructions[other].apps = toggled(&store.instructions[other].apps, app, false);
    }
    let known = store.instructions.iter().position(|i| same(&i.text, &text));
    let at = known.unwrap_or_else(|| {
        let name = free_name(&store, format!("From {app_name}"));
        store.instructions.push(Instructions {
            id: new_id(),
            name,
            text,
            apps: Vec::new(),
        });
        store.instructions.len() - 1
    });
    store.instructions[at].apps = toggled(&store.instructions[at].apps, app, true);
    store.save(draft)?;
    Ok(format!("Added {app_name}'s instructions"))
}

/// `ours` is the text Exo put there, if any.
pub(super) fn state(draft: &mut Draft, app: &str, ours: Option<&str>) -> Shown {
    match (live(draft, app), ours) {
        (Err(_), _) => Shown::Unknown,
        (Ok(None), None) => Shown::Off,
        (Ok(None), Some(_)) => Shown::Missing,
        (Ok(Some(_)), None) => Shown::Own,
        (Ok(Some(now)), Some(text)) if same(&now, text) => Shown::On,
        _ => Shown::Changed,
    }
}

pub fn list(draft: &mut Draft, store: &Store) -> Value {
    let mut states = std::collections::BTreeMap::new();
    let mut waiting = Vec::new();
    for (app, _) in APPS {
        let ours = active(store, app).map(|i| store.instructions[i].text.as_str());
        let state = state(draft, app, ours);
        if matches!(state, Shown::Own | Shown::Changed) {
            waiting.push(*app);
        }
        states.insert(*app, state);
    }
    json!({ "instructions": store.instructions, "states": states, "waiting": waiting })
}
