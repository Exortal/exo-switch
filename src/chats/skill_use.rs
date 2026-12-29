//! Which skills were really used in the chats, and how much text that added. An app
//! records a skill as a tool call, as a note with the skill's text, or simply as
//! reading its SKILL.md.

use super::{index, Kind, Message};
use crate::live::text_tokens;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;

const SKILL_TOOLS: &[&str] = &["skill", "activate_skill", "use_skill"];
/// Tools that change or look for files rather than read them.
const NOT_READING: &[&str] = &[
    "write", "edit", "patch", "create", "glob", "grep", "search", "find",
];
const CHANGING: &[&str] = &[
    "apply_patch",
    "*** Begin Patch",
    "Set-Content",
    "Out-File",
    "writeFile",
    "write_text",
];
const NAME_CHARS: usize = 120;

#[derive(Debug, Clone, PartialEq)]
pub struct Use {
    pub name: String,
    pub at: i64,
    /// Roughly how many tokens the skill's text has.
    pub tokens: i64,
    /// Read with a command, whose output may have more in it than the skill.
    pub command: bool,
}

/// The names and descriptions of all skills, which an app sends with every request.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Listed {
    pub skills: i64,
    pub tokens: i64,
}

pub fn tokens(text: &str) -> i64 {
    text_tokens(text).ceil() as i64
}

fn good(name: &str) -> Option<String> {
    let name = name.trim().trim_start_matches('/');
    let fine = |c: char| c.is_alphanumeric() || "-_.:".contains(c);
    let ok =
        name.chars().all(fine) && name.chars().any(char::is_alphabetic) && name.len() <= NAME_CHARS;
    ok.then(|| name.to_string())
}

/// The folder that each SKILL.md in a tool's input is in.
fn folders(input: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for (at, _) in input.match_indices("SKILL.md") {
        let path = &input[..at];
        let folder = path.trim_end_matches(['/', '\\']);
        let name = folder
            .rsplit(|c: char| !(c.is_alphanumeric() || "-_.".contains(c)))
            .next();
        // `$name/SKILL.md` in a script is a variable.
        let variable = name.is_some_and(|name| folder[..folder.len() - name.len()].ends_with('$'));
        if let Some(name) = name
            .filter(|_| folder.len() < path.len() && !variable)
            .and_then(good)
        {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

fn is_skill_tool(message: &Message) -> bool {
    let tool = message.tool.as_deref().unwrap_or("").to_lowercase();
    SKILL_TOOLS.contains(&tool.as_str())
}

/// The skills a tool call is about.
fn called(message: &Message) -> Vec<String> {
    let tool = message.tool.as_deref().unwrap_or("").to_lowercase();
    if is_skill_tool(message) {
        let input: Value = serde_json::from_str(&message.text).unwrap_or(Value::Null);
        let name = ["skill", "name", "skill_name", "command"]
            .iter()
            .find_map(|key| input[*key].as_str());
        return name.and_then(good).into_iter().collect();
    }
    let reads = !NOT_READING.iter().any(|w| tool.contains(w))
        && !CHANGING.iter().any(|w| message.text.contains(w));
    if reads {
        folders(&message.text)
    } else {
        Vec::new()
    }
}

/// The name in a note that carries a skill's text.
fn in_note(text: &str) -> Option<String> {
    let text = text.trim_start();
    if let Some(rest) = text.strip_prefix("Base directory for this skill:") {
        let path = rest.lines().next()?.trim().trim_end_matches(['/', '\\']);
        return good(path.rsplit(['/', '\\']).next()?);
    }
    let (_, rest) = text.strip_prefix("<skill>")?.split_once("<name>")?;
    good(rest.split_once("</name>")?.0)
}

fn failed(result: &str) -> bool {
    let start = result.trim_start().to_lowercase();
    [
        "<tool_use_error>",
        "unknown skill",
        "error:",
        "skill not found",
    ]
    .iter()
    .any(|w| start.starts_with(w))
}

/// Every use in one chat. Reading a skill in several pieces for one question is one use.
pub fn find(messages: &[Message]) -> Vec<Use> {
    let mut uses: Vec<Use> = Vec::new();
    // Where this question's uses start, and which of them each open tool call is for.
    let (mut turn, mut open) = (0, VecDeque::<Vec<usize>>::new());
    for message in messages {
        match message.kind {
            Kind::User => {
                turn = uses.len();
                open.clear();
            }
            Kind::Tool => {
                let mut now = Vec::new();
                let command = !is_skill_tool(message);
                for name in called(message) {
                    let known = uses[turn..]
                        .iter()
                        .position(|u| u.name == name)
                        .map(|i| turn + i);
                    now.push(known.unwrap_or(uses.len()));
                    if known.is_none() {
                        uses.push(Use {
                            name,
                            at: message.at,
                            tokens: 0,
                            command,
                        });
                    }
                }
                open.push_back(now);
            }
            Kind::Result => {
                let now = open.pop_front().unwrap_or_default();
                if now.is_empty() {
                    continue;
                }
                if failed(&message.text) {
                    for i in now {
                        if uses[i].tokens == 0 {
                            uses[i].name.clear();
                        }
                    }
                    continue;
                }
                let each = tokens(&message.text) / now.len() as i64;
                now.iter().for_each(|i| uses[*i].tokens += each);
            }
            Kind::Note => {
                let Some(name) = in_note(&message.text) else {
                    continue;
                };
                // A plugin's skill is called `plugin:name`, and its folder is only `name`.
                let same = |u: &Use| u.name == name || u.name.rsplit(':').next() == Some(&name);
                let size = tokens(&message.text);
                match uses[turn..].iter_mut().find(|u| same(u)) {
                    Some(known) => (known.tokens, known.command) = (size, false),
                    None => uses.push(Use {
                        name,
                        at: message.at,
                        tokens: size,
                        command: false,
                    }),
                }
            }
            _ => {}
        }
    }
    uses.retain(|u| !u.name.is_empty());
    uses
}

/// At most as long as the skill's own file, where that is known.
pub fn without_other_output(used: Use) -> Use {
    let own = used
        .command
        .then(|| crate::shared::skill_text(&used.name))
        .flatten();
    let tokens = own.map_or(used.tokens, |text| used.tokens.min(tokens(&text)));
    Use { tokens, ..used }
}

/// Codex writes its list of skills into the chat.
pub fn listed(messages: &[Message]) -> Option<Listed> {
    let note = messages
        .iter()
        .rev()
        .find(|m| m.kind == Kind::Note && m.text.contains("<skills_instructions>"))?;
    let skills = note.text.matches("SKILL.md)").count() as i64;
    Some(Listed {
        skills,
        tokens: tokens(&note.text),
    })
    .filter(|l| l.skills > 0)
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Ask {
    /// How far back to look. 0 is everything.
    pub days: i64,
}

#[derive(Debug, Serialize)]
pub struct Used {
    pub name: String,
    pub app: String,
    pub calls: i64,
    pub tokens: i64,
    pub last: i64,
}

/// What one app's newest chat was sent.
#[derive(Debug, Serialize)]
pub struct Sent {
    pub app: String,
    pub skills: i64,
    pub tokens: i64,
}

#[derive(Debug, Serialize)]
pub struct Overview {
    pub used: Vec<Used>,
    pub sent: Vec<Sent>,
}

pub fn overview(ask: &Ask) -> Result<Overview, String> {
    let since = if ask.days > 0 {
        chrono::Utc::now().timestamp() - ask.days.min(36_500) * 86_400
    } else {
        0
    };
    let db = index::open()?;
    let read = || -> rusqlite::Result<Overview> {
        let mut used = db.prepare(
            "SELECT u.name, c.app, count(*), sum(u.tokens), max(u.at) FROM skill_uses u JOIN chats c ON c.key = u.chat
             WHERE u.at >= ?1 GROUP BY 1, 2 ORDER BY 3 DESC, 1",
        )?;
        let used = used.query_map(params![since], |r| {
            Ok(Used {
                name: r.get(0)?,
                app: r.get(1)?,
                calls: r.get(2)?,
                tokens: r.get(3)?,
                last: r.get(4)?,
            })
        })?;
        // SQLite takes the other columns from the row that has the maximum.
        let mut sent = db.prepare(
            "SELECT c.app, l.skills, l.tokens, max(c.started) FROM skill_lists l JOIN chats c ON c.key = l.chat
             GROUP BY 1 ORDER BY 3 DESC",
        )?;
        let sent = sent.query_map([], |r| {
            Ok(Sent {
                app: r.get(0)?,
                skills: r.get(1)?,
                tokens: r.get(2)?,
            })
        })?;
        Ok(Overview {
            used: used.collect::<Result<_, _>>()?,
            sent: sent.collect::<Result<_, _>>()?,
        })
    };
    read().map_err(|e| format!("Exo couldn't count the skills: {e}."))
}
