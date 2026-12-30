//! Where skills, MCP servers and plugins can be on this computer, besides the usual
//! folders of the apps. Everything here is only read.

use super::app_dir;
use crate::app_settings::merge::{parse_json, parse_toml};
use crate::cc_compat::cc_switch_dir;
use crate::config::{home_dir, opencode_config_path};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const MOST_PROJECTS: usize = 300;

/// `(name, folder below the home folder)` of other programs that use skills.
const SKILL_FOLDERS: &[(&str, &str)] = &[
    ("Shared agent skills", ".agents/skills"),
    ("Shared agent skills", ".config/agents/skills"),
    ("Cursor", ".cursor/skills"),
    ("GitHub Copilot", ".copilot/skills"),
    ("Windsurf", ".codeium/windsurf/skills"),
    ("Antigravity", ".gemini/antigravity/skills"),
    ("Qwen Code", ".qwen/skills"),
    ("OpenClaw", ".openclaw/skills"),
    ("Hermes", ".hermes/skills"),
    ("Hermes", "AppData/Local/hermes/skills"),
    ("Factory", ".factory/skills"),
    ("Trae", ".trae/skills"),
    ("Kiro", ".kiro/skills"),
    ("Continue", ".continue/skills"),
    ("Roo Code", ".roo/skills"),
    ("Goose", ".config/goose/skills"),
    ("Amp", ".config/amp/skills"),
];

/// `(name, file below the home folder, key)` of other programs that use MCP servers.
const SERVER_FILES: &[(&str, &str, &str)] = &[
    ("Cursor", ".cursor/mcp.json", "mcpServers"),
    (
        "Windsurf",
        ".codeium/windsurf/mcp_config.json",
        "mcpServers",
    ),
    (
        "Antigravity",
        ".gemini/antigravity/mcp_config.json",
        "mcpServers",
    ),
    ("LM Studio", ".lmstudio/mcp.json", "mcpServers"),
    ("GitHub Copilot", ".copilot/mcp-config.json", "mcpServers"),
    ("Kiro", ".kiro/settings/mcp.json", "mcpServers"),
    ("Qwen Code", ".qwen/settings.json", "mcpServers"),
    ("Factory", ".factory/mcp.json", "mcpServers"),
];

const PROJECT_FILES: &[(&str, &str)] = &[
    (".mcp.json", "mcpServers"),
    (".cursor/mcp.json", "mcpServers"),
    (".vscode/mcp.json", "servers"),
];

const PROJECT_FOLDERS: &[&str] = &[
    ".claude/skills",
    ".agents/skills",
    ".codex/skills",
    ".opencode/skills",
];

/// Where programs keep their settings for one user.
fn settings_dir() -> PathBuf {
    home_dir().join(match () {
        () if cfg!(windows) => "AppData/Roaming",
        () if cfg!(target_os = "macos") => "Library/Application Support",
        () => ".config",
    })
}

/// A JSON file as a map. Empty when it isn't there.
pub fn read_json(file: &Path) -> Result<Map<String, Value>, String> {
    match fs::read_to_string(file) {
        Ok(text) => {
            parse_json(&text).map_err(|why| format!("Exo can't read {}: {why}.", file.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
        Err(e) => Err(format!("Exo can't read {}: {e}.", file.display())),
    }
}

fn codex_config() -> toml::Table {
    let text = fs::read_to_string(app_dir("codex").join("config.toml")).unwrap_or_default();
    // Only to be sure that both ways of reading it agree on what is valid.
    parse_toml(&text)
        .ok()
        .and_then(|_| text.parse().ok())
        .unwrap_or_default()
}

/// Claude Code's own file with the projects. It is beside its folder, or in a chosen one.
pub fn claude_state() -> PathBuf {
    match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        Some(dir) => PathBuf::from(dir).join(".claude.json"),
        None => home_dir().join(".claude.json"),
    }
}

/// Folders that Claude Code or Codex was used in. Network folders are left out,
/// because one that is gone can take minutes to say so.
pub fn projects() -> Vec<PathBuf> {
    let state = read_json(&claude_state()).unwrap_or_default();
    let claude = state
        .get("projects")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(Map::keys)
        .cloned();
    let codex = codex_config();
    let codex = codex
        .get("projects")
        .and_then(toml::Value::as_table)
        .into_iter()
        .flat_map(|t| t.keys())
        .cloned();
    let mut seen = BTreeSet::new();
    claude
        .chain(codex)
        .map(|path| {
            path.strip_prefix(r"\\?\")
                .map_or(path.clone(), str::to_string)
        })
        .filter(|path| !path.starts_with(r"\\") && !path.starts_with("//"))
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && *path != home_dir() && path.parent().is_some())
        .filter(|path| {
            seen.insert(path.to_string_lossy().replace('\\', "/").to_lowercase()) && path.is_dir()
        })
        .take(MOST_PROJECTS)
        .collect()
}

fn project_name(dir: &Path) -> String {
    let name = dir.file_name().map_or_else(
        || dir.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    format!("Project {name}")
}

/// What Claude Code has installed, as `(name, folder)`. Its marketplaces are only catalogs.
fn claude_plugins() -> Vec<(String, PathBuf)> {
    let list =
        read_json(&app_dir("claude").join("plugins/installed_plugins.json")).unwrap_or_default();
    let plugins = list
        .get("plugins")
        .and_then(Value::as_object)
        .into_iter()
        .flatten();
    let folder = |entry: &Value| {
        let one = entry.as_array().and_then(|a| a.first()).unwrap_or(entry);
        PathBuf::from(one["installPath"].as_str().unwrap_or_default())
    };
    plugins
        .map(|(name, entry)| (name.clone(), folder(entry)))
        .collect()
}

fn folders_in(dir: &Path) -> Vec<(String, PathBuf)> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let named = entries.filter_map(|e| Some((e.file_name().into_string().ok()?, e.path())));
    let mut all: Vec<_> = named
        .filter(|(name, path)| !name.starts_with('.') && path.is_dir())
        .collect();
    all.sort();
    all
}

/// `(where, folder)` for every folder that may have skills in it.
pub fn skill_folders() -> Vec<(String, PathBuf)> {
    let home = home_dir();
    let mut all: Vec<(String, PathBuf)> =
        vec![("CC Switch".into(), cc_switch_dir().join("skills"))];
    all.extend(
        SKILL_FOLDERS
            .iter()
            .map(|(name, dir)| (name.to_string(), home.join(dir))),
    );
    all.extend(
        super::APPS
            .iter()
            .map(|(app, name)| (name.to_string(), super::skills::dir_of(app))),
    );
    let claude = claude_plugins()
        .into_iter()
        .filter(|(_, dir)| dir.is_absolute());
    all.extend(claude.map(|(name, dir)| (format!("Claude Code plugin {}", short(&name)), dir)));
    for (_, market) in folders_in(&app_dir("codex").join("plugins/cache")) {
        all.extend(
            folders_in(&market)
                .into_iter()
                .map(|(name, dir)| (format!("Codex plugin {name}"), dir)),
        );
    }
    let gemini = folders_in(&app_dir("gemini").join("extensions"));
    all.extend(
        gemini
            .into_iter()
            .map(|(name, dir)| (format!("Gemini CLI extension {name}"), dir)),
    );
    for project in projects() {
        all.extend(
            PROJECT_FOLDERS
                .iter()
                .map(|below| (project_name(&project), project.join(below))),
        );
    }
    all.retain(|(_, dir)| dir.is_dir());
    all
}

/// `(where, file, key)` for every file of another program that may have servers in it.
pub fn server_files() -> Vec<(String, PathBuf, &'static str)> {
    let (home, settings) = (home_dir(), settings_dir());
    let mut all = vec![
        (
            "Claude Desktop".to_string(),
            settings.join("Claude/claude_desktop_config.json"),
            "mcpServers",
        ),
        (
            "VS Code".to_string(),
            settings.join("Code/User/mcp.json"),
            "servers",
        ),
    ];
    all.extend(
        SERVER_FILES
            .iter()
            .map(|(name, file, key)| (name.to_string(), home.join(file), *key)),
    );
    for project in projects() {
        all.extend(
            PROJECT_FILES
                .iter()
                .map(|(file, key)| (project_name(&project), project.join(file), *key)),
        );
    }
    all.retain(|(_, file, _)| file.is_file());
    all
}

/// Servers that Claude Code only uses in one project.
pub fn claude_project_servers() -> Vec<(String, Map<String, Value>)> {
    let state = read_json(&claude_state()).unwrap_or_default();
    let projects = state
        .get("projects")
        .and_then(Value::as_object)
        .into_iter()
        .flatten();
    let with = projects
        .filter_map(|(dir, about)| Some((dir, about.get("mcpServers")?.as_object()?.clone())));
    with.map(|(dir, servers)| (project_name(Path::new(dir)), servers))
        .collect()
}

fn short(id: &str) -> &str {
    id.split_once('@').map_or(id, |(name, _)| name)
}

/// `(app, plugin)` for what the apps have installed, from their own files.
pub fn plugins() -> Vec<(&'static str, String)> {
    let mut all: Vec<(&str, String)> = claude_plugins()
        .into_iter()
        .map(|(name, _)| ("claude", name))
        .collect();
    if let Some(table) = codex_config()
        .get("plugins")
        .and_then(toml::Value::as_table)
    {
        all.extend(table.keys().map(|name| ("codex", name.clone())));
    }
    all.extend(
        folders_in(&app_dir("gemini").join("extensions"))
            .into_iter()
            .map(|(name, _)| ("gemini", name)),
    );
    for (app, file, key) in [
        ("opencode", opencode_config_path(), "plugin"),
        ("pi", app_dir("pi").join("settings.json"), "packages"),
    ] {
        let doc = read_json(&file).unwrap_or_default();
        let list = doc.get(key).and_then(Value::as_array).into_iter().flatten();
        let name = |v: &Value| {
            v.as_str()
                .or_else(|| v["source"].as_str())
                .or_else(|| v[0].as_str())
                .map(str::to_string)
        };
        all.extend(list.filter_map(name).map(|name| (app, name)));
    }
    all
}
