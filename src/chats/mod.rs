//! Chat history: every app's old chats in one list, searchable, readable and
//! ready to continue. The apps' own files are only read, never changed.

mod api;
mod databases;
mod export;
mod index;
mod readers;
mod resume;
mod skill_use;
#[cfg(test)]
mod tests;

pub use api::{list, open, read, save, skills};
pub use resume::on_path;

use crate::config::{dsh_home_dir, home_dir};
use crate::harnesses::{kimi_config_path, mcode_config_path, omp_agent_dir, pi_agent_dir};
use crate::usage_sync::files::{collect_files_by_ext, env_or};
use serde::Serialize;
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

pub fn app_name(app: &str) -> &str {
    APPS.iter()
        .find(|(id, _)| *id == app)
        .map_or(app, |(_, name)| name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    User,
    Assistant,
    Thinking,
    /// The app running a tool, and what came back.
    Tool,
    Result,
    /// Text the app added by itself, such as project instructions.
    Note,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Message {
    pub kind: Kind,
    /// Seconds since 1970, or 0 when the app doesn't say.
    pub at: i64,
    /// The tool's name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, Default)]
pub struct Chat {
    pub id: String,
    pub title: Option<String>,
    pub folder: Option<String>,
    pub started: i64,
    pub active: i64,
    pub messages: Vec<Message>,
    /// The list of skills the app sent along, where it says so.
    skill_list: Option<skill_use::Listed>,
}

impl Chat {
    /// Fills in what the app left out. `None` if nobody said anything in it.
    fn finish(mut self) -> Option<Self> {
        let spoken = |m: &&Message| matches!(m.kind, Kind::User | Kind::Assistant);
        self.messages.iter().find(spoken)?;
        let times = || self.messages.iter().map(|m| m.at).filter(|t| *t > 0);
        self.started = Some(self.started)
            .filter(|t| *t > 0)
            .or(times().min())
            .unwrap_or(0);
        self.active = times()
            .max()
            .unwrap_or(0)
            .max(self.active)
            .max(self.started);
        self.title = self.title.take().and_then(|t| one_line(&t)).or_else(|| {
            let asked = |m: &&Message| m.kind == Kind::User && !m.text.starts_with('/');
            self.messages
                .iter()
                .filter(asked)
                .find_map(|m| one_line(&m.text))
        });
        self.folder = self.folder.take().filter(|f| !f.trim().is_empty());
        Some(self)
    }
}

const TITLE_CHARS: usize = 120;

fn one_line(text: &str) -> Option<String> {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return None;
    }
    let short: String = line.chars().take(TITLE_CHARS).collect();
    Some(if short.len() < line.len() {
        format!("{short}…")
    } else {
        short
    })
}

/// `None` means the file can't be read right now.
type Reader = fn(&Path) -> Option<Vec<Chat>>;

#[derive(Clone)]
pub struct Source {
    pub app: &'static str,
    pub path: PathBuf,
    /// A second file that belongs to the chat, such as the one with its title.
    side: Option<PathBuf>,
    read: Reader,
}

impl Source {
    /// The newest change in milliseconds, and the size. Differs whenever the chat does.
    fn stamp(&self) -> Option<(i64, i64)> {
        let one = |path: &Path| {
            let about = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
            let since = about
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?;
            Some((since.as_millis() as i64, about.len() as i64))
        };
        let (time, size) = one(&self.path)?;
        // A database's newest rows sit in its `-wal` file.
        let mut wal = self.path.as_os_str().to_owned();
        wal.push("-wal");
        let others = [Some(PathBuf::from(wal)), self.side.clone()];
        let others = others.iter().flatten().filter_map(|path| one(path));
        Some(others.fold((time, size), |all, one| (all.0.max(one.0), all.1 + one.1)))
    }
}

fn file_name(path: &Path) -> &str {
    path.file_name().and_then(|n| n.to_str()).unwrap_or("")
}

/// Every chat file of every app on this computer.
pub fn sources() -> Vec<Source> {
    let home = home_dir();
    let mut out = Vec::new();
    let mut add = |app, ext: &str, dir: PathBuf, wanted: fn(&Path) -> bool, read: Reader| {
        let mut files = Vec::new();
        collect_files_by_ext(&dir, ext, &mut files, 0);
        files.retain(|p| wanted(p));
        out.extend(files.into_iter().map(|path| {
            let side = readers::side_file(app, &path);
            Source {
                app,
                path,
                side,
                read,
            }
        }));
    };
    let any = |_: &Path| true;

    let codex = env_or("CODEX_HOME", home.join(".codex"));
    for dir in ["sessions", "archived_sessions"] {
        for ext in ["jsonl", "zst"] {
            add("codex", ext, codex.join(dir), any, readers::codex);
        }
    }
    let claude = env_or("CLAUDE_CONFIG_DIR", home.join(".claude"));
    for dir in [claude, home.join(".config").join("claude")] {
        let own = |p: &Path| {
            // Helpers a chat started keep their own files next to it.
            let helper = p.components().any(|c| c.as_os_str() == "subagents");
            !helper && !file_name(p).starts_with("agent-") && file_name(p) != "journal.jsonl"
        };
        add(
            "claude",
            "jsonl",
            dir.join("projects"),
            own,
            readers::claude,
        );
    }
    for ext in ["json", "jsonl"] {
        let gemini = home.join(".gemini").join("tmp");
        add(
            "gemini",
            ext,
            gemini,
            |p| file_name(p).starts_with("session-"),
            readers::gemini,
        );
    }
    let dsh = dsh_home_dir().join("sessions");
    for ext in ["zstd", "jsonl"] {
        let current = |p: &Path| file_name(p).starts_with("session.v4.jsonl");
        add("deepseek", ext, dsh.clone(), current, readers::deepseek);
    }
    let pi = env_or(
        "PI_CODING_AGENT_SESSION_DIR",
        pi_agent_dir().join("sessions"),
    );
    add("pi", "jsonl", pi, any, readers::pi_family);
    add(
        "omp",
        "jsonl",
        omp_agent_dir().join("sessions"),
        any,
        readers::pi_family,
    );
    let kimi_home = kimi_config_path()
        .parent()
        .map_or_else(PathBuf::new, Path::to_path_buf);
    let kimi = env_or("KIMI_CODE_HOME", kimi_home).join("sessions");
    let main_agent = |p: &Path| p.ends_with(Path::new("agents").join("main").join("wire.jsonl"));
    add("kimi", "jsonl", kimi, main_agent, readers::kimi);
    let grok = env_or("GROK_HOME", home.join(".grok"));
    for dir in ["sessions", "archived_sessions"] {
        let history = |p: &Path| file_name(p) == "chat_history.jsonl";
        add("grok", "jsonl", grok.join(dir), history, readers::grok);
    }

    let share = env_or("XDG_DATA_HOME", home.join(".local").join("share"));
    let opencode = share.join("opencode").join("opencode.db");
    let mcode = mcode_config_path()
        .with_file_name("v2")
        .join("sqlite")
        .join("runtime-state.sqlite");
    let databases: [(&'static str, PathBuf, Reader); 2] = [
        ("opencode", opencode, databases::opencode),
        ("mcode", mcode, databases::mcode),
    ];
    for (app, path, read) in databases {
        if path.is_file() {
            out.push(Source {
                app,
                path,
                side: None,
                read,
            });
        }
    }
    out
}
