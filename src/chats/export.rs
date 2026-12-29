//! One whole chat as a file to keep: Markdown to read, or JSON for other programs.
//! Nothing is cut, unlike on the page.

use super::api::{load, spoken};
use super::index::Row;
use super::{Kind, Message};
use chrono::{Local, TimeZone};
use serde::Deserialize;
use serde_json::{json, Value};

const NAME_CHARS: usize = 60;

#[derive(Debug, Deserialize)]
pub struct Export {
    key: i64,
    /// Also what the app did between the messages.
    #[serde(default)]
    steps: bool,
    #[serde(default)]
    json: bool,
}

fn time(at: i64) -> Option<String> {
    let local = Local.timestamp_opt(at, 0).single().filter(|_| at > 0)?;
    Some(local.format("%Y-%m-%d %H:%M").to_string())
}

/// A name that every system accepts, such as `2026-12-28 Fix the login.md`.
fn file_name(row: &Row, ending: &str) -> String {
    let keep = |c: char| {
        if c.is_alphanumeric() || "-_.,()".contains(c) {
            c
        } else {
            ' '
        }
    };
    let title: String = row
        .title
        .as_deref()
        .unwrap_or("Chat")
        .chars()
        .map(keep)
        .collect();
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let title: String = title.chars().take(NAME_CHARS).collect();
    let title = title.trim_matches([' ', '.']);
    let day = time(row.active)
        .map(|t| t[..10].to_string() + " ")
        .unwrap_or_default();
    format!(
        "{day}{}.{ending}",
        if title.is_empty() { "Chat" } else { title }
    )
}

/// Longer than any run of backticks inside, so the text can't end its own block.
fn fenced(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}\n{}\n{fence}", text.trim_end())
}

fn part(message: &Message, app: &str) -> String {
    let name = match message.kind {
        Kind::User => "You",
        Kind::Assistant => app,
        Kind::Thinking => "Thinking",
        Kind::Tool => message.tool.as_deref().unwrap_or("Tool"),
        Kind::Result => "Result",
        Kind::Note => "Added by the app",
    };
    let time = time(message.at)
        .map(|t| format!(" · {t}"))
        .unwrap_or_default();
    match spoken(message) {
        true => format!("## {name}{time}\n\n{}", message.text.trim()),
        false => format!("**{name}**\n\n{}", fenced(&message.text)),
    }
}

fn markdown(row: &Row, messages: &[&Message]) -> String {
    let title = row.title.as_deref().unwrap_or("Untitled chat");
    let about: Vec<String> = [
        Some(row.app_name.clone()),
        time(row.started),
        row.folder.as_ref().map(|f| format!("`{f}`")),
    ]
    .into_iter()
    .flatten()
    .collect();
    let mut parts = vec![format!("# {title}"), about.join(" · ")];
    parts.extend(messages.iter().map(|m| part(m, &row.app_name)));
    parts.join("\n\n") + "\n"
}

pub fn export(ask: &Export) -> Result<Value, String> {
    let (row, chat) = load(ask.key)?;
    let messages: Vec<&Message> = chat
        .messages
        .iter()
        .filter(|m| ask.steps || spoken(m))
        .collect();
    let (ending, text) = if ask.json {
        let all = json!({ "app": row.app_name, "id": row.id, "title": row.title, "folder": row.folder,
            "started": row.started, "active": row.active, "messages": messages });
        (
            "json",
            serde_json::to_string_pretty(&all).map_err(|e| e.to_string())? + "\n",
        )
    } else {
        ("md", markdown(&row, &messages))
    };
    Ok(json!({ "ok": true, "name": file_name(&row, ending), "text": text }))
}
