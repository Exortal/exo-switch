//! MCP servers, instructions and skills that are kept once in Exo and shared with
//! any of the apps. The user's own entries in each app stay as they are.

mod api;
mod archive;
mod bulk;
mod finder;
#[cfg(test)]
mod finder_tests;
mod native;
mod places;
mod rules;
mod scan;
#[cfg(test)]
mod scan_tests;
mod servers;
mod skills;
mod spec;
#[cfg(test)]
mod tests;
mod texts;

pub use api::{change, change_finder, list, list_finder, list_rules, list_skills, scan_computer};
pub(crate) use skills::text_of as skill_text;

use crate::app_settings::merge::Format;
use crate::app_settings::{problem, Draft};
use crate::config::{
    claude_settings_path, codex_config_path, data_dir, dsh_home_dir, home_dir, opencode_config_path,
};
use crate::harnesses as h;
use crate::usage_sync::files::env_or;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// `(id, name)`, in the order the page shows them.
pub const APPS: &[(&str, &str)] = &[
    ("codex", "Codex"),
    ("claude", "Claude Code"),
    ("gemini", "Gemini CLI"),
    ("opencode", "OpenCode"),
    ("deepseek", "DeepSeek Harness"),
    ("pi", "Pi"),
    ("omp", "Oh My Pi"),
    ("kimi", "Kimi Code"),
    ("grok", "Grok Build"),
    ("mcode", "MCode"),
];

/// Checks an app's ID and returns its name.
fn app_name(app: &str) -> Result<&'static str, String> {
    let found = APPS.iter().find(|(id, _)| *id == app);
    found
        .map(|(_, name)| *name)
        .ok_or_else(|| format!("Unknown app '{app}'."))
}

/// The folder an app keeps its own files in.
pub fn app_dir(app: &str) -> PathBuf {
    let parent = |file: PathBuf| file.parent().map_or_else(PathBuf::new, Path::to_path_buf);
    match app {
        "codex" => parent(codex_config_path()),
        "claude" => env_or("CLAUDE_CONFIG_DIR", parent(claude_settings_path())),
        "gemini" => home_dir().join(".gemini"),
        "opencode" => parent(opencode_config_path()),
        "deepseek" => dsh_home_dir(),
        "pi" => h::pi_agent_dir(),
        "omp" => h::omp_agent_dir(),
        "kimi" => env_or("KIMI_CODE_HOME", parent(h::kimi_config_path())),
        "grok" => parent(h::grok_config_path()),
        _ => parent(h::mcode_config_path()),
    }
}

fn is_installed(app: &str) -> bool {
    app_dir(app).is_dir()
}

/// Exo never creates files for an app that isn't there.
fn need_installed(app: &str) -> Result<&'static str, String> {
    let name = app_name(app)?;
    if is_installed(app) {
        return Ok(name);
    }
    Err(format!(
        "{name} isn't set up on this computer. Start it once, then try again."
    ))
}

/// How something shared looks in one app right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Shown {
    On,
    Off,
    /// Shared, but someone changed the app's copy.
    Changed,
    /// Shared, but someone took it out of the app.
    Missing,
    /// The app has its own with this name, which Exo leaves alone.
    Own,
    /// The app's file can't be read.
    Unknown,
}

/// What Exo keeps itself, in `shared.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Store {
    servers: Vec<servers::Server>,
    instructions: Vec<texts::Instructions>,
}

fn store_path() -> PathBuf {
    data_dir().join("shared.json")
}

impl Store {
    fn load(draft: &mut Draft) -> Result<Self, String> {
        let text = draft.read(&store_path(), Format::Json)?.unwrap_or_default();
        if text.trim().is_empty() {
            return Ok(Self::default());
        }
        serde_json::from_str(&text).map_err(|e| problem(&store_path(), &e.to_string()))
    }

    fn save(&self, draft: &mut Draft) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        draft.set(&store_path(), Format::Json, Some(format!("{text}\n")))
    }
}

fn toggled(apps: &[String], app: &str, on: bool) -> Vec<String> {
    // Always in the same order, however they were clicked.
    let wanted = |id: &str| {
        if id == app {
            on
        } else {
            apps.iter().any(|a| a == id)
        }
    };
    APPS.iter()
        .filter(|(id, _)| wanted(id))
        .map(|(id, _)| id.to_string())
        .collect()
}
