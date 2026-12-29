//! Counts tokens from every app's own logs, Exo's log and CC Switch's history.

mod apps;
mod buckets;
mod cc_history;
mod logs;
mod merge;
pub mod prices;
mod query;
#[cfg(test)]
mod query_tests;
#[cfg(test)]
mod tests;

pub use cc_history::import as import_cc_history;
pub use query::UsageQuery;

/// How the apps' files are found and read. Chat history uses the same ones.
pub mod files {
    pub use super::apps::{
        env_or, has_table, json_lines, millis, open_read_only, plain_text, rows,
    };
    pub use super::logs::collect_files_by_ext;
}

use query::local_start_of_day;

use crate::config::data_dir;
use buckets::build_buckets;
use chrono::{
    DateTime, Datelike, Duration as ChronoDuration, Local, NaiveDate, NaiveDateTime, TimeZone,
    Timelike,
};
use prices::{Book, Price, Tokens};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::hash::{Hash, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

/// Disk-serialized proxy event (append-only JSONL).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ProxyEventRecord {
    // Stable across rotation and copies, unrelated to a user's session or prompt.
    #[serde(default)]
    event_id: u64,
    ts: i64,
    source: String,
    provider: String,
    model: String,
    fresh_input: u64,
    cached_input: u64,
    output_tokens: u64,
    ttft_ms: u64,
    status: u16,
    #[serde(default)]
    cache_written: u64,
}

pub const PROXY: u8 = 0;
pub const CODEX: u8 = 1;
pub const CLAUDE: u8 = 2;
pub const GEMINI: u8 = 3;
pub const OPENCODE: u8 = 4;
pub const DEEPSEEK: u8 = 5;
pub const PI: u8 = 6;
pub const OMP: u8 = 7;
pub const KIMI: u8 = 8;
pub const GROK: u8 = 9;
pub const MCODE: u8 = 10;
pub const ANTIGRAVITY: u8 = 11;
pub const ZCODE: u8 = 12;
pub const OTHER: u8 = 13;

pub const HISTORY_SOURCES: [&str; 10] = [
    "codex", "claude", "gemini", "deepseek", "pi", "omp", "kimi", "grok", "opencode", "mcode",
];

const SOURCES: [&str; 14] = [
    "Exo Proxy",
    "Codex",
    "Claude",
    "Gemini",
    "OpenCode",
    "DeepSeek",
    "Pi",
    "Oh My Pi",
    "Kimi Code",
    "Grok Build",
    "MCode",
    "Antigravity",
    "ZCode",
    "Other apps",
];

fn source_name(id: u8) -> &'static str {
    SOURCES.get(id as usize).copied().unwrap_or("Other apps")
}

fn hash<T: Hash>(value: &T) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish().max(1)
}

/// One request in memory, without any text of its own. CC Switch's old days are
/// one event per day and model, so it also holds how many requests it stands for.
#[derive(Debug, Clone, Copy)]
struct CompactEvent {
    ts: i64,
    /// Same ID, same request, even in another file. 0 means unknown.
    id: u64,
    copy_of: u64,
    fresh_input: u64,
    written: u64,
    cached_input: u64,
    output_tokens: u64,
    requests: u32,
    failed: u32,
    ttft_ms: u32,
    provider_id: u16,
    model_id: u16,
    status: u16,
    source_id: u8,
    /// From CC Switch, which may have read the same logs.
    imported: bool,
    /// A daily total rather than one request.
    daily: bool,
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

/// Temporary parsed record before interning into CompactEvent.
struct RawParsedEvent {
    ts: i64,
    source_id: u8,
    id: u64,
    copy_of: u64,
    provider: String,
    model: String,
    fresh_input: u64,
    written: u64,
    cached_input: u64,
    output_tokens: u64,
    ttft_ms: u32,
    status: u16,
    requests: u32,
    failed: u32,
    imported: bool,
    daily: bool,
}

impl Default for RawParsedEvent {
    fn default() -> Self {
        RawParsedEvent {
            ts: 0,
            source_id: OTHER,
            id: 0,
            copy_of: 0,
            provider: "Session logs".to_string(),
            model: "unknown".to_string(),
            fresh_input: 0,
            written: 0,
            cached_input: 0,
            output_tokens: 0,
            ttft_ms: 0,
            status: 200,
            requests: 1,
            failed: 0,
            imported: false,
            daily: false,
        }
    }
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
    sources: BTreeSet<String>,
    generation: u64,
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
            sources: BTreeSet::new(),
            generation: 0,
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

pub fn proxy_events_log_path() -> PathBuf {
    data_dir().join("proxy_events.jsonl")
}

/// Append a completed live Exo Switch proxy inference event to persistent JSONL storage.
pub fn append_proxy_event(
    provider: &str,
    model: &str,
    usage: crate::features::TokenUsage,
    ttft_ms: u64,
    status: u16,
) {
    let cached = usage.cached.min(usage.input);
    let fresh = usage.input - cached;
    let model = model.trim();
    let ev = ProxyEventRecord {
        event_id: uuid::Uuid::new_v4().as_u128() as u64,
        ts: Local::now().timestamp(),
        source: "Exo Proxy".to_string(),
        provider: provider.to_string(),
        model: if model.is_empty() { "unknown" } else { model }.to_string(),
        fresh_input: fresh,
        cached_input: cached,
        output_tokens: usage.output,
        ttft_ms,
        status,
        cache_written: usage.written.min(fresh),
    };
    if let Ok(line) = serde_json::to_vec(&ev) {
        let _ = append_record(&proxy_events_log_path(), &line, 16 * 1024 * 1024);
    }
}

static LOG_WRITE: Mutex<()> = Mutex::new(());

fn append_record(path: &Path, line: &[u8], limit: u64) -> std::io::Result<()> {
    let _guard = LOG_WRITE.lock().unwrap_or_else(|p| p.into_inner());
    let size = line.len() as u64 + 1;
    if size > limit {
        return Err(std::io::Error::other("Usage record too large"));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if let Ok(meta) = fs::symlink_metadata(path) {
        if !meta.is_file() || meta.file_type().is_symlink() {
            return Err(std::io::Error::other("Expected a private usage file"));
        }
        if meta.len() > limit - size {
            let previous = path.with_extension("jsonl.old");
            if meta.len() > limit {
                // Keep a pre-limit log for manual recovery, outside the live
                // index. Never silently discard an existing user's history.
                let legacy = path.with_extension("jsonl.legacy");
                if legacy.try_exists()? {
                    return Err(std::io::Error::other(
                        "Archive the previous legacy usage log first",
                    ));
                }
                fs::rename(path, legacy)?;
            } else {
                fs::rename(path, previous)?;
            }
        }
    }
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    f.write_all(line)?;
    f.write_all(b"\n")
}

pub fn clear_proxy_events_log() {
    let _guard = LOG_WRITE.lock().unwrap_or_else(|p| p.into_inner());
    let path = proxy_events_log_path();
    let _ = fs::remove_file(path.with_extension("jsonl.old"));
    let _ = fs::remove_file(path.with_extension("jsonl.legacy"));
    let _ = fs::remove_file(path);
}

impl UsageSyncStore {
    pub fn with_sources(sources: &BTreeSet<String>) -> Self {
        let store = Self::default();
        store.set_sources(sources);
        store
    }

    pub fn set_sources(&self, sources: &BTreeSet<String>) {
        let mut inner = self.inner.lock().unwrap();
        if sources != &inner.sources {
            // Drop existing indexes as soon as consent changes. A scan that
            // started with different consent must not repopulate this cache.
            *inner = UsageSyncInner {
                sources: sources.clone(),
                generation: inner.generation.wrapping_add(1),
                ..Default::default()
            };
        }
    }

    #[cfg(test)]
    fn with_all_fixtures() -> Self {
        Self::with_sources(&HISTORY_SOURCES.map(String::from).into())
    }

    /// Scans local Codex/Claude/Gemini session logs + Exo Switch proxy logs using mtime caching.
    /// Zero full-cache cloning and zero per-event heap String allocations.
    pub fn sync_if_needed(&self, force: bool) -> (usize, usize, String) {
        let now_ts = Local::now().timestamp();
        let (sources, generation, existing_sigs) = {
            let guard = self.inner.lock().unwrap();
            if !force && guard.last_sync_secs > 0 && now_ts - guard.last_sync_secs < 15 {
                return (
                    guard.files_scanned,
                    guard.all_events.len(),
                    guard.last_sync_label.clone(),
                );
            }
            let sigs = guard
                .file_cache
                .iter()
                .map(|(k, v)| (k.clone(), (v.mtime_secs, v.len)))
                .collect::<HashMap<_, _>>();
            (guard.sources.clone(), guard.generation, sigs)
        };

        let mut active_paths: HashSet<PathBuf> = HashSet::new();
        let mut parsed_updates: Vec<(PathBuf, u64, u64, Vec<RawParsedEvent>)> = Vec::new();
        let mut files_scanned = 0usize;
        for (path, read) in apps::log_files(&sources) {
            if self.inner.lock().unwrap().generation != generation {
                return (0, 0, String::new());
            }
            let Some((mtime, len)) = apps::signature(&path) else {
                continue;
            };
            if !active_paths.insert(path.clone()) {
                continue;
            }
            files_scanned += 1;
            if existing_sigs.get(&path) == Some(&(mtime, len)) {
                continue;
            }
            // A file that can't be read right now keeps its last numbers and is tried again.
            if let Some(events) = read(&path, mtime as i64) {
                parsed_updates.push((path, mtime, len, events));
            }
        }

        let mut guard = self.inner.lock().unwrap();
        if guard.generation != generation {
            return (0, 0, String::new());
        }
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
                        id: r.id,
                        copy_of: r.copy_of,
                        fresh_input: r.fresh_input,
                        written: r.written,
                        cached_input: r.cached_input,
                        output_tokens: r.output_tokens,
                        requests: r.requests,
                        failed: r.failed,
                        imported: r.imported,
                        daily: r.daily,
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

            let everything = guard
                .file_cache
                .values()
                .flat_map(|c| c.events.iter().copied());
            let mut merged = merge::without_repeats(everything.collect(), &guard.models);
            merged.sort_unstable_by_key(|e| std::cmp::Reverse(e.ts));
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
}

impl CompactEvent {
    fn tokens(&self) -> Tokens {
        Tokens {
            fresh: self.fresh_input,
            written: self.written,
            cached: self.cached_input,
            output: self.output_tokens,
        }
    }
}
