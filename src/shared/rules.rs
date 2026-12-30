//! What each app adds to its requests by itself, counted for the wiring page: ECC,
//! standing instructions, skills, agents, MCP servers and hooks. Only reads.

use super::{app_dir, native, skills, texts, APPS};
use crate::app_settings::merge::{parse_json, Format};
use crate::app_settings::Draft;
use serde_json::{json, Value};
use std::path::Path;

/// Rules are at most this many folders deep.
const MAX_DEPTH: usize = 4;
/// How CC Switch starts each ECC rule inside an instructions file.
const ECC_RULE: &str = "### ECC Rule";

fn markdown_files(dir: &Path, depth: usize) -> usize {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .map(|e| match e.file_type() {
            Ok(kind) if kind.is_dir() && depth > 0 => markdown_files(&e.path(), depth - 1),
            Ok(kind) if kind.is_dir() => 0,
            _ => usize::from(
                e.path()
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("md")),
            ),
        })
        .sum()
}

/// Claude Code's hooks, over all events.
fn hooks(draft: &mut Draft) -> Result<usize, String> {
    let text = draft
        .read(&app_dir("claude").join("settings.json"), Format::Json)?
        .unwrap_or_default();
    let doc = parse_json(&text).unwrap_or_default();
    let events = doc.get("hooks").and_then(Value::as_object);
    Ok(events.map_or(0, |all| {
        all.values().filter_map(Value::as_array).map(Vec::len).sum()
    }))
}

fn count(draft: &mut Draft, app: &str) -> Result<Value, String> {
    let dir = app_dir(app);
    let (own, block) = texts::parts(draft, app)?;
    let in_text = block.lines().filter(|l| l.starts_with(ECC_RULE)).count();
    let ecc = in_text + markdown_files(&dir.join("rules").join("ecc"), MAX_DEPTH);
    let skills = skills::dir_of(app);
    Ok(json!({
        "ecc": ecc > 0 || !block.is_empty() || dir.join("ecc").is_dir(),
        "ecc_rules": ecc,
        "instructions": own,
        "skills": skills::names_in(&skills)?.iter().filter(|n| skills::is_skill(&skills.join(n))).count(),
        "agents": markdown_files(&dir.join("agents"), 0),
        "servers": native::found(draft, app)?.len(),
        "hooks": if app == "claude" { hooks(draft)? } else { 0 },
    }))
}

pub fn overview(draft: &mut Draft) -> Value {
    let apps = APPS.iter().map(|(app, _)| {
        // One unreadable file must not hide the other apps.
        let found = count(draft, app).unwrap_or_else(|problem| json!({ "problem": problem }));
        (app.to_string(), found)
    });
    json!({ "ok": true, "apps": apps.collect::<serde_json::Map<_, _>>() })
}
