//! Takes one Exo change back out of a settings file and keeps what the user
//! or the app changed in the meantime.
//!
//! `before` and `after` are the file around Exo's change, `current` is the file
//! now. Only values that still are what Exo wrote go back to what they were.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use toml_edit::{DocumentMut, Item, TableLike};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Json,
    Toml,
    Yaml,
    /// One `KEY=value` or `KEY: value` per line.
    Lines,
    /// A single environment variable.
    Var,
    /// Written for people, so it is only ever replaced as a whole.
    Text,
}

fn clean(text: &str) -> String {
    text.trim_start_matches('\u{feff}').replace("\r\n", "\n")
}

/// Can Exo change this text without losing anything in it?
pub fn check(format: Format, text: &str) -> Result<(), String> {
    match format {
        Format::Json => parse_json(text).map(|_| ()),
        Format::Toml => parse_toml(text).map(|_| ()),
        Format::Yaml | Format::Lines | Format::Var | Format::Text => Ok(()),
    }
}

pub fn parse_json(text: &str) -> Result<Map<String, Value>, String> {
    let text = clean(text);
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str(&text) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err("it isn't a JSON object".to_string()),
        Err(e) => Err(format!(
            "it has a comment or a mistake on line {}",
            e.line()
        )),
    }
}

pub fn parse_toml(text: &str) -> Result<DocumentMut, String> {
    let text = clean(text);
    text.parse::<DocumentMut>().map_err(|e| {
        let at = e.span().map_or(0, |s| s.start.min(text.len()));
        let line = text.as_bytes()[..at]
            .iter()
            .filter(|b| **b == b'\n')
            .count()
            + 1;
        format!("it has a mistake on line {line}")
    })
}

pub fn write_json(map: &Map<String, Value>) -> String {
    // A map of JSON values always serializes.
    format!(
        "{}\n",
        serde_json::to_string_pretty(map).unwrap_or_default()
    )
}

/// The file without Exo's change. `None` means the file or variable shouldn't exist.
pub fn rewind(
    format: Format,
    current: Option<&str>,
    after: Option<&str>,
    before: Option<&str>,
) -> Result<Option<String>, String> {
    if current == after || current.is_none() {
        return Ok(before.map(str::to_owned));
    }
    let now = current.unwrap_or_default();
    if current == before || format == Format::Var {
        return Ok(Some(now.to_owned()));
    }
    let (was, wrote) = (before.unwrap_or_default(), after.unwrap_or_default());
    let merged = match format {
        Format::Json => {
            let mut doc = parse_json(now)?;
            rewind_map(&mut doc, &parse_json(was)?, &parse_json(wrote)?);
            if doc.is_empty() && before.is_none() {
                return Ok(None);
            }
            write_json(&doc)
        }
        Format::Toml => {
            let mut doc = parse_toml(now)?;
            let (was, wrote) = (parse_toml(was)?, parse_toml(wrote)?);
            rewind_table(doc.as_table_mut(), Some(was.as_table()), wrote.as_table());
            doc.to_string()
        }
        Format::Yaml => rewind_blocks(&clean(now), &clean(was), &clean(wrote))?,
        Format::Text => return Err("it was changed after Exo wrote it".to_string()),
        Format::Lines | Format::Var => rewind_lines(&clean(now), &clean(was), &clean(wrote)),
    };
    if merged.trim().is_empty() && before.is_none() {
        return Ok(None);
    }
    Ok(Some(if now.contains("\r\n") && !merged.contains("\r\n") {
        merged.replace('\n', "\r\n")
    } else {
        merged
    }))
}

fn rewind_map(
    current: &mut Map<String, Value>,
    before: &Map<String, Value>,
    after: &Map<String, Value>,
) {
    let keys = after
        .keys()
        .chain(before.keys().filter(|k| !after.contains_key(*k)));
    for key in keys {
        let (was, wrote) = (before.get(key), after.get(key));
        if was == wrote {
            continue;
        }
        if current.get(key) == wrote {
            match was {
                Some(v) => current.insert(key.clone(), v.clone()),
                None => current.shift_remove(key),
            };
            continue;
        }
        let emptied = match (current.get_mut(key), was, wrote) {
            (Some(Value::Object(now)), was, Some(Value::Object(wrote))) => {
                let none = Map::new();
                rewind_map(now, was.and_then(Value::as_object).unwrap_or(&none), wrote);
                now.is_empty()
            }
            (Some(Value::Array(now)), was, Some(Value::Array(wrote))) => {
                let none = Vec::new();
                let was = was.and_then(Value::as_array).unwrap_or(&none);
                now.retain(|v| was.contains(v) || !wrote.contains(v));
                for v in was.iter().filter(|v| !wrote.contains(v)) {
                    if !now.contains(v) {
                        now.push(v.clone());
                    }
                }
                now.is_empty()
            }
            _ => false,
        };
        if emptied && was.is_none() {
            current.shift_remove(key);
        }
    }
}

/// The value alone, without its comments and spacing.
fn plain(item: Option<&Item>) -> Option<toml::Value> {
    let mut doc = DocumentMut::new();
    doc.insert("v", item.filter(|i| !i.is_none())?.clone());
    doc.to_string().parse::<toml::Value>().ok()
}

fn rewind_table(
    current: &mut dyn TableLike,
    before: Option<&dyn TableLike>,
    after: &dyn TableLike,
) {
    let mut keys: Vec<String> = after.iter().map(|(k, _)| k.to_string()).collect();
    if let Some(before) = before {
        for (k, _) in before.iter() {
            if !after.contains_key(k) {
                keys.push(k.to_string());
            }
        }
    }
    for key in &keys {
        let was = before.and_then(|t| t.get(key));
        let wrote = after.get(key);
        if plain(was) == plain(wrote) {
            continue;
        }
        if plain(current.get(key)) == plain(wrote) {
            match was {
                Some(v) => current.insert(key, v.clone()),
                None => current.remove(key),
            };
            continue;
        }
        let emptied = match (
            current.get_mut(key).and_then(Item::as_table_like_mut),
            wrote.and_then(Item::as_table_like),
        ) {
            (Some(now), Some(wrote)) => {
                rewind_table(now, was.and_then(Item::as_table_like), wrote);
                now.is_empty()
            }
            _ => false,
        };
        if emptied && was.is_none() {
            current.remove(key);
        }
    }
}

/// Splits YAML at its top-level keys, or at its top-level items if it is a list.
/// Comments above a key belong to it. The first block has an empty name and holds
/// anything that comes before the first key.
pub fn blocks(text: &str) -> Vec<(String, String)> {
    let starts_block = |l: &str| !l.is_empty() && !l.starts_with([' ', '\t', '#']);
    let is_list = text
        .lines()
        .find(|l| starts_block(l))
        .is_some_and(|l| l.starts_with("- "));
    let mut out = vec![(String::new(), String::new())];
    let mut comments = String::new();
    for line in text.lines() {
        if line.trim().is_empty() || line.starts_with('#') {
            comments.push_str(line);
            comments.push('\n');
            continue;
        }
        if starts_block(line) && line.starts_with("- ") == is_list {
            let name = if is_list {
                line.to_string()
            } else {
                line.split(':').next().unwrap_or(line).to_string()
            };
            out.push((name, String::new()));
        }
        if let Some((_, body)) = out.last_mut() {
            body.push_str(&std::mem::take(&mut comments));
            body.push_str(line);
            body.push('\n');
        }
    }
    if let Some((_, body)) = out.last_mut() {
        body.push_str(&comments);
    }
    out
}

pub fn join_blocks(blocks: &[(String, String)]) -> String {
    blocks.iter().map(|(_, body)| body.as_str()).collect()
}

fn rewind_blocks(current: &str, before: &str, after: &str) -> Result<String, String> {
    let (was_all, wrote_all) = (blocks(before), blocks(after));
    let mut now_all = blocks(current);
    let find = |all: &[(String, String)], name: &str| {
        all.iter().find(|(n, _)| n == name).map(|(_, b)| b.clone())
    };
    let same = |a: &Option<String>, b: &Option<String>| {
        a.as_deref().map(str::trim_end) == b.as_deref().map(str::trim_end)
    };
    let mut names: Vec<&String> = wrote_all.iter().map(|(n, _)| n).collect();
    names.extend(
        was_all
            .iter()
            .map(|(n, _)| n)
            .filter(|n| find(&wrote_all, n).is_none()),
    );
    for name in names {
        let (was, wrote) = (find(&was_all, name), find(&wrote_all, name));
        if same(&was, &wrote) {
            continue;
        }
        let at = now_all.iter().position(|(n, _)| n == name);
        let now = at.map(|i| now_all[i].1.clone());
        let result = if same(&now, &wrote) {
            was
        } else {
            let text = |v: Option<String>| v.unwrap_or_default();
            let merged = diffy::merge(&text(wrote), &text(now), &text(was)).map_err(|_| {
                "you changed the same lines that Exo did, so Exo can't tell them apart".to_string()
            })?;
            Some(merged).filter(|m| !m.trim().is_empty())
        };
        match (at, result) {
            (Some(i), Some(body)) => now_all[i].1 = body,
            (Some(i), None) => {
                now_all.remove(i);
            }
            (None, Some(body)) => {
                if let Some((_, last)) = now_all.last_mut() {
                    if !last.is_empty() && !last.ends_with('\n') {
                        last.push('\n');
                    }
                }
                now_all.push((name.clone(), body));
            }
            (None, None) => {}
        }
    }
    Ok(join_blocks(&now_all))
}

fn line_key(line: &str) -> &str {
    line.split(['=', ':']).next().unwrap_or(line).trim()
}

fn rewind_lines(current: &str, before: &str, after: &str) -> String {
    let (was, wrote): (Vec<&str>, Vec<&str>) = (before.lines().collect(), after.lines().collect());
    let mut now: Vec<&str> = current
        .lines()
        .filter(|l| was.contains(l) || !wrote.contains(l))
        .collect();
    for line in was.iter().filter(|l| !wrote.contains(l)) {
        if !now.iter().any(|l| line_key(l) == line_key(line)) {
            now.push(line);
        }
    }
    if now.is_empty() {
        return String::new();
    }
    format!("{}\n", now.join("\n"))
}
