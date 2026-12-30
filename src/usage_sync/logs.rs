//! Readers for the logs Exo has always counted: Codex, Claude, Gemini and its own.

use super::{hash, ProxyEventRecord, RawParsedEvent, CLAUDE, CODEX, GEMINI, PROXY};
use chrono::DateTime;
use serde_json::Value;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

pub fn count(v: &Value, field: &str) -> u64 {
    v.get(field).and_then(Value::as_u64).unwrap_or(0)
}

/// An event's identity from an ID in the log; 0 when it has none.
pub fn text_id(v: Option<&Value>) -> u64 {
    v.and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map_or(0, |s| hash(&s))
}

/// Which chat a Codex file belongs to, and which one it was forked from.
#[derive(Default)]
struct Thread {
    id: u64,
    parent: u64,
}

impl Thread {
    fn from_line(line: &str) -> Self {
        let line: Value = serde_json::from_str(line).unwrap_or_default();
        let meta = &line["payload"];
        if line["type"] != "session_meta" {
            return Self::default();
        }
        let parent = text_id(meta.get("forked_from_id"));
        Thread {
            id: text_id(meta.get("id")),
            parent: if parent != 0 {
                parent
            } else {
                text_id(meta.get("parent_thread_id"))
            },
        }
    }
}

pub fn collect_files_by_ext(dir: &Path, ext: &str, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 7 || !dir.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_files_by_ext(&p, ext, out, depth + 1);
        } else if p
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.eq_ignore_ascii_case(ext))
            .unwrap_or(false)
        {
            out.push(p);
        }
    }
}

pub fn parse_ts_from_value(v: &Value, fallback_ts: i64) -> i64 {
    if let Some(s) = v.get("timestamp").and_then(|x| x.as_str()) {
        if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
            return dt.timestamp();
        }
    }
    if let Some(n) = v.get("ts").and_then(|x| x.as_i64()) {
        return if n > 10_000_000_000 { n / 1000 } else { n };
    }
    fallback_ts
}

/// Zero-per-line-allocation streaming Codex JSONL parser (reuses a single line buffer).
pub fn codex(path: &Path, fallback_ts: i64) -> Vec<RawParsedEvent> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let mut reader = BufReader::with_capacity(32 * 1024, file);
    let mut line = String::with_capacity(4096);
    let mut events = Vec::new();
    let mut current_model = String::from("codex");
    let mut prev_total_in: u64 = 0;
    let mut prev_total_cached: u64 = 0;
    let mut prev_total_out: u64 = 0;
    let mut saw_total = false;
    let mut last_user_ts_ms: Option<i64> = None;
    let mut thread = Thread::default();

    loop {
        line.clear();
        let Ok(n) = reader.read_line(&mut line) else {
            break;
        };
        if n == 0 {
            break;
        }
        if line.contains("\"session_meta\"") && thread.id == 0 {
            thread = Thread::from_line(&line);
        }
        let has_model = line.contains("\"model\"");
        let has_tok = line.contains("token_count") || line.contains("input_tokens");
        let has_user = line.contains("user_message");
        if !has_model && !has_tok && !has_user {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };

        if has_user {
            let ptype = v
                .get("payload")
                .and_then(|p| p.get("type"))
                .and_then(|x| x.as_str());
            if ptype == Some("user_message") {
                if let Some(s) = v.get("timestamp").and_then(|x| x.as_str()) {
                    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
                        last_user_ts_ms = Some(dt.timestamp_millis());
                    }
                }
            }
        }

        if has_model {
            if let Some(m) = v
                .get("payload")
                .and_then(|p| p.get("model"))
                .and_then(|x| x.as_str())
                .or_else(|| v.get("model").and_then(|x| x.as_str()))
            {
                let trimmed = m.trim();
                if !trimmed.is_empty() {
                    current_model.clear();
                    current_model.push_str(trimmed);
                }
            }
        }

        if !has_tok {
            continue;
        }

        let is_token_count = v.get("type").and_then(|x| x.as_str()) == Some("event_msg")
            && v.get("payload")
                .and_then(|p| p.get("type"))
                .and_then(|x| x.as_str())
                == Some("token_count");

        if is_token_count {
            let Some(info) = v.get("payload").and_then(|p| p.get("info")) else {
                continue;
            };
            if info.is_null() {
                continue;
            }
            let ts = parse_ts_from_value(&v, fallback_ts);

            let mut total_id = None;
            let (raw_in, raw_cached, raw_out) = if let Some(tot) = info.get("total_token_usage") {
                let ti = tot
                    .get("input_tokens")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0);
                let tc = tot
                    .get("cached_input_tokens")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0);
                let to = tot
                    .get("output_tokens")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0);
                if saw_total
                    && ti == prev_total_in
                    && tc == prev_total_cached
                    && to == prev_total_out
                {
                    continue;
                }
                let di = if saw_total && ti >= prev_total_in {
                    ti - prev_total_in
                } else {
                    info.get("last_token_usage")
                        .and_then(|l| l.get("input_tokens"))
                        .and_then(|x| x.as_u64())
                        .unwrap_or(ti)
                };
                let dc = if saw_total && tc >= prev_total_cached {
                    tc - prev_total_cached
                } else {
                    info.get("last_token_usage")
                        .and_then(|l| l.get("cached_input_tokens"))
                        .and_then(|x| x.as_u64())
                        .unwrap_or(tc)
                };
                let dout = if saw_total && to >= prev_total_out {
                    to - prev_total_out
                } else {
                    info.get("last_token_usage")
                        .and_then(|l| l.get("output_tokens"))
                        .and_then(|x| x.as_u64())
                        .unwrap_or(to)
                };
                prev_total_in = ti;
                prev_total_cached = tc;
                prev_total_out = to;
                saw_total = true;
                total_id = Some(hash(&(ti, tc, to)));
                (di, dc, dout)
            } else if let Some(last) = info.get("last_token_usage") {
                let di = last
                    .get("input_tokens")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0);
                let dc = last
                    .get("cached_input_tokens")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0);
                let dout = last
                    .get("output_tokens")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0);
                (di, dc, dout)
            } else {
                continue;
            };

            if raw_in == 0 && raw_out == 0 && raw_cached == 0 {
                continue;
            }
            let cached = raw_cached.min(raw_in);
            let fresh = raw_in.saturating_sub(cached);
            let mut est_ttft_ms = 0u32;
            if let (Some(u_ms), Some(s)) =
                (last_user_ts_ms, v.get("timestamp").and_then(|x| x.as_str()))
            {
                if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
                    let diff = dt.timestamp_millis() - u_ms;
                    if diff > 100 && diff < 600_000 {
                        est_ttft_ms = diff as u32;
                    }
                }
            }
            events.push(RawParsedEvent {
                ts,
                source_id: CODEX,
                // A fork's file starts with its parent's requests.
                id: total_id.map_or(0, |total| hash(&(thread.id, total))),
                copy_of: total_id
                    .filter(|_| thread.parent != 0)
                    .map_or(0, |total| hash(&(thread.parent, total))),
                provider: "Session logs".to_string(),
                model: current_model.clone(),
                fresh_input: fresh,
                cached_input: cached,
                output_tokens: raw_out,
                ttft_ms: est_ttft_ms,
                ..RawParsedEvent::default()
            });
        }
    }
    events
}

pub fn claude(path: &Path, fallback_ts: i64) -> Vec<RawParsedEvent> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let mut reader = BufReader::with_capacity(32 * 1024, file);
    let mut line = String::with_capacity(4096);
    let mut events = Vec::new();

    loop {
        line.clear();
        let Ok(n) = reader.read_line(&mut line) else {
            break;
        };
        if n == 0 {
            break;
        }
        if !line.contains("\"usage\"") || !line.contains("input_tokens") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(msg) = v.get("message") else {
            continue;
        };
        let Some(usage) = msg.get("usage") else {
            continue;
        };
        let model = msg
            .get("model")
            .and_then(|x| x.as_str())
            .unwrap_or("claude")
            .trim()
            .to_string();
        let written = count(usage, "cache_creation_input_tokens");
        let fresh = usage
            .get("input_tokens")
            .and_then(|x| x.as_u64())
            .unwrap_or(0)
            + written;
        let cached = usage
            .get("cache_read_input_tokens")
            .and_then(|x| x.as_u64())
            .unwrap_or(0);
        let out_t = usage
            .get("output_tokens")
            .and_then(|x| x.as_u64())
            .unwrap_or(0);
        if fresh == 0 && cached == 0 && out_t == 0 {
            continue;
        }
        let ts = parse_ts_from_value(&v, fallback_ts);
        events.push(RawParsedEvent {
            ts,
            source_id: CLAUDE,
            id: text_id(msg.get("id")),
            written,
            provider: "Session logs".to_string(),
            model,
            fresh_input: fresh,
            cached_input: cached,
            output_tokens: out_t,
            ..RawParsedEvent::default()
        });
    }
    events
}

pub fn gemini(path: &Path, fallback_ts: i64) -> Vec<RawParsedEvent> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let reader = BufReader::with_capacity(32 * 1024, file);
    let Ok(v) = serde_json::from_reader::<_, Value>(reader) else {
        return Vec::new();
    };
    let Some(msgs) = v.get("messages").and_then(|x| x.as_array()) else {
        return Vec::new();
    };
    let mut events = Vec::new();
    for msg in msgs {
        let Some(tok) = msg.get("tokens") else {
            continue;
        };
        let raw_in = tok.get("input").and_then(|x| x.as_u64()).unwrap_or(0);
        let raw_cached = tok.get("cached").and_then(|x| x.as_u64()).unwrap_or(0);
        let raw_out = tok.get("output").and_then(|x| x.as_u64()).unwrap_or(0)
            + tok.get("thoughts").and_then(|x| x.as_u64()).unwrap_or(0);
        if raw_in == 0 && raw_cached == 0 && raw_out == 0 {
            continue;
        }
        let model = msg
            .get("model")
            .and_then(|x| x.as_str())
            .unwrap_or("gemini")
            .trim()
            .to_string();
        let ts = parse_ts_from_value(msg, fallback_ts);
        let cached = raw_cached.min(raw_in);
        let fresh = raw_in.saturating_sub(cached);
        events.push(RawParsedEvent {
            ts,
            source_id: GEMINI,
            id: text_id(msg.get("id")),
            provider: "Session logs".to_string(),
            model,
            fresh_input: fresh,
            cached_input: cached,
            output_tokens: raw_out,
            ..RawParsedEvent::default()
        });
    }
    events
}

pub fn proxy(path: &Path) -> Vec<RawParsedEvent> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let mut reader = BufReader::with_capacity(32 * 1024, file);
    let mut line = String::with_capacity(512);
    let mut events = Vec::new();
    loop {
        line.clear();
        let Ok(n) = reader.read_line(&mut line) else {
            break;
        };
        if n == 0 {
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(rec) = serde_json::from_str::<ProxyEventRecord>(&line) {
            events.push(RawParsedEvent {
                ts: rec.ts,
                id: rec.event_id,
                source_id: PROXY,
                provider: rec.provider,
                model: rec.model,
                fresh_input: rec.fresh_input,
                cached_input: rec.cached_input,
                output_tokens: rec.output_tokens,
                ttft_ms: rec.ttft_ms.min(u32::MAX as u64) as u32,
                status: rec.status,
                failed: (rec.status != 200) as u32,
                written: rec.cache_written.min(rec.fresh_input),
                ..RawParsedEvent::default()
            });
        }
    }
    events
}
