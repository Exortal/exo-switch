use crate::config::data_dir;
use chrono::{
    DateTime, Datelike, Duration as ChronoDuration, Local, NaiveDate, NaiveDateTime, TimeZone,
    Timelike,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

/// Disk-serialized proxy event (append-only JSONL).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ProxyEventRecord {
    ts: i64,
    source: String,
    provider: String,
    model: String,
    fresh_input: u64,
    cached_input: u64,
    output_tokens: u64,
    ttft_ms: u64,
    status: u16,
    cost: f64,
}

/// Ultra-compact in-memory event (48 bytes, Copy, ZERO heap allocations per event).
/// 30,000 events occupy ~1.4 MB flat RAM vs ~18 MB with heap Strings.
#[derive(Debug, Clone, Copy)]
struct CompactEvent {
    ts: i64,
    fresh_input: u64,
    cached_input: u64,
    output_tokens: u64,
    cost_micros: u64, // USD * 1_000_000 (exact to $0.000001)
    ttft_ms: u32,
    provider_id: u16,
    model_id: u16,
    status: u16,
    source_id: u8, // 0=Exo Proxy, 1=Codex, 2=Claude, 3=Gemini
}

#[derive(Debug, Clone, Default)]
struct StringInterner {
    items: Vec<String>,
    index: HashMap<String, u16>,
}

impl StringInterner {
    fn intern(&mut self, s: &str) -> u16 {
        if let Some(&id) = self.index.get(s) {
            return id;
        }
        let id = self.items.len().min(u16::MAX as usize) as u16;
        if (id as usize) == self.items.len() {
            let owned = s.to_string();
            self.index.insert(owned.clone(), id);
            self.items.push(owned);
        }
        id
    }

    #[inline]
    fn resolve(&self, id: u16) -> &str {
        self.items
            .get(id as usize)
            .map(|s| s.as_str())
            .unwrap_or("unknown")
    }
}

#[inline]
fn source_name(id: u8) -> &'static str {
    match id {
        0 => "Exo Proxy",
        1 => "Codex",
        2 => "Claude",
        3 => "Gemini",
        _ => "Session",
    }
}

#[inline]
fn source_id_from_str(s: &str) -> u8 {
    if s.eq_ignore_ascii_case("Exo Proxy") {
        0
    } else if s.eq_ignore_ascii_case("Codex") {
        1
    } else if s.eq_ignore_ascii_case("Claude") {
        2
    } else if s.eq_ignore_ascii_case("Gemini") {
        3
    } else {
        1
    }
}

/// Temporary parsed record before interning into CompactEvent.
struct RawParsedEvent {
    ts: i64,
    source_id: u8,
    provider: String,
    model: String,
    fresh_input: u64,
    cached_input: u64,
    output_tokens: u64,
    ttft_ms: u32,
    status: u16,
    cost_micros: u64,
}

#[derive(Debug)]
struct CachedFile {
    mtime_secs: u64,
    len: u64,
    events: Vec<CompactEvent>,
}

#[derive(Debug, Default)]
pub struct UsageSyncStore {
    inner: Mutex<UsageSyncInner>,
}

#[derive(Debug)]
struct UsageSyncInner {
    providers: StringInterner,
    models: StringInterner,
    file_cache: HashMap<PathBuf, CachedFile>,
    all_events: Arc<Vec<CompactEvent>>,
    files_scanned: usize,
    last_sync_secs: i64,
    last_sync_label: String,
}

impl Default for UsageSyncInner {
    fn default() -> Self {
        Self {
            providers: StringInterner::default(),
            models: StringInterner::default(),
            file_cache: HashMap::new(),
            all_events: Arc::new(Vec::new()),
            files_scanned: 0,
            last_sync_secs: 0,
            last_sync_label: String::new(),
        }
    }
}

#[derive(Debug, Deserialize, Default)]
pub struct UsageQuery {
    #[serde(default)]
    pub range: String,
    #[serde(default)]
    pub start: String,
    #[serde(default)]
    pub end: String,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub status: String,
}

pub fn proxy_events_log_path() -> PathBuf {
    data_dir().join("proxy_events.jsonl")
}

/// Append a completed live Exo Switch proxy inference event to persistent JSONL storage.
pub fn append_proxy_event(
    provider: &str,
    model: &str,
    input_tokens: u64,
    cached_tokens: u64,
    output_tokens: u64,
    ttft_ms: u64,
    status: u16,
) {
    let cached = cached_tokens.min(input_tokens);
    let fresh = input_tokens.saturating_sub(cached);
    let cost = estimate_cost(model, fresh, cached, output_tokens);
    let ev = ProxyEventRecord {
        ts: Local::now().timestamp(),
        source: "Exo Proxy".to_string(),
        provider: provider.to_string(),
        model: if model.trim().is_empty() {
            "unknown".to_string()
        } else {
            model.trim().to_string()
        },
        fresh_input: fresh,
        cached_input: cached,
        output_tokens,
        ttft_ms,
        status,
        cost,
    };
    let path = proxy_events_log_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(line) = serde_json::to_string(&ev) {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(f, "{}", line);
        }
    }
}

pub fn clear_proxy_events_log() {
    let _ = fs::remove_file(proxy_events_log_path());
}

/// Estimate USD cost for a request based on model family (per 1M tokens: fresh_in, cached_in, out).
pub fn estimate_cost(model: &str, fresh_in: u64, cached_in: u64, out: u64) -> f64 {
    let m = model.to_lowercase();
    let (in_rate, cache_rate, out_rate) = if m.contains("opus") {
        (15.0, 1.5, 75.0)
    } else if m.contains("sonnet") {
        (3.0, 0.3, 15.0)
    } else if m.contains("haiku") {
        (0.8, 0.08, 4.0)
    } else if m.contains("gpt-6") || m.contains("astra") {
        (2.5, 0.25, 10.0)
    } else if m.contains("gpt-5") && m.contains("mini") {
        (0.25, 0.025, 2.0)
    } else if m.contains("gpt-5") {
        (1.25, 0.125, 10.0)
    } else if m.contains("o3") || m.contains("o1") {
        (2.0, 0.5, 8.0)
    } else if m.contains("o4-mini") || m.contains("gpt-4o-mini") {
        (0.15, 0.075, 0.6)
    } else if m.contains("gpt-4o") {
        (2.5, 1.25, 10.0)
    } else if m.contains("deepseek") && m.contains("r1") {
        (0.55, 0.14, 2.19)
    } else if m.contains("deepseek") {
        (0.27, 0.07, 1.1)
    } else if m.contains("gemini") && m.contains("pro") {
        (1.25, 0.31, 10.0)
    } else if m.contains("gemini") {
        (0.15, 0.0375, 0.6)
    } else {
        (2.0, 0.2, 8.0)
    };
    (fresh_in as f64 * in_rate + cached_in as f64 * cache_rate + out as f64 * out_rate)
        / 1_000_000.0
}

#[inline]
fn usd_to_micros(v: f64) -> u64 {
    if v <= 0.0 || !v.is_finite() {
        0
    } else {
        (v * 1_000_000.0).round() as u64
    }
}

fn collect_files_by_ext(dir: &Path, ext: &str, out: &mut Vec<PathBuf>, depth: usize) {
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

fn collect_jsonl_files(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    collect_files_by_ext(dir, "jsonl", out, depth);
}

fn file_sig(path: &Path) -> Option<(u64, u64)> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Some((mtime, meta.len()))
}

fn parse_ts_from_value(v: &Value, fallback_ts: i64) -> i64 {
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
fn parse_codex_session_jsonl(path: &Path, fallback_ts: i64) -> Vec<RawParsedEvent> {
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

    loop {
        line.clear();
        let Ok(n) = reader.read_line(&mut line) else {
            break;
        };
        if n == 0 {
            break;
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
            let cost_micros = usd_to_micros(estimate_cost(&current_model, fresh, cached, raw_out));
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
                source_id: 1,
                provider: "Session logs".to_string(),
                model: current_model.clone(),
                fresh_input: fresh,
                cached_input: cached,
                output_tokens: raw_out,
                ttft_ms: est_ttft_ms,
                status: 200,
                cost_micros,
            });
        }
    }
    events
}

fn parse_claude_session_jsonl(path: &Path, fallback_ts: i64) -> Vec<RawParsedEvent> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let mut reader = BufReader::with_capacity(32 * 1024, file);
    let mut line = String::with_capacity(4096);
    let mut events = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();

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
        if let Some(mid) = msg.get("id").and_then(|x| x.as_str()) {
            if !seen_ids.insert(mid.to_string()) {
                continue;
            }
        }
        let model = msg
            .get("model")
            .and_then(|x| x.as_str())
            .unwrap_or("claude")
            .trim()
            .to_string();
        let fresh = usage
            .get("input_tokens")
            .and_then(|x| x.as_u64())
            .unwrap_or(0)
            + usage
                .get("cache_creation_input_tokens")
                .and_then(|x| x.as_u64())
                .unwrap_or(0);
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
        let cost_micros = usd_to_micros(estimate_cost(&model, fresh, cached, out_t));
        events.push(RawParsedEvent {
            ts,
            source_id: 2,
            provider: "Session logs".to_string(),
            model,
            fresh_input: fresh,
            cached_input: cached,
            output_tokens: out_t,
            ttft_ms: 0,
            status: 200,
            cost_micros,
        });
    }
    events
}

fn parse_gemini_session_json(path: &Path, fallback_ts: i64) -> Vec<RawParsedEvent> {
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
        let cost_micros = usd_to_micros(estimate_cost(&model, fresh, cached, raw_out));
        events.push(RawParsedEvent {
            ts,
            source_id: 3,
            provider: "Session logs".to_string(),
            model,
            fresh_input: fresh,
            cached_input: cached,
            output_tokens: raw_out,
            ttft_ms: 0,
            status: 200,
            cost_micros,
        });
    }
    events
}

fn parse_proxy_events_jsonl(path: &Path) -> Vec<RawParsedEvent> {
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
                source_id: source_id_from_str(&rec.source),
                provider: rec.provider,
                model: rec.model,
                fresh_input: rec.fresh_input,
                cached_input: rec.cached_input,
                output_tokens: rec.output_tokens,
                ttft_ms: rec.ttft_ms.min(u32::MAX as u64) as u32,
                status: rec.status,
                cost_micros: usd_to_micros(rec.cost),
            });
        }
    }
    events
}

impl UsageSyncStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Scans local Codex/Claude/Gemini session logs + Exo Switch proxy logs using mtime caching.
    /// Zero full-cache cloning and zero per-event heap String allocations.
    pub fn sync_if_needed(&self, force: bool) -> (usize, usize, String) {
        let now_ts = Local::now().timestamp();
        let existing_sigs: HashMap<PathBuf, (u64, u64)> = {
            let guard = self.inner.lock().unwrap();
            if !force && guard.last_sync_secs > 0 && now_ts - guard.last_sync_secs < 15 {
                return (
                    guard.files_scanned,
                    guard.all_events.len(),
                    guard.last_sync_label.clone(),
                );
            }
            guard
                .file_cache
                .iter()
                .map(|(k, v)| (k.clone(), (v.mtime_secs, v.len)))
                .collect()
        };

        let mut codex_files = Vec::new();
        let mut claude_files = Vec::new();
        let mut gemini_files = Vec::new();
        if let Some(home) = dirs::home_dir() {
            let codex_home = std::env::var("CODEX_HOME")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".codex"));
            collect_jsonl_files(&codex_home.join("sessions"), &mut codex_files, 0);
            collect_jsonl_files(&codex_home.join("archived_sessions"), &mut codex_files, 0);

            let claude_home = std::env::var("CLAUDE_CONFIG_DIR")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".claude"));
            collect_jsonl_files(&claude_home.join("projects"), &mut claude_files, 0);
            collect_jsonl_files(
                &home.join(".config").join("claude").join("projects"),
                &mut claude_files,
                0,
            );

            collect_files_by_ext(
                &home.join(".gemini").join("tmp"),
                "json",
                &mut gemini_files,
                0,
            );
        }
        let proxy_path = proxy_events_log_path();

        let mut active_paths: HashSet<PathBuf> = HashSet::new();
        let mut parsed_updates: Vec<(PathBuf, u64, u64, Vec<RawParsedEvent>)> = Vec::new();
        let mut files_scanned = 0usize;

        for p in codex_files {
            if let Some((mtime, len)) = file_sig(&p) {
                files_scanned += 1;
                active_paths.insert(p.clone());
                if existing_sigs.get(&p) != Some(&(mtime, len)) {
                    let evs = parse_codex_session_jsonl(&p, mtime as i64);
                    parsed_updates.push((p, mtime, len, evs));
                }
            }
        }

        for p in claude_files {
            if let Some((mtime, len)) = file_sig(&p) {
                files_scanned += 1;
                active_paths.insert(p.clone());
                if existing_sigs.get(&p) != Some(&(mtime, len)) {
                    let evs = parse_claude_session_jsonl(&p, mtime as i64);
                    parsed_updates.push((p, mtime, len, evs));
                }
            }
        }

        for p in gemini_files {
            let is_sess = p
                .file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.starts_with("session-"))
                .unwrap_or(false);
            if !is_sess {
                continue;
            }
            if let Some((mtime, len)) = file_sig(&p) {
                files_scanned += 1;
                active_paths.insert(p.clone());
                if existing_sigs.get(&p) != Some(&(mtime, len)) {
                    let evs = parse_gemini_session_json(&p, mtime as i64);
                    parsed_updates.push((p, mtime, len, evs));
                }
            }
        }

        if let Some((mtime, len)) = file_sig(&proxy_path) {
            files_scanned += 1;
            active_paths.insert(proxy_path.clone());
            if existing_sigs.get(&proxy_path) != Some(&(mtime, len)) {
                let evs = parse_proxy_events_jsonl(&proxy_path);
                parsed_updates.push((proxy_path.clone(), mtime, len, evs));
            }
        }

        let mut guard = self.inner.lock().unwrap();
        let had_deleted = guard.file_cache.keys().any(|k| !active_paths.contains(k));
        let changed = !parsed_updates.is_empty() || had_deleted || guard.last_sync_secs == 0;

        if changed {
            guard.file_cache.retain(|k, _| active_paths.contains(k));

            for (path, mtime, len, raw_list) in parsed_updates {
                let mut compact = Vec::with_capacity(raw_list.len());
                for r in raw_list {
                    let provider_id = guard.providers.intern(&r.provider);
                    let model_id = guard.models.intern(&r.model);
                    compact.push(CompactEvent {
                        ts: r.ts,
                        fresh_input: r.fresh_input,
                        cached_input: r.cached_input,
                        output_tokens: r.output_tokens,
                        cost_micros: r.cost_micros,
                        ttft_ms: r.ttft_ms,
                        provider_id,
                        model_id,
                        status: r.status,
                        source_id: r.source_id,
                    });
                }
                compact.shrink_to_fit();
                guard.file_cache.insert(
                    path,
                    CachedFile {
                        mtime_secs: mtime,
                        len,
                        events: compact,
                    },
                );
            }

            // Build lookup index of proxy events for deduplication against session logs
            let mut proxy_index: HashMap<u64, Vec<i64>> = HashMap::new();
            if let Some(pf) = guard.file_cache.get(&proxy_path) {
                for pe in &pf.events {
                    if pe.output_tokens > 0 {
                        proxy_index.entry(pe.output_tokens).or_default().push(pe.ts);
                    }
                }
            }

            let est_cap: usize = guard.file_cache.values().map(|c| c.events.len()).sum();
            let mut merged: Vec<CompactEvent> = Vec::with_capacity(est_cap);
            for (p, cf) in &guard.file_cache {
                if p == &proxy_path {
                    merged.extend_from_slice(&cf.events);
                } else {
                    for &ev in &cf.events {
                        let is_dup = ev.output_tokens > 0
                            && proxy_index
                                .get(&ev.output_tokens)
                                .map(|ts_list| ts_list.iter().any(|&pts| (pts - ev.ts).abs() <= 4))
                                .unwrap_or(false);
                        if !is_dup {
                            merged.push(ev);
                        }
                    }
                }
            }

            merged.sort_unstable_by(|a, b| b.ts.cmp(&a.ts));
            merged.shrink_to_fit();
            guard.all_events = Arc::new(merged);
        }

        let label = Local::now().format("%H:%M:%S").to_string();
        let total = guard.all_events.len();
        guard.files_scanned = files_scanned;
        guard.last_sync_secs = now_ts;
        guard.last_sync_label = label.clone();
        (files_scanned, total, label)
    }

    pub fn query(&self, q: &UsageQuery) -> Value {
        let (files_scanned, total_events, synced_at) = self.sync_if_needed(false);
        // O(1) Arc clone + tiny interner snapshot (only unique provider/model names, ~20 strings)
        let (events_arc, prov_names, model_names) = {
            let guard = self.inner.lock().unwrap();
            (
                Arc::clone(&guard.all_events),
                guard.providers.clone(),
                guard.models.clone(),
            )
        };

        let now = Local::now();
        let today = now.date_naive();
        let range = if q.range.trim().is_empty() {
            "today"
        } else {
            q.range.trim()
        };

        let (start_ts, end_ts, chart_mode, start_date, end_date) = match range {
            "24h" => {
                let s = (now - ChronoDuration::hours(23)).timestamp();
                (
                    s,
                    now.timestamp() + 60,
                    "hourly",
                    today - ChronoDuration::days(1),
                    today,
                )
            }
            "7d" => {
                let sd = today - ChronoDuration::days(6);
                let s = local_start_of_day(sd);
                (s, now.timestamp() + 60, "daily", sd, today)
            }
            "14d" => {
                let sd = today - ChronoDuration::days(13);
                let s = local_start_of_day(sd);
                (s, now.timestamp() + 60, "daily", sd, today)
            }
            "30d" => {
                let sd = today - ChronoDuration::days(29);
                let s = local_start_of_day(sd);
                (s, now.timestamp() + 60, "daily", sd, today)
            }
            "all" => {
                let sd = today - ChronoDuration::days(370);
                (0i64, now.timestamp() + 60, "heatmap", sd, today)
            }
            "custom" => {
                let sd = parse_date_param(&q.start).unwrap_or(today);
                let ed = parse_date_param(&q.end).unwrap_or(today);
                let (sd, ed) = if sd <= ed { (sd, ed) } else { (ed, sd) };
                let s = local_start_of_day(sd);
                let e = local_end_of_day(ed);
                let span = (ed - sd).num_days();
                let mode = if span <= 0 {
                    "hourly"
                } else if span <= 45 {
                    "daily"
                } else {
                    "heatmap"
                };
                (s, e, mode, sd, ed)
            }
            _ => {
                let s = local_start_of_day(today);
                (s, now.timestamp() + 60, "hourly", today, today)
            }
        };

        let mut avail_providers: BTreeSet<&str> = BTreeSet::new();
        let mut avail_models: BTreeSet<&str> = BTreeSet::new();
        let mut window_events: Vec<&CompactEvent> = Vec::new();
        for ev in events_arc.iter() {
            if ev.ts >= start_ts && ev.ts <= end_ts {
                avail_providers.insert(prov_names.resolve(ev.provider_id));
                avail_models.insert(model_names.resolve(ev.model_id));
                window_events.push(ev);
            }
        }

        let prov_filter = q.provider.trim();
        let model_filter = q.model.trim();
        let status_filter = q.status.trim();

        let mut filtered: Vec<&CompactEvent> = Vec::new();
        let mut total_cost_micros = 0u64;
        let mut total_fresh = 0u64;
        let mut total_cached = 0u64;
        let mut total_out = 0u64;
        let mut total_reqs = 0u64;
        let mut failed_reqs = 0u64;
        let mut ttft_sum = 0u64;
        let mut ttft_cnt = 0u64;

        let mut prov_agg: HashMap<u16, (u64, u64, u64, u64, u64, u64)> = HashMap::new();
        let mut model_agg: HashMap<(u16, u16), (u64, u64, u64, u64, u64, u64)> = HashMap::new();

        for ev in window_events {
            let p_str = prov_names.resolve(ev.provider_id);
            let m_str = model_names.resolve(ev.model_id);
            if !prov_filter.is_empty() && !p_str.eq_ignore_ascii_case(prov_filter) {
                continue;
            }
            if !model_filter.is_empty() && !m_str.eq_ignore_ascii_case(model_filter) {
                continue;
            }
            if status_filter == "ok" && ev.status != 200 {
                continue;
            }
            if status_filter == "failed" && ev.status == 200 {
                continue;
            }
            filtered.push(ev);
            total_reqs += 1;
            if ev.status != 200 {
                failed_reqs += 1;
            }
            total_fresh += ev.fresh_input;
            total_cached += ev.cached_input;
            total_out += ev.output_tokens;
            total_cost_micros += ev.cost_micros;
            if ev.ttft_ms > 0 {
                ttft_sum += ev.ttft_ms as u64;
                ttft_cnt += 1;
            }

            let pe = prov_agg.entry(ev.provider_id).or_insert((0, 0, 0, 0, 0, 0));
            pe.0 += 1;
            pe.1 += ev.fresh_input;
            pe.2 += ev.cached_input;
            pe.3 += ev.output_tokens;
            pe.4 += ev.cost_micros;
            if ev.status != 200 {
                pe.5 += 1;
            }

            let me = model_agg
                .entry((ev.provider_id, ev.model_id))
                .or_insert((0, 0, 0, 0, 0, 0));
            me.0 += 1;
            me.1 += ev.fresh_input;
            me.2 += ev.cached_input;
            me.3 += ev.output_tokens;
            me.4 += ev.cost_micros;
            if ev.status != 200 {
                me.5 += 1;
            }
        }

        let total_cost = total_cost_micros as f64 / 1_000_000.0;
        let total_input = total_fresh + total_cached;
        let total_tokens = total_input + total_out;
        let cache_hit_rate = if total_input > 0 {
            ((total_cached as f64 / total_input as f64) * 1000.0).round() / 10.0
        } else {
            0.0
        };
        let success_rate = if total_reqs > 0 {
            (((total_reqs - failed_reqs) as f64 / total_reqs as f64) * 1000.0).round() / 10.0
        } else {
            100.0
        };
        let avg_ttft_ms = if ttft_cnt > 0 { ttft_sum / ttft_cnt } else { 0 };

        let buckets = build_buckets(&filtered, chart_mode, range, start_date, end_date, now);

        let mut providers_out: Vec<Value> = prov_agg
            .into_iter()
            .map(|(pid, (reqs, fresh, cached, out_t, cost_m, failed))| {
                let tin = fresh + cached;
                let tot = tin + out_t;
                let chr = if tin > 0 {
                    ((cached as f64 / tin as f64) * 1000.0).round() / 10.0
                } else {
                    0.0
                };
                let cost = (cost_m as f64 / 100.0).round() / 10000.0;
                json!({
                    "provider": prov_names.resolve(pid),
                    "requests": reqs,
                    "failed": failed,
                    "fresh_input": fresh,
                    "cached_input": cached,
                    "output_tokens": out_t,
                    "tokens": tot,
                    "cost": cost,
                    "cache_hit_rate": chr,
                })
            })
            .collect();
        providers_out.sort_by(|a, b| {
            b["tokens"]
                .as_u64()
                .unwrap_or(0)
                .cmp(&a["tokens"].as_u64().unwrap_or(0))
        });

        let mut models_out: Vec<Value> = model_agg
            .into_iter()
            .map(
                |((pid, mid), (reqs, fresh, cached, out_t, cost_m, failed))| {
                    let tin = fresh + cached;
                    let tot = tin + out_t;
                    let chr = if tin > 0 {
                        ((cached as f64 / tin as f64) * 1000.0).round() / 10.0
                    } else {
                        0.0
                    };
                    let cost = (cost_m as f64 / 100.0).round() / 10000.0;
                    json!({
                        "provider": prov_names.resolve(pid),
                        "model": model_names.resolve(mid),
                        "requests": reqs,
                        "failed": failed,
                        "fresh_input": fresh,
                        "cached_input": cached,
                        "output_tokens": out_t,
                        "tokens": tot,
                        "cost": cost,
                        "cache_hit_rate": chr,
                    })
                },
            )
            .collect();
        models_out.sort_by(|a, b| {
            b["tokens"]
                .as_u64()
                .unwrap_or(0)
                .cmp(&a["tokens"].as_u64().unwrap_or(0))
        });

        let logs_out: Vec<Value> = filtered
            .iter()
            .take(250)
            .map(|ev| {
                let dt = Local
                    .timestamp_opt(ev.ts, 0)
                    .single()
                    .unwrap_or_else(Local::now);
                let cost = (ev.cost_micros as f64 / 100.0).round() / 10000.0;
                json!({
                    "ts": ev.ts,
                    "time": dt.format("%H:%M:%S").to_string(),
                    "date": dt.format("%Y-%m-%d").to_string(),
                    "source": source_name(ev.source_id),
                    "provider": prov_names.resolve(ev.provider_id),
                    "model": model_names.resolve(ev.model_id),
                    "cost": cost,
                    "fresh_input": ev.fresh_input,
                    "cached_input": ev.cached_input,
                    "output_tokens": ev.output_tokens,
                    "ttft_ms": ev.ttft_ms,
                    "status": ev.status,
                })
            })
            .collect();

        json!({
            "ok": true,
            "range": range,
            "start_date": start_date.format("%Y-%m-%d").to_string(),
            "end_date": end_date.format("%Y-%m-%d").to_string(),
            "chart_mode": chart_mode,
            "summary": {
                "total_cost": (total_cost * 100.0).round() / 100.0,
                "total_requests": total_reqs,
                "failed_requests": failed_reqs,
                "total_tokens": total_tokens,
                "fresh_input": total_fresh,
                "cached_input": total_cached,
                "output_tokens": total_out,
                "cache_hit_rate": cache_hit_rate,
                "avg_ttft_ms": avg_ttft_ms,
                "success_rate": success_rate,
            },
            "buckets": buckets,
            "providers": providers_out,
            "models": models_out,
            "logs": logs_out,
            "filter_options": {
                "providers": avail_providers.into_iter().collect::<Vec<_>>(),
                "models": avail_models.into_iter().collect::<Vec<_>>(),
            },
            "sync": {
                "synced_at": synced_at,
                "files_scanned": files_scanned,
                "total_events": total_events,
            }
        })
    }
}

fn local_start_of_day(d: NaiveDate) -> i64 {
    let ndt = d.and_hms_opt(0, 0, 0).unwrap();
    Local
        .from_local_datetime(&ndt)
        .earliest()
        .map(|dt| dt.timestamp())
        .unwrap_or(0)
}

fn local_end_of_day(d: NaiveDate) -> i64 {
    let ndt = d.and_hms_opt(23, 59, 59).unwrap();
    Local
        .from_local_datetime(&ndt)
        .latest()
        .map(|dt| dt.timestamp())
        .unwrap_or(i64::MAX)
}

fn parse_date_param(s: &str) -> Option<NaiveDate> {
    let t = s.trim();
    if t.len() >= 10 {
        if let Ok(d) = NaiveDate::parse_from_str(&t[..10], "%Y-%m-%d") {
            return Some(d);
        }
    }
    if let Ok(ndt) = NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M") {
        return Some(ndt.date());
    }
    None
}

#[derive(Default)]
struct BucketAcc {
    reqs: u64,
    fresh: u64,
    cached: u64,
    out_t: u64,
    cost_micros: u64,
}

fn build_buckets(
    events: &[&CompactEvent],
    chart_mode: &str,
    range: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
    now: DateTime<Local>,
) -> Vec<Value> {
    let mut map: BTreeMap<String, BucketAcc> = BTreeMap::new();

    if chart_mode == "hourly" {
        for ev in events {
            let dt = Local.timestamp_opt(ev.ts, 0).single().unwrap_or(now);
            let key = if range == "24h" {
                dt.format("%Y-%m-%d %H:00").to_string()
            } else {
                format!("{:02}:00", dt.hour())
            };
            let b = map.entry(key).or_default();
            b.reqs += 1;
            b.fresh += ev.fresh_input;
            b.cached += ev.cached_input;
            b.out_t += ev.output_tokens;
            b.cost_micros += ev.cost_micros;
        }
        let mut out = Vec::with_capacity(24);
        if range == "24h" {
            for offset in (0..24i64).rev() {
                let dt = now - ChronoDuration::hours(offset);
                let key = dt.format("%Y-%m-%d %H:00").to_string();
                let label = format!("{:02}:00", dt.hour());
                out.push(bucket_to_json(&key, &label, map.get(&key), None, None));
            }
        } else {
            let max_hour = if start_date == now.date_naive() {
                now.hour().max(1)
            } else {
                23
            };
            for h in 0..=max_hour {
                let key = format!("{:02}:00", h);
                out.push(bucket_to_json(&key, &key, map.get(&key), None, None));
            }
        }
        return out;
    }

    for ev in events {
        let dt = Local.timestamp_opt(ev.ts, 0).single().unwrap_or(now);
        let key = dt.format("%Y-%m-%d").to_string();
        let b = map.entry(key).or_default();
        b.reqs += 1;
        b.fresh += ev.fresh_input;
        b.cached += ev.cached_input;
        b.out_t += ev.output_tokens;
        b.cost_micros += ev.cost_micros;
    }

    if chart_mode == "heatmap" {
        let today = end_date;
        let wd_today = today.weekday().num_days_from_monday() as i64;
        let this_monday = today - ChronoDuration::days(wd_today);
        let first_monday = this_monday - ChronoDuration::days(52 * 7);
        let mut d = first_monday;
        let mut out = Vec::with_capacity(371);
        while d <= today {
            let key = d.format("%Y-%m-%d").to_string();
            let label = d.format("%b %d, %Y").to_string();
            let wd = d.weekday().num_days_from_monday();
            let month_lbl = if d.day() <= 7 && wd == 0 {
                Some(d.format("%b").to_string())
            } else {
                None
            };
            out.push(bucket_to_json(
                &key,
                &label,
                map.get(&key),
                Some(wd),
                month_lbl,
            ));
            d += ChronoDuration::days(1);
        }
        return out;
    }

    let mut d = start_date;
    let mut out = Vec::new();
    while d <= end_date {
        let key = d.format("%Y-%m-%d").to_string();
        let label = d.format("%m/%d").to_string();
        out.push(bucket_to_json(&key, &label, map.get(&key), None, None));
        d += ChronoDuration::days(1);
    }
    out
}

fn bucket_to_json(
    key: &str,
    label: &str,
    acc: Option<&BucketAcc>,
    weekday: Option<u32>,
    month_label: Option<String>,
) -> Value {
    let (reqs, fresh, cached, out_t, cost_m) = match acc {
        Some(a) => (a.reqs, a.fresh, a.cached, a.out_t, a.cost_micros),
        None => (0, 0, 0, 0, 0),
    };
    let tin = fresh + cached;
    let tokens = tin + out_t;
    let chr = if tin > 0 {
        ((cached as f64 / tin as f64) * 1000.0).round() / 10.0
    } else {
        0.0
    };
    let cost = (cost_m as f64 / 100.0).round() / 10000.0;
    let mut v = json!({
        "key": key,
        "label": label,
        "requests": reqs,
        "fresh_input": fresh,
        "cached_input": cached,
        "output_tokens": out_t,
        "tokens": tokens,
        "cost": cost,
        "cache_hit_rate": chr,
    });
    if let Some(wd) = weekday {
        v["weekday"] = json!(wd);
    }
    if let Some(ml) = month_label {
        v["month"] = json!(ml);
    }
    v
}
