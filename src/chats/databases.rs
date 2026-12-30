//! Reads the apps that keep all chats in one database.

use super::readers::{input_of, text_of, Log};
use super::{Chat, Kind};
use crate::usage_sync::files::{has_table, open_read_only, rows};
use rusqlite::Connection;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

fn json(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or(Value::Null)
}

fn has_column(db: &Connection, table: &str, column: &str) -> Option<bool> {
    let sql = format!("SELECT name FROM pragma_table_info('{table}')");
    let names = rows(db, &sql, |r| r.get::<_, String>(0))?;
    Some(names.iter().any(|name| name == column))
}

fn finish(chats: Vec<Chat>, mut logs: HashMap<String, Log>) -> Vec<Chat> {
    let filled = chats.into_iter().filter_map(|mut chat| {
        chat.messages = logs.remove(&chat.id)?.0;
        chat.finish()
    });
    filled.collect()
}

pub fn opencode(path: &Path) -> Option<Vec<Chat>> {
    let db = open_read_only(path)?;
    let mut chats: HashMap<String, Chat> = HashMap::new();
    // OpenCode 2 keeps the old tables, so a chat can be in both.
    for table in ["session_v2", "session"] {
        if !has_table(&db, table)? {
            continue;
        }
        let own = if has_column(&db, table, "parent_id")? {
            "WHERE parent_id IS NULL"
        } else {
            ""
        };
        let sql =
            format!("SELECT id, title, directory, time_created, time_updated FROM {table} {own}");
        let found = rows(&db, &sql, |r| {
            let updated = r.get::<_, Option<i64>>(4)?.unwrap_or(0) / 1000;
            Ok(Chat {
                id: r.get(0)?,
                title: r.get(1)?,
                folder: r.get(2)?,
                started: r.get::<_, Option<i64>>(3)?.unwrap_or(0) / 1000,
                active: updated,
                messages: Vec::new(),
                ..Chat::default()
            })
        })?;
        for chat in found {
            let old = chats.entry(chat.id.clone()).or_insert_with(|| chat.clone());
            old.active = old.active.max(chat.active);
        }
    }
    let mut logs = opencode_v1(&db)?;
    for (chat, log) in opencode_v2(&db)? {
        let longer = logs.get(&chat).is_none_or(|old| log.0.len() >= old.0.len());
        if longer {
            logs.insert(chat, log);
        }
    }
    let untitled = |t: &String| !t.starts_with("New session - ");
    let chats = chats.into_values().map(|mut chat| {
        chat.title = chat.title.filter(untitled);
        chat
    });
    Some(finish(chats.collect(), logs))
}

fn opencode_v1(db: &Connection) -> Option<HashMap<String, Log>> {
    let mut logs: HashMap<String, Log> = HashMap::new();
    if !has_table(db, "message")? || !has_table(db, "part")? {
        return Some(logs);
    }
    let sql = "SELECT m.session_id, m.time_created, json_extract(m.data, '$.role'), p.data
        FROM message m JOIN part p ON p.message_id = m.id WHERE json_valid(m.data)
        ORDER BY m.time_created, m.id, p.time_created, p.id";
    let parts = rows(db, sql, |r| {
        let role = r.get::<_, Option<String>>(2)?.unwrap_or_default();
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)? / 1000,
            role,
            r.get::<_, String>(3)?,
        ))
    })?;
    for (chat, at, role, data) in parts {
        opencode_part(logs.entry(chat).or_default(), &role, at, &json(&data));
    }
    Some(logs)
}

fn opencode_v2(db: &Connection) -> Option<HashMap<String, Log>> {
    let mut logs: HashMap<String, Log> = HashMap::new();
    if !has_table(db, "session_message")? {
        return Some(logs);
    }
    let mut split: HashMap<String, Vec<Value>> = HashMap::new();
    if has_table(db, "session_part")? {
        let sql = "SELECT message_id, type, data FROM session_part ORDER BY message_id, ordinal";
        let found = rows(db, sql, |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for (message, kind, data) in found {
            let mut part = json(&data);
            if let Value::Object(fields) = &mut part {
                fields.insert("type".to_string(), kind.into());
                split.entry(message).or_default().push(part);
            }
        }
    }
    let sql = "SELECT session_id, id, type, time_created, data FROM session_message
        WHERE type IN ('user', 'assistant', 'system') ORDER BY session_id, seq, rowid";
    let messages = rows(db, sql, |r| {
        let at = r.get::<_, i64>(3)? / 1000;
        let ids = (r.get::<_, String>(0)?, r.get::<_, String>(1)?);
        Ok((
            ids.0,
            ids.1,
            r.get::<_, String>(2)?,
            at,
            r.get::<_, String>(4)?,
        ))
    })?;
    for (chat, id, role, at, data) in messages {
        let log = logs.entry(chat).or_default();
        let data = json(&data);
        for part in split.remove(&id).into_iter().flatten() {
            opencode_part(log, &role, at, &part);
        }
        match (&data["content"], &data["text"]) {
            (Value::Array(parts), _) => {
                parts
                    .iter()
                    .for_each(|part| opencode_part(log, &role, at, part));
            }
            (content, text) => {
                let text = if text.is_string() { text } else { content };
                let part = serde_json::json!({ "type": "text", "text": text_of(text) });
                opencode_part(log, &role, at, &part);
            }
        }
    }
    Some(logs)
}

fn opencode_part(log: &mut Log, role: &str, at: i64, part: &Value) {
    let text = || text_of(&part["text"]);
    match (part["type"].as_str().unwrap_or(""), role) {
        ("text", _) if part["synthetic"] == true => log.add(Kind::Note, at, None, text()),
        ("text", "user") => log.user(at, text()),
        ("text", "assistant") => log.add(Kind::Assistant, at, None, text()),
        ("text", _) => log.add(Kind::Note, at, None, text()),
        ("reasoning", _) => log.add(Kind::Thinking, at, None, text()),
        ("tool", _) => {
            let name = if part["tool"].is_string() {
                &part["tool"]
            } else {
                &part["name"]
            };
            let state = &part["state"];
            log.tool(at, name, &state["input"]);
            let output = ["output", "error", "content"]
                .iter()
                .map(|key| &state[*key]);
            let output = output.map(result_text).find(|t| !t.is_empty());
            log.add(Kind::Result, at, None, output.unwrap_or_default());
        }
        _ => {}
    }
}

fn result_text(v: &Value) -> String {
    let text = text_of(v);
    if text.is_empty() && v.is_object() {
        input_of(v)
    } else {
        text
    }
}

pub fn mcode(path: &Path) -> Option<Vec<Chat>> {
    let db = open_read_only(path)?;
    if !has_table(&db, "local_runtime_sessions")? {
        return Some(Vec::new());
    }
    let sql = "SELECT session_id, title, workspace_dir, created_at_ms, updated_at_ms
        FROM local_runtime_sessions WHERE visibility <> 'hidden' AND archived = 0";
    let chats = rows(&db, sql, |r| {
        Ok(Chat {
            id: r.get(0)?,
            title: r.get(1)?,
            folder: r.get(2)?,
            started: r.get::<_, Option<i64>>(3)?.unwrap_or(0) / 1000,
            active: r.get::<_, Option<i64>>(4)?.unwrap_or(0) / 1000,
            messages: Vec::new(),
            ..Chat::default()
        })
    })?;
    // Newer versions store one row per message; a chat is in one place or the other.
    let mut messages: Vec<(String, i64, Value)> = Vec::new();
    let moved = has_table(&db, "local_runtime_message_row_migrations")?;
    if moved && has_table(&db, "local_runtime_message_rows")? {
        let sql =
            "SELECT session_id, created_at_ms, role, data_json FROM local_runtime_message_rows
            WHERE session_id IN (SELECT session_id FROM local_runtime_message_row_migrations)
            ORDER BY id";
        messages.extend(rows(&db, sql, |r| {
            let mut data = json(&r.get::<_, String>(3)?);
            if let Value::Object(fields) = &mut data {
                fields.insert("role".to_string(), r.get::<_, String>(2)?.into());
            }
            Ok((
                r.get(0)?,
                r.get::<_, Option<i64>>(1)?.unwrap_or(0) / 1000,
                data,
            ))
        })?);
    }
    if has_table(&db, "local_runtime_messages")? {
        let not_moved = if moved {
            "WHERE session_id NOT IN (SELECT session_id FROM local_runtime_message_row_migrations)"
        } else {
            ""
        };
        let sql = format!(
            "SELECT session_id, display_messages_json FROM local_runtime_messages {not_moved}"
        );
        for (chat, list) in rows(&db, &sql, |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            let Value::Array(list) = json(&list) else {
                continue;
            };
            messages.extend(list.into_iter().map(|m| (chat.clone(), 0, m)));
        }
    }
    let mut logs: HashMap<String, Log> = HashMap::new();
    for (chat, at, data) in messages {
        let log = logs.entry(chat).or_default();
        let at = Some(at).filter(|t| *t > 0).unwrap_or_else(|| {
            let time = |key: &str| super::readers::time(&data[key]);
            Some(time("timestamp"))
                .filter(|t| *t > 0)
                .unwrap_or_else(|| time("created_at"))
        });
        match data["role"].as_str() {
            Some("user") => log.user(at, text_of(&data["msg_content"])),
            Some("assistant") => log.add(Kind::Assistant, at, None, text_of(&data["msg_content"])),
            _ => {}
        }
    }
    Some(finish(chats, logs))
}
