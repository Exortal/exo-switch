//! Where each app keeps its log, and readers for the newer apps. The formats were
//! learned from CC Switch's importers (see THIRD_PARTY_NOTICES.md).

use super::logs::{self, collect_files_by_ext, count, text_id};
use super::*;
use crate::config::{dsh_home_dir, home_dir};
use crate::harnesses::{kimi_config_path, mcode_config_path, omp_agent_dir, pi_agent_dir};
use rusqlite::{Connection, OpenFlags, Row};
use std::io::Read;

/// Reads one log. `None` means it can't be read right now.
type Reader = fn(&Path, i64) -> Option<Vec<RawParsedEvent>>;

const MAX_LOG_BYTES: u64 = 512 * 1024 * 1024;

pub fn env_or(var: &str, fallback: PathBuf) -> PathBuf {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map_or(fallback, PathBuf::from)
}

pub fn log_files(sources: &BTreeSet<String>) -> Vec<(PathBuf, Reader)> {
    let home = home_dir();
    let mut out: Vec<(PathBuf, Reader)> = Vec::new();
    let mut add = |ext: &str, dir: PathBuf, wanted: fn(&str) -> bool, read: Reader| {
        let mut files = Vec::new();
        collect_files_by_ext(&dir, ext, &mut files, 0);
        let name = |p: &PathBuf| {
            p.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string()
        };
        out.extend(
            files
                .into_iter()
                .filter(|p| wanted(&name(p)))
                .map(|p| (p, read)),
        );
    };
    let any = |_: &str| true;

    if sources.contains("codex") {
        let codex = env_or("CODEX_HOME", home.join(".codex"));
        for dir in ["sessions", "archived_sessions"] {
            add("jsonl", codex.join(dir), any, |p, ts| {
                Some(logs::codex(p, ts))
            });
        }
    }
    if sources.contains("claude") {
        let claude = env_or("CLAUDE_CONFIG_DIR", home.join(".claude"));
        for dir in [claude, home.join(".config").join("claude")] {
            add("jsonl", dir.join("projects"), any, |p, ts| {
                Some(logs::claude(p, ts))
            });
        }
    }
    if sources.contains("gemini") {
        let gemini = home.join(".gemini").join("tmp");
        add(
            "json",
            gemini,
            |n| n.starts_with("session-"),
            |p, ts| Some(logs::gemini(p, ts)),
        );
    }
    if sources.contains("deepseek") {
        let dsh = dsh_home_dir().join("sessions");
        add(
            "zstd",
            dsh.clone(),
            |n| n == "session.v4.jsonl.zstd",
            deepseek,
        );
        add("jsonl", dsh, |n| n == "session.v4.jsonl", deepseek);
    }
    if sources.contains("pi") {
        let pi = env_or(
            "PI_CODING_AGENT_SESSION_DIR",
            pi_agent_dir().join("sessions"),
        );
        add("jsonl", pi, any, pi_family);
    }
    if sources.contains("omp") {
        add("jsonl", omp_agent_dir().join("sessions"), any, pi_family);
    }
    if sources.contains("kimi") {
        let kimi = std::env::var_os("KIMI_CODE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let kimi = kimi.map_or(kimi_config_path().with_file_name("sessions"), |dir| {
            dir.join("sessions")
        });
        add("jsonl", kimi, |n| n == "wire.jsonl", kimi_code);
    }
    if sources.contains("grok") {
        let grok = env_or("GROK_HOME", home.join(".grok"));
        for dir in ["sessions", "archived_sessions"] {
            add(
                "jsonl",
                grok.join(dir),
                |n| n == "updates.jsonl",
                grok_updates,
            );
        }
        for dir in ["agent-host", "agent-host-daemon"] {
            add(
                "json",
                grok.join(dir).join("sessions"),
                |n| n == "usage.json",
                grok_host,
            );
        }
    }
    if sources.contains("opencode") {
        let share = env_or("XDG_DATA_HOME", home.join(".local").join("share"));
        out.push((share.join("opencode").join("opencode.db"), opencode));
    }
    if sources.contains("mcode") {
        let mcode_db = mcode_config_path()
            .with_file_name("v2")
            .join("sqlite")
            .join("runtime-state.sqlite");
        out.push((mcode_db, mcode));
    }
    out.push((
        proxy_events_log_path().with_extension("jsonl.old"),
        |p, _| Some(logs::proxy(p)),
    ));
    out.push((proxy_events_log_path(), |p, _| Some(logs::proxy(p))));
    out.push((cc_history::path(), cc_history::read));
    out
}

/// Changes whenever the file does. A database's newest rows sit in its `-wal` file.
pub fn signature(path: &Path) -> Option<(u64, u64)> {
    let one = |path: &Path| {
        let meta = fs::metadata(path).ok().filter(|m| m.is_file())?;
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok());
        Some((modified.map_or(0, |d| d.as_secs()), meta.len()))
    };
    let (mtime, len) = one(path)?;
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    let (wal_mtime, wal_len) = one(Path::new(&wal)).unwrap_or((0, 0));
    Some((mtime.max(wal_mtime), len + wal_len))
}

pub fn millis(v: &Value) -> Option<i64> {
    let n = v.as_i64().or_else(|| v.as_f64().map(|n| n as i64));
    n.map(|n| if n > 10_000_000_000 { n / 1000 } else { n })
        .or_else(|| {
            DateTime::parse_from_rfc3339(v.as_str()?)
                .ok()
                .map(|t| t.timestamp())
        })
}

fn name(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn is_empty(e: &RawParsedEvent) -> bool {
    e.fresh_input + e.cached_input + e.output_tokens == 0
}

/// Every whole JSON line. The last one may still be half written.
pub fn json_lines(text: &str) -> impl Iterator<Item = Value> + '_ {
    text.lines()
        .filter_map(|line| serde_json::from_str(line).ok())
}

/// A log as text, also when it is compressed. DeepSeek Harness adds one compressed
/// block per save; the last may be cut off.
pub fn plain_text(path: &Path) -> Option<String> {
    let raw = fs::read(path).ok()?;
    if path.extension().is_none_or(|e| e != "zstd" && e != "zst") {
        return Some(String::from_utf8_lossy(&raw).into_owned());
    }
    let mut out = Vec::new();
    let mut rest = raw.as_slice();
    while !rest.is_empty() {
        let Ok(block) = ruzstd::decoding::StreamingDecoder::new(&mut rest) else {
            break;
        };
        let before = out.len();
        let room = MAX_LOG_BYTES.saturating_sub(before as u64);
        if block.take(room).read_to_end(&mut out).is_err() || room == 0 {
            break;
        }
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

fn deepseek(path: &Path, fallback: i64) -> Option<Vec<RawParsedEvent>> {
    let text = plain_text(path)?;
    let events = json_lines(&text).filter_map(|line| {
        let data = &line["data"];
        let (id, source) = match line["type"].as_str()? {
            "assistant/message" => (&data["message"]["id"], &data["message"]["source"]),
            "compaction/summary" => (&data["compactionId"], data),
            _ => return None,
        };
        let usage = data.get("usage")?;
        let written = count(usage, "cacheWriteTokens");
        Some(RawParsedEvent {
            ts: millis(&line["time"]).unwrap_or(fallback),
            source_id: DEEPSEEK,
            id: text_id(Some(id)),
            model: name(&source["model"]).unwrap_or_else(|| "deepseek".into()),
            fresh_input: count(usage, "inputTokens") + written,
            written,
            cached_input: count(usage, "cacheReadTokens"),
            output_tokens: count(usage, "outputTokens"),
            ..RawParsedEvent::default()
        })
    });
    Some(events.filter(|e| !is_empty(e)).collect())
}

/// Pi and Oh My Pi share a format, and can share a folder. Only Oh My Pi's files
/// start with a title.
fn pi_family(path: &Path, fallback: i64) -> Option<Vec<RawParsedEvent>> {
    let text = fs::read_to_string(path).ok()?;
    let mut lines = json_lines(&text).peekable();
    let titled = lines.peek().is_some_and(|line| line["type"] == "title");
    let source_id = if titled || path.starts_with(omp_agent_dir()) {
        OMP
    } else {
        PI
    };
    let events = lines.filter_map(|line| {
        let carrier = match line["type"].as_str()? {
            "message"
                if matches!(
                    line["message"]["role"].as_str(),
                    Some("assistant" | "toolResult")
                ) =>
            {
                &line["message"]
            }
            "compaction" | "branch_summary" | "model_usage" => &line,
            _ => return None,
        };
        let usage = carrier.get("usage")?;
        let written = count(usage, "cacheWrite");
        let ts = millis(&line["timestamp"]).or_else(|| millis(&carrier["timestamp"]));
        let failed = matches!(carrier["stopReason"].as_str(), Some("error" | "aborted"));
        // Entry IDs are short, so they are only unique together with their time.
        let id = line["id"]
            .as_str()
            .map_or(0, |id| hash(&(id, line["timestamp"].to_string())));
        Some(RawParsedEvent {
            ts: ts.unwrap_or(fallback),
            source_id,
            id,
            provider: name(&carrier["provider"]).unwrap_or_else(|| "Session logs".into()),
            model: name(&carrier["responseModel"])
                .or_else(|| name(&carrier["model"]))
                .unwrap_or_else(|| "unknown".into()),
            fresh_input: count(usage, "input") + written,
            written,
            cached_input: count(usage, "cacheRead"),
            output_tokens: count(usage, "output"),
            failed: failed as u32,
            status: if failed { 500 } else { 200 },
            ..RawParsedEvent::default()
        })
    });
    Some(events.filter(|e| !is_empty(e)).collect())
}

fn kimi_code(path: &Path, fallback: i64) -> Option<Vec<RawParsedEvent>> {
    let text = fs::read_to_string(path).ok()?;
    let counts = |usage: &Value| {
        [
            "inputOther",
            "output",
            "inputCacheRead",
            "inputCacheCreation",
        ]
        .map(|f| count(usage, f))
    };
    // The model is only in a separate record, which comes just before its step ends.
    let mut models: Vec<([u64; 4], Option<String>)> = Vec::new();
    let mut last_model: Option<String> = None;
    let mut out = Vec::new();
    for line in json_lines(&text) {
        let kind = line["type"].as_str().unwrap_or("");
        let event = &line["event"];
        let (id, usage) = match kind {
            "usage.record" => {
                let model = name(&line["model"]).filter(|m| m != "agent-loop" && m != "unknown");
                last_model = model.clone().or(last_model);
                models.push((counts(&line["usage"]), model));
                continue;
            }
            "context.append_loop_event" if event["type"] == "step.begin" => {
                models.clear();
                continue;
            }
            "context.append_loop_event" if event["type"] == "step.end" => {
                (&event["messageId"], &event["usage"])
            }
            "agent.message.appended" | "human.agent.message.appended"
                if line["message"]["message"]["role"] == "assistant" =>
            {
                let meta = &line["message"]["meta"];
                (&meta["messageId"], &meta["usage"])
            }
            _ => continue,
        };
        let numbers = counts(usage);
        let [fresh, output, cached, written] = numbers;
        let model = models
            .iter()
            .find(|(n, _)| *n == numbers)
            .and_then(|(_, m)| m.clone());
        out.push(RawParsedEvent {
            ts: millis(&line["time"]).unwrap_or(fallback),
            source_id: KIMI,
            id: text_id(Some(id)),
            model: model
                .or_else(|| last_model.clone())
                .unwrap_or_else(|| "unknown".into()),
            fresh_input: fresh + written,
            written,
            cached_input: cached,
            output_tokens: output,
            ..RawParsedEvent::default()
        });
    }
    out.retain(|e| !is_empty(e));
    Some(out)
}

/// One event per model used in a Grok turn. Its input includes the cached part.
fn grok_turn(ts: i64, turn: &str, usage: &Value) -> Vec<RawParsedEvent> {
    let one = |model: &str, n: &Value| {
        let input = count(n, "inputTokens");
        let cached = count(n, "cachedReadTokens").min(input);
        RawParsedEvent {
            ts,
            source_id: GROK,
            id: if turn.is_empty() {
                0
            } else {
                hash(&(turn, model))
            },
            model: model.to_string(),
            fresh_input: input - cached,
            cached_input: cached,
            output_tokens: count(n, "outputTokens"),
            requests: count(n, "modelCalls").clamp(1, u32::MAX as u64) as u32,
            ..RawParsedEvent::default()
        }
    };
    let mut events: Vec<_> = match usage["modelUsage"].as_object() {
        Some(models) if !models.is_empty() => models.iter().map(|(m, n)| one(m, n)).collect(),
        _ => vec![one("unknown", usage)],
    };
    events.retain(|e| !is_empty(e));
    events
}

fn grok_updates(path: &Path, fallback: i64) -> Option<Vec<RawParsedEvent>> {
    let text = fs::read_to_string(path).ok()?;
    let turns = json_lines(&text).filter_map(|line| {
        let update = &line["params"]["update"];
        if update["sessionUpdate"] != "turn_completed" || !update["usage"].is_object() {
            return None;
        }
        let ts = millis(&line["timestamp"]).unwrap_or(fallback);
        Some(grok_turn(
            ts,
            update["prompt_id"].as_str().unwrap_or(""),
            &update["usage"],
        ))
    });
    Some(turns.flatten().collect())
}

/// Grok Build 2 keeps all turns of a chat in one file. Forks repeat their parent's
/// turns with the same IDs; chats taken over from version 1 repeat its log.
fn grok_host(path: &Path, fallback: i64) -> Option<Vec<RawParsedEvent>> {
    let file: Value = serde_json::from_str(&fs::read_to_string(path).ok()?).ok()?;
    let folder = path.parent()?;
    let beside = |name: &str| fs::read_to_string(folder.join(name)).ok();
    let moved_in = beside("grok-imported-created-at").and_then(|_| {
        let meta: Value = serde_json::from_str(&beside("meta.json")?).ok()?;
        millis(&meta["createdAtMs"])
    });
    let turns = file["turns"].as_array()?.iter().filter_map(|turn| {
        let ts = millis(&turn["endedAt"]).unwrap_or(fallback);
        if moved_in.is_some_and(|start| ts < start) {
            return None;
        }
        let usage = if turn["usage"].is_object() {
            &turn["usage"]
        } else {
            turn
        };
        Some(grok_turn(ts, turn["turnId"].as_str().unwrap_or(""), usage))
    });
    Some(turns.flatten().collect())
}

/// Opens an app's database without ever changing it.
pub fn open_read_only(path: &Path) -> Option<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = Connection::open_with_flags(path, flags).ok()?;
    db.busy_timeout(std::time::Duration::from_secs(2)).ok()?;
    Some(db)
}

pub fn rows<T>(
    db: &Connection,
    sql: &str,
    read: impl FnMut(&Row) -> rusqlite::Result<T>,
) -> Option<Vec<T>> {
    let mut query = db.prepare(sql).ok()?;
    let events = query
        .query_map([], read)
        .ok()?
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    Some(events)
}

pub fn has_table(db: &Connection, table: &str) -> Option<bool> {
    db.prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1")
        .ok()?
        .exists([table])
        .ok()
}

/// A number that may be missing, fractional or negative.
pub fn number(row: &Row, i: usize) -> rusqlite::Result<u64> {
    Ok(row.get::<_, Option<f64>>(i)?.unwrap_or(0.0).max(0.0) as u64)
}

/// OpenCode moved its chats to new tables and kept the old ones, with the same IDs.
fn opencode(path: &Path, _: i64) -> Option<Vec<RawParsedEvent>> {
    let db = open_read_only(path)?;
    let mut out = Vec::new();
    for (table, of_assistant, model, provider) in [
        (
            "message",
            "json_extract(data, '$.role') = 'assistant'",
            "$.modelID",
            "$.providerID",
        ),
        (
            "session_message",
            "type = 'assistant'",
            "$.model.id",
            "$.model.providerID",
        ),
    ] {
        if !has_table(&db, table)? {
            continue;
        }
        let sql = format!(
            "SELECT id, time_created, json_extract(data, '{model}'), json_extract(data, '{provider}'),
                json_extract(data, '$.tokens.input'), json_extract(data, '$.tokens.output'),
                json_extract(data, '$.tokens.reasoning'), json_extract(data, '$.tokens.cache.read'),
                json_extract(data, '$.tokens.cache.write')
             FROM {table} WHERE json_valid(data) AND {of_assistant}"
        );
        out.extend(rows(&db, &sql, |r| {
            let written = number(r, 8)?;
            let text = |i: usize| {
                r.get::<_, Option<String>>(i)
                    .map(|s| s.filter(|s| !s.is_empty()))
            };
            Ok(RawParsedEvent {
                ts: r.get::<_, i64>(1)? / 1000,
                source_id: OPENCODE,
                id: hash(&r.get::<_, String>(0)?),
                model: text(2)?.unwrap_or_else(|| "unknown".into()),
                provider: text(3)?.unwrap_or_else(|| "Session logs".into()),
                fresh_input: number(r, 4)? + written,
                written,
                cached_input: number(r, 7)?,
                output_tokens: number(r, 5)? + number(r, 6)?,
                ..RawParsedEvent::default()
            })
        })?);
    }
    out.retain(|e| !is_empty(e));
    Some(out)
}

fn mcode(path: &Path, _: i64) -> Option<Vec<RawParsedEvent>> {
    let db = open_read_only(path)?;
    if !has_table(&db, "local_runtime_token_usage")? {
        return Some(Vec::new());
    }
    let sql = "SELECT id, ts, model, input_tokens, output_tokens, reasoning_tokens,
        cache_read_tokens, cache_write_tokens FROM local_runtime_token_usage";
    let mut out = rows(&db, sql, |r| {
        let written = number(r, 7)?;
        let model: Option<String> = r.get(2)?;
        let model = model
            .as_deref()
            .map(|m| m.split_once('/').map_or(m, |(_, model)| model));
        Ok(RawParsedEvent {
            ts: r.get::<_, i64>(1)? / 1000,
            source_id: MCODE,
            id: hash(&r.get::<_, i64>(0)?),
            model: model.unwrap_or("unknown").to_string(),
            fresh_input: number(r, 3)? + written,
            written,
            cached_input: number(r, 6)?,
            output_tokens: number(r, 4)? + number(r, 5)?,
            ..RawParsedEvent::default()
        })
    })?;
    out.retain(|e| !is_empty(e));
    Some(out)
}
