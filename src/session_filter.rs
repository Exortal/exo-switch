//! Silent Compaction: bounded prefix-cached history folding, mid-thread
//! encrypted-content decrypt repair, RFC 9562 UUIDv7 session alias rotation,
//! inbound `zstd`/`gzip`/`deflate`/`br` request decoding, and on-demand
//! `/v1/responses/compact` escalation.
//!
//! Empirical design (verified against real Codex relays):
//! - Measures `dual = max(V1_blocks, U2_assistant_calls)` (skipping whitespace
//!   keepalives), avoiding both the 100-turn wall (V1 & U2 families) AND the
//!   3-5x premature folding of raw `input.len()`.
//! - Zero-touch in `auto` mode while `dual < 86` (full Stealth parity & 99%
//!   prompt caching). Proactively compacts once `dual >= 86` (or user threshold)
//!   and pins a monotonic `folded_boundary` watermark so ~60+ consecutive turns
//!   share a byte-identical folded prefix (>95% prompt cache hit rate).
//! - Full modern Codex Responses API parity: supports `function_call`,
//!   `custom_tool_call`, `local_shell_call`, `shell_call`, `apply_patch_call`,
//!   `computer_call`, `mcp_approval_request`, `agent_message` (`amsg_*`),
//!   `mcp_call`, `web_search_call`, `compaction`, and mid-conversation
//!   `<current_time_reminder>` developer items.
//! - Guarantees pairing invariants: never detaches `reasoning` from its
//!   following item and never splits any `*_call` from its paired output.

use crate::updater::sha256_hex;
use bytes::Bytes;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Proactive `dual` turn ceiling in `Auto` mode when `turn_limit_max == 0`.
/// Keeps every normal session (<86 model turns) 100% byte-identical while
/// silently compacting safely before the upstream 100-turn wall.
pub const DEFAULT_AUTO_PROACTIVE_DUAL: usize = 86;
const DEFAULT_KEEP_RECENT: usize = 20;
const MAX_DECODED_BODY_BYTES: usize = 128 * 1024 * 1024;
const MAX_TOOL_OUTPUT_SNIPPET: usize = 1200;
const MAX_TOOL_ARGS_SNIPPET: usize = 420;
const MAX_FOLDED_ARCHIVE_CHARS: usize = 120_000;
const MAX_PRESERVED_ATTACHMENTS: usize = 8;
const MAX_CACHE_ENTRIES: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterMode {
    Off,
    Auto,
    Windowed,
    Maximal,
}

impl FilterMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "disabled" | "none" => Self::Off,
            "windowed" | "window" => Self::Windowed,
            "maximal" | "max" | "aggressive" => Self::Maximal,
            _ => Self::Auto,
        }
    }

    pub fn resolve(global_mode: &str, provider_override: &str) -> Self {
        let ov = provider_override.trim();
        if !ov.is_empty() && !ov.eq_ignore_ascii_case("inherit") {
            Self::parse(ov)
        } else {
            Self::parse(global_mode)
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Auto => "auto",
            Self::Windowed => "windowed",
            Self::Maximal => "maximal",
        }
    }
}

/// Decodes inbound `Content-Encoding: zstd | gzip | x-gzip | deflate | br`
/// request bodies (Codex CLI/Desktop sends `zstd` by default).
/// Returns `Some(decoded)` if decompression succeeded, or `None` if identity/unsupported.
pub fn decode_inbound_body(headers: &axum::http::HeaderMap, raw: &Bytes) -> Option<Bytes> {
    // Collect ALL Content-Encoding header values (HTTP allows multiple header lines)
    let mut encodings: Vec<String> = Vec::new();
    for hv in headers.get_all(axum::http::header::CONTENT_ENCODING) {
        let Ok(s) = hv.to_str() else {
            return None;
        };
        for part in s.split(',') {
            let t = part.trim().to_ascii_lowercase();
            if !t.is_empty() && t != "identity" {
                encodings.push(t);
            }
        }
    }
    if encodings.is_empty() || encodings.len() > 4 {
        return None;
    }

    // Decode chained encodings right-to-left (outermost first, e.g. "gzip, zstd")
    let mut current: Vec<u8> = raw.to_vec();
    for enc in encodings.iter().rev() {
        let mut out = Vec::with_capacity((current.len() * 3).min(4 * 1024 * 1024));
        let ok = match enc.as_str() {
            "zstd" | "zst" => {
                // Support concatenated multi-frame zstd streams
                let mut cursor = std::io::Cursor::new(current.as_slice());
                let mut frames_ok = true;
                let mut decoded_any = false;
                while (cursor.position() as usize) < current.len() {
                    let remaining = MAX_DECODED_BODY_BYTES.saturating_sub(out.len());
                    match ruzstd::decoding::StreamingDecoder::new(&mut cursor) {
                        Ok(dec) => {
                            if !read_capped(dec, &mut out, remaining) {
                                frames_ok = false;
                                break;
                            }
                            decoded_any = true;
                        }
                        Err(_) => {
                            frames_ok = false;
                            break;
                        }
                    }
                }
                frames_ok && decoded_any
            }
            "gzip" | "x-gzip" => {
                // MultiGzDecoder handles both single-member and concatenated multi-member gzip
                let dec = flate2::read::MultiGzDecoder::new(std::io::Cursor::new(&current));
                read_capped(dec, &mut out, MAX_DECODED_BODY_BYTES)
            }
            "deflate" => {
                let dec = flate2::read::ZlibDecoder::new(std::io::Cursor::new(&current));
                if read_capped(dec, &mut out, MAX_DECODED_BODY_BYTES) {
                    true
                } else {
                    out.clear();
                    let raw_dec = flate2::read::DeflateDecoder::new(std::io::Cursor::new(&current));
                    read_capped(raw_dec, &mut out, MAX_DECODED_BODY_BYTES)
                }
            }
            "br" | "brotli" => {
                let dec =
                    brotli_decompressor::Decompressor::new(std::io::Cursor::new(&current), 4096);
                read_capped(dec, &mut out, MAX_DECODED_BODY_BYTES)
            }
            _ => return None,
        };
        if !ok || out.is_empty() {
            return None;
        }
        current = out;
    }
    Some(Bytes::from(current))
}

fn read_capped<R: Read>(reader: R, out: &mut Vec<u8>, max_bytes: usize) -> bool {
    let start_len = out.len();
    let mut limited = reader.take((max_bytes as u64).saturating_add(1));
    if limited.read_to_end(out).is_err() {
        return false;
    }
    out.len().saturating_sub(start_len) <= max_bytes
}

#[derive(Debug, Clone)]
struct FoldCacheEntry {
    stats: FoldStats,
    transcript: String,
    attachments: Vec<Value>,
    touched: Instant,
}

#[derive(Debug, Clone)]
struct CompactCacheEntry {
    output: Vec<Value>,
    touched: Instant,
}

#[derive(Debug, Clone)]
struct SessionState {
    /// If true, this `(session, provider)` previously hit an encrypted-content decode error.
    decrypt_repair_sticky: bool,
    /// Monotonic pinned step boundary: turns `0..folded_boundary` stay frozen across
    /// subsequent turns so `folded_item` is byte-identical (>95% prompt cache hits).
    folded_boundary: usize,
    /// Last observed raw `steps.len()` for detecting client auto-compact or thread rewind.
    last_total_steps: usize,
    /// Learned upstream `dual` ceiling if a relay rejected below `DEFAULT_AUTO_PROACTIVE_DUAL`.
    observed_dual_limit: Option<usize>,
    /// Preferred native tail length after a reactive fold.
    sticky_keep: Option<usize>,
    /// Current session alias epoch (0 = untouched original session key).
    alias_epoch: u32,
    /// Requests sent in the current epoch.
    epoch_requests: u64,
    /// Active RFC 9562 UUIDv7 alias string for `alias_epoch > 0`.
    alias_value: String,
    touched: Instant,
}

#[derive(Default)]
struct FilterStore {
    sessions: HashMap<String, SessionState>,
    folds: HashMap<String, FoldCacheEntry>,
    compacts: HashMap<String, CompactCacheEntry>,
}

impl FilterStore {
    fn prune_if_needed(&mut self) {
        if self.sessions.len() > MAX_CACHE_ENTRIES {
            let mut entries: Vec<(String, Instant)> = self
                .sessions
                .iter()
                .map(|(k, v)| (k.clone(), v.touched))
                .collect();
            entries.sort_by_key(|(_, t)| *t);
            for (k, _) in entries.into_iter().take(self.sessions.len() / 2) {
                self.sessions.remove(&k);
            }
        }
        if self.folds.len() > MAX_CACHE_ENTRIES {
            let mut entries: Vec<(String, Instant)> = self
                .folds
                .iter()
                .map(|(k, v)| (k.clone(), v.touched))
                .collect();
            entries.sort_by_key(|(_, t)| *t);
            for (k, _) in entries.into_iter().take(self.folds.len() / 2) {
                self.folds.remove(&k);
            }
        }
        if self.compacts.len() > MAX_CACHE_ENTRIES / 2 {
            let mut entries: Vec<(String, Instant)> = self
                .compacts
                .iter()
                .map(|(k, v)| (k.clone(), v.touched))
                .collect();
            entries.sort_by_key(|(_, t)| *t);
            for (k, _) in entries.into_iter().take(self.compacts.len() / 2) {
                self.compacts.remove(&k);
            }
        }
    }
}

fn store() -> &'static Mutex<FilterStore> {
    static STORE: OnceLock<Mutex<FilterStore>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(FilterStore::default()))
}

/// Extracts a stable session key from headers + request JSON body.
/// Must be called BEFORE Decacher overwrites `prompt_cache_key` (and ignores `exo-*` keys).
pub fn extract_session_key(
    headers: &axum::http::HeaderMap,
    body: &Bytes,
    pid: &str,
) -> Option<String> {
    for h in [
        "x-codex-session-id",
        "session_id",
        "session-id",
        "conversation_id",
        "thread-id",
        "x-session-id",
    ] {
        if let Some(val) = headers.get(h).and_then(|v| v.to_str().ok()) {
            let t = val.trim();
            if !t.is_empty() && !t.starts_with("exo-") {
                return Some(format!("{pid}:{t}"));
            }
        }
    }
    let obj: Value = serde_json::from_slice(body).ok()?;
    for ptr in [
        "/prompt_cache_key",
        "/client_metadata/session_id",
        "/client_metadata/thread_id",
        "/client_metadata/conversation_id",
        "/metadata/session_id",
        "/metadata/conversation_id",
        "/session_id",
        "/conversation_id",
    ] {
        if let Some(s) = obj.pointer(ptr).and_then(Value::as_str) {
            let t = s.trim();
            if !t.is_empty() && !t.starts_with("exo-") {
                return Some(format!("{pid}:{t}"));
            }
        }
    }
    let instructions = obj
        .get("instructions")
        .and_then(Value::as_str)
        .unwrap_or("");
    // Hash the first user turn (not leading constant system/developer prompt) so distinct chats never collide.
    let first_item = obj
        .get("input")
        .or_else(|| obj.get("messages"))
        .and_then(Value::as_array)
        .and_then(|a| {
            a.iter()
                .find(|v| v.get("role").and_then(Value::as_str) == Some("user"))
                .or_else(|| a.first())
        })
        .map(|v| v.to_string())
        .unwrap_or_default();
    if instructions.is_empty() && first_item.is_empty() {
        return None;
    }
    let fp = sha256_hex(format!("{instructions}\n{first_item}").as_bytes());
    Some(format!("{pid}:fp_{}", &fp[..16]))
}

// ---------------------------------------------------------------------------
// Empirical Upstream Turn Counting: `dual = max(V1_blocks, U2_assistant_calls)`
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default)]
pub struct TurnMetrics {
    /// Family A (Xingchi / OmniAI): consecutive model-authored item runs separated by non-model items.
    #[allow(dead_code)]
    pub v1_blocks: usize,
    /// Family B (NewAPI reverse-proxy): total non-keepalive assistant + tool-call items.
    #[allow(dead_code)]
    pub u2_assistant_calls: usize,
    /// Unified safe upper bound (`max(v1_blocks, u2_assistant_calls)`).
    pub dual: usize,
    #[allow(dead_code)]
    pub total_items: usize,
}

fn is_whitespace_keepalive_assistant(item: &Value) -> bool {
    if item.get("role").and_then(Value::as_str) != Some("assistant") {
        return false;
    }
    if item
        .get("tool_calls")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return false;
    }
    match item.get("content") {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.trim().is_empty(),
        Some(Value::Array(arr)) => {
            if arr.is_empty() {
                return true;
            }
            arr.iter().all(|p| {
                let pt = p.get("type").and_then(Value::as_str).unwrap_or("");
                matches!(pt, "output_text" | "text" | "input_text")
                    && p.get("text")
                        .and_then(Value::as_str)
                        .is_none_or(|t| t.trim().is_empty())
            })
        }
        _ => false,
    }
}

fn is_tool_call_type(item_type: &str) -> bool {
    matches!(
        item_type,
        "function_call"
            | "custom_tool_call"
            | "local_shell_call"
            | "shell_call"
            | "apply_patch_call"
            | "computer_call"
            | "mcp_call"
            | "mcp_approval_request"
    )
}

fn is_model_authored_item(item: &Value) -> bool {
    let it = item.get("type").and_then(Value::as_str).unwrap_or("");
    let role = item.get("role").and_then(Value::as_str).unwrap_or("");
    if role == "assistant" {
        return !is_whitespace_keepalive_assistant(item);
    }
    is_tool_call_type(it)
        || matches!(
            it,
            "reasoning"
                | "web_search_call"
                | "file_search_call"
                | "code_interpreter_call"
                | "image_generation_call"
        )
}

pub fn count_turn_metrics(items: &[Value]) -> TurnMetrics {
    let mut v1_blocks = 0usize;
    let mut u2_assistant_calls = 0usize;
    let mut in_model_block = false;

    for item in items {
        if is_whitespace_keepalive_assistant(item) {
            continue;
        }
        let it = item.get("type").and_then(Value::as_str).unwrap_or("");
        let role = item.get("role").and_then(Value::as_str).unwrap_or("");

        if is_model_authored_item(item) {
            if !in_model_block {
                v1_blocks += 1;
                in_model_block = true;
            }
            if role == "assistant" || is_tool_call_type(it) {
                u2_assistant_calls += 1;
            }
        } else {
            in_model_block = false;
        }
    }

    TurnMetrics {
        v1_blocks,
        u2_assistant_calls,
        dual: v1_blocks.max(u2_assistant_calls),
        total_items: items.len(),
    }
}

pub fn measure_body_dual(body: &Bytes) -> usize {
    let Ok(val) = serde_json::from_slice::<Value>(body) else {
        return 0;
    };
    val.get("input")
        .or_else(|| val.get("messages"))
        .and_then(Value::as_array)
        .map(|a| count_turn_metrics(a).dual)
        .unwrap_or(0)
}

#[derive(Debug, Default)]
pub struct PreFlightOutcome {
    pub body: Bytes,
    pub folded: bool,
    pub fold_stats: FoldStats,
    pub folded_from_items: usize,
    pub folded_to_items: usize,
    pub dual_before: usize,
    pub dual_after: usize,
    pub decrypt_repaired: bool,
    pub session_alias: Option<String>,
    pub rotated_epoch: bool,
}

/// Runs pre-flight Silent Compaction:
/// - In `Auto` mode on healthy threads below threshold (`dual < 86` by default):
///   returns `body` completely untouched (zero JSON re-serialization, full Stealth
///   & prompt-cache fidelity).
/// - Once `dual >= trigger` (or in `Windowed`/`Maximal`, or when sticky watermark
///   is active): compacts completed earlier steps down to a pinned monotonic
///   watermark so ~60+ consecutive turns share a byte-identical prefix!
pub fn preflight(
    body: Bytes,
    session_key: Option<&str>,
    mode: FilterMode,
    turn_limit_max: usize,
    turn_limit_keep_recent: usize,
    session_rotate_after: u64,
    decacher_enabled: bool,
) -> PreFlightOutcome {
    if mode == FilterMode::Off {
        return PreFlightOutcome {
            body,
            ..Default::default()
        };
    }

    let (sticky_decrypt, pinned_boundary, observed_limit, sticky_keep, active_alias, rotated_now) =
        if let Some(sk) = session_key {
            if let Ok(mut st) = store().lock() {
                st.prune_if_needed();
                let entry = st
                    .sessions
                    .entry(sk.to_string())
                    .or_insert_with(|| SessionState {
                        decrypt_repair_sticky: false,
                        folded_boundary: 0,
                        last_total_steps: 0,
                        observed_dual_limit: None,
                        sticky_keep: None,
                        alias_epoch: 0,
                        epoch_requests: 0,
                        alias_value: String::new(),
                        touched: Instant::now(),
                    });
                entry.touched = Instant::now();
                entry.epoch_requests = entry.epoch_requests.saturating_add(1);
                let mut rotated = false;
                if session_rotate_after > 0 && entry.epoch_requests > session_rotate_after {
                    entry.alias_epoch = entry.alias_epoch.saturating_add(1);
                    entry.epoch_requests = 1;
                    entry.alias_value = make_session_alias(sk, entry.alias_epoch);
                    rotated = true;
                }
                let alias = if entry.alias_epoch > 0 {
                    Some(entry.alias_value.clone())
                } else {
                    None
                };
                (
                    entry.decrypt_repair_sticky,
                    entry.folded_boundary,
                    entry.observed_dual_limit,
                    entry.sticky_keep,
                    alias,
                    rotated,
                )
            } else {
                (false, 0, None, None, None, false)
            }
        } else {
            (false, 0, None, None, None, false)
        };

    let mut cur = body;
    let mut out = PreFlightOutcome {
        body: Bytes::new(),
        folded: false,
        fold_stats: FoldStats::default(),
        folded_from_items: 0,
        folded_to_items: 0,
        dual_before: 0,
        dual_after: 0,
        decrypt_repaired: false,
        session_alias: active_alias.clone(),
        rotated_epoch: rotated_now,
    };

    // 1. Sticky decrypt repair (if this session already hit decrypt error on this provider)
    if sticky_decrypt {
        let (repaired, changed) = strip_undecryptable_content(&cur);
        if changed {
            cur = repaired;
            out.decrypt_repaired = true;
        }
    }

    // 2. Apply active session alias epoch (keep Decacher's fresh prompt_cache_key when Decacher is ON,
    //    while still syncing session_id / conversation_id / metadata.* with rotated headers!)
    if let Some(ref alias) = active_alias {
        cur = apply_session_alias_to_body(cur, alias, !decacher_enabled);
    }

    // 3. Compute effective dual-turn ceiling & native tail size
    let user_keep = if turn_limit_keep_recent > 0 {
        turn_limit_keep_recent
    } else {
        DEFAULT_KEEP_RECENT
    };
    let effective_keep = sticky_keep.map(|k| k.min(user_keep)).unwrap_or(user_keep);

    let dual_trigger = match mode {
        FilterMode::Off => usize::MAX,
        FilterMode::Maximal => 2,
        FilterMode::Windowed => {
            if turn_limit_max > 0 {
                turn_limit_max
            } else {
                observed_limit.unwrap_or(DEFAULT_AUTO_PROACTIVE_DUAL)
            }
        }
        FilterMode::Auto => {
            let base = if turn_limit_max > 0 {
                turn_limit_max
            } else {
                DEFAULT_AUTO_PROACTIVE_DUAL
            };
            observed_limit.map(|obs| obs.min(base)).unwrap_or(base)
        }
    };

    let target_keep = match mode {
        FilterMode::Maximal => 2,
        _ => effective_keep.min(dual_trigger.saturating_sub(8).max(4)),
    };

    let fold_res = fold_body_with_watermark(
        &cur,
        session_key,
        dual_trigger,
        target_keep,
        pinned_boundary,
        mode == FilterMode::Maximal,
        false,
    );
    if fold_res.changed {
        cur = fold_res.body;
        out.folded = true;
        out.fold_stats = fold_res.stats;
        out.folded_from_items = fold_res.orig_items;
        out.folded_to_items = fold_res.new_items;
        out.dual_before = fold_res.dual_before;
        out.dual_after = fold_res.dual_after;
        if fold_res.new_boundary > pinned_boundary {
            set_folded_boundary(session_key, fold_res.new_boundary);
        }
    }

    out.body = cur;
    out
}

// ---------------------------------------------------------------------------
// RFC 9562 UUIDv7 Session Alias Rotation (Headers + Body)
// ---------------------------------------------------------------------------

/// Generates a deterministic RFC 9562 UUIDv7 (`xxxxxxxx-xxxx-7xxx-yxxx-xxxxxxxxxxxx`)
/// for `(session_key, epoch)` so strict relays validating UUID format accept it cleanly.
fn make_session_alias(session_key: &str, epoch: u32) -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let h = sha256_hex(format!("exo-v7:{session_key}:{epoch}").as_bytes());
    let mut b = [0u8; 16];
    // 48-bit big-endian Unix ms timestamp
    b[0] = ((ms >> 40) & 0xff) as u8;
    b[1] = ((ms >> 32) & 0xff) as u8;
    b[2] = ((ms >> 24) & 0xff) as u8;
    b[3] = ((ms >> 16) & 0xff) as u8;
    b[4] = ((ms >> 8) & 0xff) as u8;
    b[5] = (ms & 0xff) as u8;
    // Remaining 10 bytes from deterministic hash
    for i in 0..10 {
        b[6 + i] = u8::from_str_radix(&h[i * 2..i * 2 + 2], 16).unwrap_or(0);
    }
    // Version 7 (0111) + RFC 4122/9562 variant (10xx)
    b[6] = (b[6] & 0x0f) | 0x70;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

/// Applies the rotated UUIDv7 session alias across ALL modern Codex session headers.
pub fn apply_session_alias_to_headers(headers: &mut reqwest::header::HeaderMap, alias: &str) {
    let Ok(hv) = reqwest::header::HeaderValue::from_str(alias) else {
        return;
    };
    for name in [
        "x-codex-session-id",
        "session_id",
        "session-id",
        "conversation_id",
        "conversation-id",
        "thread-id",
        "x-session-id",
        "x-client-request-id",
    ] {
        if headers.contains_key(name) {
            headers.insert(name, hv.clone());
        }
    }
    // `x-codex-window-id` uses `<uuid>:<window_idx>` format
    if let Some(existing) = headers
        .get("x-codex-window-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
    {
        let suffix = existing
            .split_once(':')
            .map(|(_, s)| format!(":{s}"))
            .unwrap_or_else(|| ":0".to_string());
        if let Ok(win_hv) = reqwest::header::HeaderValue::from_str(&format!("{alias}{suffix}")) {
            headers.insert("x-codex-window-id", win_hv);
        }
    }
    // `x-codex-turn-metadata` is JSON and may carry `session_id` / `thread_id` / `turn_id`
    if let Some(existing) = headers
        .get("x-codex-turn-metadata")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
    {
        if let Ok(mut meta) = serde_json::from_str::<Value>(&existing) {
            if let Some(obj) = meta.as_object_mut() {
                let mut changed = false;
                for k in ["session_id", "thread_id", "conversation_id"] {
                    if obj.contains_key(k) {
                        obj.insert(k.to_string(), json!(alias));
                        changed = true;
                    }
                }
                if changed {
                    if let Ok(s) = serde_json::to_string(&meta) {
                        if let Ok(meta_hv) = reqwest::header::HeaderValue::from_str(&s) {
                            headers.insert("x-codex-turn-metadata", meta_hv);
                        }
                    }
                }
            }
        }
    }
}

fn apply_session_alias_to_body(body: Bytes, alias: &str, include_prompt_cache_key: bool) -> Bytes {
    let Ok(mut val) = serde_json::from_slice::<Value>(&body) else {
        return body;
    };
    let Some(obj) = val.as_object_mut() else {
        return body;
    };
    let mut changed = false;
    let top_keys: &[&str] = if include_prompt_cache_key {
        &["prompt_cache_key", "session_id", "conversation_id"]
    } else {
        &["session_id", "conversation_id"]
    };
    for key in top_keys {
        if obj.get(*key).and_then(Value::as_str).is_some() {
            obj.insert((*key).to_string(), json!(alias));
            changed = true;
        }
    }
    for container in ["metadata", "client_metadata"] {
        if let Some(meta) = obj.get_mut(container).and_then(Value::as_object_mut) {
            for key in ["session_id", "thread_id", "conversation_id"] {
                if meta.get(key).and_then(Value::as_str).is_some() {
                    meta.insert(key.to_string(), json!(alias));
                    changed = true;
                }
            }
        }
    }
    if changed {
        serde_json::to_vec(&val).map(Bytes::from).unwrap_or(body)
    } else {
        body
    }
}

/// Advances the session alias epoch immediately (reactive session-limit recovery).
pub fn rotate_session_alias(session_key: Option<&str>, body: &Bytes) -> Option<(String, Bytes)> {
    let sk = session_key.unwrap_or("anon");
    let alias = if let Ok(mut st) = store().lock() {
        st.prune_if_needed();
        let entry = st
            .sessions
            .entry(sk.to_string())
            .or_insert_with(|| SessionState {
                decrypt_repair_sticky: false,
                folded_boundary: 0,
                last_total_steps: 0,
                observed_dual_limit: None,
                sticky_keep: None,
                alias_epoch: 0,
                epoch_requests: 0,
                alias_value: String::new(),
                touched: Instant::now(),
            });
        entry.touched = Instant::now();
        entry.alias_epoch = entry.alias_epoch.saturating_add(1);
        entry.epoch_requests = 1;
        entry.alias_value = make_session_alias(sk, entry.alias_epoch);
        entry.alias_value.clone()
    } else {
        make_session_alias(sk, 1)
    };
    let next_body = apply_session_alias_to_body(body.clone(), &alias, true);
    Some((alias, next_body))
}

/// Applies an active alias string to a body (used to keep unfolded backups in sync).
pub fn apply_alias_to_body_if_present(
    body: Bytes,
    alias: &str,
    include_prompt_cache_key: bool,
) -> Bytes {
    apply_session_alias_to_body(body, alias, include_prompt_cache_key)
}

/// Records sticky decrypt-repair for `(session_key)` so subsequent turns skip the 400 round-trip.
pub fn mark_decrypt_sticky(session_key: Option<&str>) {
    let Some(sk) = session_key else { return };
    if let Ok(mut st) = store().lock() {
        st.prune_if_needed();
        let entry = st
            .sessions
            .entry(sk.to_string())
            .or_insert_with(|| SessionState {
                decrypt_repair_sticky: true,
                folded_boundary: 0,
                last_total_steps: 0,
                observed_dual_limit: None,
                sticky_keep: None,
                alias_epoch: 0,
                epoch_requests: 0,
                alias_value: String::new(),
                touched: Instant::now(),
            });
        entry.decrypt_repair_sticky = true;
        entry.touched = Instant::now();
    }
}

fn set_folded_boundary(session_key: Option<&str>, boundary: usize) {
    let Some(sk) = session_key else { return };
    if let Ok(mut st) = store().lock() {
        st.prune_if_needed();
        let entry = st
            .sessions
            .entry(sk.to_string())
            .or_insert_with(|| SessionState {
                decrypt_repair_sticky: false,
                folded_boundary: boundary,
                last_total_steps: 0,
                observed_dual_limit: None,
                sticky_keep: None,
                alias_epoch: 0,
                epoch_requests: 0,
                alias_value: String::new(),
                touched: Instant::now(),
            });
        if boundary > entry.folded_boundary {
            entry.folded_boundary = boundary;
        }
        entry.touched = Instant::now();
    }
}

/// Records observed upstream limit + pinned fold watermark after a reactive rescue
/// (or mid-stream ReasoningLoopGuard abort) so subsequent turns stay cache-stable
/// and never hit the ceiling again.
pub fn mark_fold_sticky(
    session_key: Option<&str>,
    keep_recent: usize,
    observed_dual_before: usize,
    new_boundary: usize,
) {
    let Some(sk) = session_key else { return };
    let learned_limit = if observed_dual_before > 12 {
        observed_dual_before
            .saturating_sub(5)
            .clamp(24, DEFAULT_AUTO_PROACTIVE_DUAL)
    } else {
        DEFAULT_AUTO_PROACTIVE_DUAL
    };
    if let Ok(mut st) = store().lock() {
        st.prune_if_needed();
        let entry = st
            .sessions
            .entry(sk.to_string())
            .or_insert_with(|| SessionState {
                decrypt_repair_sticky: false,
                folded_boundary: new_boundary,
                last_total_steps: 0,
                observed_dual_limit: Some(learned_limit),
                sticky_keep: Some(keep_recent),
                alias_epoch: 0,
                epoch_requests: 0,
                alias_value: String::new(),
                touched: Instant::now(),
            });
        entry.sticky_keep = Some(match entry.sticky_keep {
            Some(prev) => prev.min(keep_recent),
            None => keep_recent,
        });
        entry.observed_dual_limit = Some(match entry.observed_dual_limit {
            Some(prev) => prev.min(learned_limit),
            None => learned_limit,
        });
        if new_boundary > entry.folded_boundary {
            entry.folded_boundary = new_boundary;
        }
        entry.touched = Instant::now();
    }
}

// ---------------------------------------------------------------------------
// Upstream Error Classifiers (HTTP 4xx/5xx AND HTTP 200 SSE error frames)
// ---------------------------------------------------------------------------

pub fn is_decrypt_error(status: u16, err_lower: &str) -> bool {
    if !matches!(status, 200 | 400 | 422 | 500 | 502) {
        return false;
    }
    err_lower.contains("could not be decrypted")
        || err_lower.contains("cannot be decrypted")
        || err_lower.contains("unable to decrypt")
        || err_lower.contains("failed to decrypt")
        || err_lower.contains("decryption failed")
        || err_lower.contains("invalid_encrypted_content")
        || err_lower.contains("encrypted content hydration failed")
        || err_lower.contains("encrypted function output")
        || err_lower.contains("organization_id did not match")
        || (err_lower.contains("could not be verified")
            && (err_lower.contains("encrypted")
                || err_lower.contains("reasoning")
                || err_lower.contains("amsg_")
                || err_lower.contains("rs_")
                || err_lower.contains("output")))
        || err_lower.contains("解密失败")
        || err_lower.contains("无法解密")
        || err_lower.contains("加密内容")
        || (err_lower.contains("encrypted_content")
            && (err_lower.contains("decrypt")
                || err_lower.contains("decode")
                || err_lower.contains("invalid")
                || err_lower.contains("corrupt")
                || err_lower.contains("verify")
                || err_lower.contains("mismatch")))
        || ((err_lower.contains("rs_") || err_lower.contains("amsg_"))
            && (err_lower.contains("not found") || err_lower.contains("invalid")))
}

pub fn is_turn_or_history_limit_error(status: u16, err_lower: &str) -> bool {
    if !matches!(status, 200 | 400 | 413 | 422 | 500 | 502) {
        return false;
    }
    err_lower.contains("session_turn_limit_exceeded")
        || err_lower.contains("turn limit")
        || err_lower.contains("turns limit")
        || err_lower.contains("turn_limit")
        || err_lower.contains("turns_limit")
        || err_lower.contains("max turns")
        || err_lower.contains("maximum turns")
        || err_lower.contains("maximum number of turns")
        || err_lower.contains("model turns")
        || err_lower.contains("too many turns")
        || err_lower.contains("turn count")
        || err_lower.contains("100 turn")
        || err_lower.contains("100-turn")
        || err_lower.contains("100 轮")
        || err_lower.contains("100轮")
        || err_lower.contains("当前会话模型已回复")
        || (err_lower.contains("已回复") && err_lower.contains("轮"))
        || err_lower.contains("too many messages")
        || err_lower.contains("message limit")
        || err_lower.contains("messages limit")
        || err_lower.contains("too many items")
        || err_lower.contains("max items")
        || err_lower.contains("item_limit")
        || err_lower.contains("items limit")
        || err_lower.contains("max_input_items")
        || err_lower.contains("too many input items")
        || err_lower.contains("max input items")
        || err_lower.contains("input items limit")
        || err_lower.contains("input array exceeds")
        || err_lower.contains("input array too long")
        || err_lower.contains("history limit")
        || err_lower.contains("conversation too long")
        || err_lower.contains("conversation_too_long")
        || err_lower.contains("thread too long")
        || err_lower.contains("context_length_exceeded")
        || err_lower.contains("maximum context length")
        || err_lower.contains("context window")
        || err_lower.contains("max_context")
        || err_lower.contains("token limit")
        || err_lower.contains("too many tokens")
        || err_lower.contains("input is too long")
        || err_lower.contains("prompt is too long")
        || err_lower.contains("payload too large")
        || err_lower.contains("request too large")
        || err_lower.contains("entity too large")
        || err_lower.contains("exceeds the context window")
        || err_lower.contains("轮次")
        || err_lower.contains("轮数")
        || err_lower.contains("对话轮")
        || err_lower.contains("上下文过长")
        || err_lower.contains("上下文长度")
        || err_lower.contains("超出最大上下文")
        || err_lower.contains("消息过多")
        || err_lower.contains("输入过长")
        || (err_lower.contains("input") && err_lower.contains("maximum length"))
}

pub fn is_session_request_limit_error(status: u16, err_lower: &str) -> bool {
    if !matches!(status, 200 | 400 | 403 | 429) {
        return false;
    }
    err_lower.contains("session limit")
        || err_lower.contains("session_limit")
        || err_lower.contains("session request limit")
        || err_lower.contains("session_request_limit")
        || err_lower.contains("max requests per session")
        || err_lower.contains("too many requests in this session")
        || err_lower.contains("conversation limit")
        || err_lower.contains("session expired")
        || err_lower.contains("session_id limit")
        || err_lower.contains("累计调用")
        || err_lower.contains("调用已达")
        || err_lower.contains("次上限")
        || err_lower.contains("会话请求")
        || err_lower.contains("会话次数")
        || err_lower.contains("会话限制")
        || err_lower.contains("单次会话")
}

// ---------------------------------------------------------------------------
// 1. Mid-Thread Encrypted-Content Decrypt Repair (rs_*, amsg_*, outputs, compaction)
// ---------------------------------------------------------------------------

/// Strips undecryptable `encrypted_content` / `encrypted_output` / foreign `rs_*` & `amsg_*`
/// IDs while preserving visible reasoning summaries, messages, and all tool calls & outputs.
pub fn strip_undecryptable_content(body: &Bytes) -> (Bytes, bool) {
    let Ok(mut val) = serde_json::from_slice::<Value>(body) else {
        return (body.clone(), false);
    };
    let Some(obj) = val.as_object_mut() else {
        return (body.clone(), false);
    };
    let mut changed = false;

    if obj.remove("previous_response_id").is_some() {
        changed = true;
    }

    if let Some(arr) = obj.get_mut("input").and_then(Value::as_array_mut) {
        let mut cleaned: Vec<Value> = Vec::with_capacity(arr.len());
        for mut item in arr.drain(..) {
            let item_type = item
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();

            if item_type == "reasoning" {
                let mut had_enc = false;
                if let Some(m) = item.as_object_mut() {
                    if m.remove("encrypted_content").is_some() {
                        had_enc = true;
                        changed = true;
                    }
                    if m.get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| id.starts_with("rs_"))
                    {
                        m.remove("id");
                        changed = true;
                    }
                }
                let has_visible_summary = item
                    .get("summary")
                    .and_then(Value::as_array)
                    .is_some_and(|s| {
                        s.iter().any(|x| {
                            x.get("text")
                                .and_then(Value::as_str)
                                .is_some_and(|t| !t.trim().is_empty())
                        })
                    });
                if had_enc && !has_visible_summary {
                    continue;
                }
                cleaned.push(item);
                continue;
            }

            if matches!(item_type.as_str(), "compaction" | "compaction_summary")
                && item.get("encrypted_content").is_some()
            {
                changed = true;
                continue;
            }

            if is_responses_tool_output_type(&item_type) {
                if let Some(m) = item.as_object_mut() {
                    let removed_enc = m.remove("encrypted_content").is_some()
                        || m.remove("encrypted_output").is_some();
                    if removed_enc {
                        changed = true;
                        if !m.contains_key("output") || m["output"].is_null() {
                            m.insert(
                                "output".to_string(),
                                json!("[encrypted tool output omitted after provider switch]"),
                            );
                        }
                    }
                    if let Some(arr_out) = m.get_mut("output").and_then(Value::as_array_mut) {
                        let before = arr_out.len();
                        arr_out.retain(|part| {
                            let pt = part.get("type").and_then(Value::as_str).unwrap_or("");
                            pt != "encrypted_content" && part.get("encrypted_content").is_none()
                        });
                        if arr_out.len() != before {
                            changed = true;
                            if arr_out.is_empty() {
                                arr_out.push(json!({
                                    "type": "input_text",
                                    "text": "[encrypted tool output omitted after provider switch]"
                                }));
                            }
                        }
                    }
                }
            }

            if let Some(m) = item.as_object_mut() {
                if m.remove("encrypted_content").is_some() {
                    changed = true;
                }
                if m.remove("encrypted_output").is_some() {
                    changed = true;
                }
                // Strip foreign encrypted item IDs (rs_* / amsg_*) that cause hydration failures across relays
                if m.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| id.starts_with("rs_") || id.starts_with("amsg_"))
                {
                    m.remove("id");
                    changed = true;
                }
                // Also sanitize nested `content` arrays for encrypted_content blocks
                if let Some(arr_c) = m.get_mut("content").and_then(Value::as_array_mut) {
                    let before = arr_c.len();
                    arr_c.retain(|part| {
                        let pt = part.get("type").and_then(Value::as_str).unwrap_or("");
                        pt != "encrypted_content" && part.get("encrypted_content").is_none()
                    });
                    if arr_c.len() != before {
                        changed = true;
                    }
                }
            }

            cleaned.push(item);
        }
        *arr = cleaned;
    }

    if changed {
        if let Ok(out) = serde_json::to_vec(&val) {
            return (Bytes::from(out), true);
        }
    }
    (body.clone(), false)
}

// ---------------------------------------------------------------------------
// 2. Bounded Prefix-Cached Silent Compaction (Responses `input` & Chat/Anthropic `messages`)
// ---------------------------------------------------------------------------

pub struct FoldResult {
    pub body: Bytes,
    pub changed: bool,
    pub orig_items: usize,
    pub new_items: usize,
    pub dual_before: usize,
    pub dual_after: usize,
    pub stats: FoldStats,
    pub new_boundary: usize,
}

fn is_responses_tool_output_type(t: &str) -> bool {
    matches!(
        t,
        "function_call_output"
            | "custom_tool_call_output"
            | "local_shell_call_output"
            | "shell_call_output"
            | "apply_patch_call_output"
            | "computer_call_output"
            | "mcp_approval_response"
    )
}

fn is_tool_output_item(item: &Value) -> bool {
    let t = item.get("type").and_then(Value::as_str).unwrap_or("");
    let r = item.get("role").and_then(Value::as_str).unwrap_or("");
    if is_responses_tool_output_type(t) || r == "tool" {
        return true;
    }
    if r == "user" {
        if let Some(arr) = item.get("content").and_then(Value::as_array) {
            if !arr.is_empty()
                && arr
                    .iter()
                    .all(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
            {
                return true;
            }
        }
    }
    false
}

fn is_system_or_developer(item: &Value) -> bool {
    matches!(
        item.get("role").and_then(Value::as_str).unwrap_or(""),
        "system" | "developer"
    )
}

fn is_current_time_reminder(item: &Value) -> bool {
    if item.get("role").and_then(Value::as_str) != Some("developer") {
        return false;
    }
    match item.get("content") {
        Some(Value::String(s)) => s.contains("<current_time_reminder>"),
        Some(Value::Array(arr)) => arr.iter().any(|p| {
            p.get("text")
                .and_then(Value::as_str)
                .is_some_and(|t| t.contains("<current_time_reminder>"))
        }),
        _ => false,
    }
}

fn is_user_turn_start(item: &Value) -> bool {
    let role = item.get("role").and_then(Value::as_str).unwrap_or("");
    let it = item.get("type").and_then(Value::as_str).unwrap_or("");
    (role == "user" && !is_tool_output_item(item)) || it == "agent_message"
}

fn collect_emitted_call_ids(item: &Value, out: &mut HashSet<String>) {
    let it = item.get("type").and_then(Value::as_str).unwrap_or("");
    if matches!(
        it,
        "function_call"
            | "custom_tool_call"
            | "local_shell_call"
            | "shell_call"
            | "apply_patch_call"
            | "computer_call"
    ) {
        if let Some(cid) = item.get("call_id").and_then(Value::as_str) {
            out.insert(cid.to_string());
        }
    } else if it == "mcp_approval_request" {
        if let Some(id) = item.get("id").and_then(Value::as_str) {
            out.insert(id.to_string());
        }
    }
    if let Some(tcs) = item.get("tool_calls").and_then(Value::as_array) {
        for tc in tcs {
            if let Some(cid) = tc.get("id").and_then(Value::as_str) {
                out.insert(cid.to_string());
            }
        }
    }
    if let Some(arr_c) = item.get("content").and_then(Value::as_array) {
        for b in arr_c {
            if b.get("type").and_then(Value::as_str) == Some("tool_use") {
                if let Some(cid) = b.get("id").and_then(Value::as_str) {
                    out.insert(cid.to_string());
                }
            }
        }
    }
}

fn collect_resolved_call_ids(item: &Value, out: &mut HashSet<String>) {
    let it = item.get("type").and_then(Value::as_str).unwrap_or("");
    if matches!(
        it,
        "function_call_output"
            | "custom_tool_call_output"
            | "local_shell_call_output"
            | "shell_call_output"
            | "apply_patch_call_output"
            | "computer_call_output"
    ) {
        if let Some(cid) = item.get("call_id").and_then(Value::as_str) {
            out.remove(cid);
        }
    } else if it == "mcp_approval_response" {
        if let Some(cid) = item.get("approval_request_id").and_then(Value::as_str) {
            out.remove(cid);
        }
    }
    if item.get("role").and_then(Value::as_str) == Some("tool") {
        if let Some(cid) = item.get("tool_call_id").and_then(Value::as_str) {
            out.remove(cid);
        }
    }
    if let Some(arr_c) = item.get("content").and_then(Value::as_array) {
        for b in arr_c {
            if b.get("type").and_then(Value::as_str) == Some("tool_result") {
                if let Some(cid) = b.get("tool_use_id").and_then(Value::as_str) {
                    out.remove(cid);
                }
            }
        }
    }
}

/// Groups items into `(preamble, steps)` where each step is an atomic logical unit:
/// - Leading `system`/`developer` items go to `preamble`.
/// - Whitespace-only assistant keepalive messages (`msg_subfirst_*`) are dropped cleanly.
/// - Every `user` / `agent_message` starts a new step.
/// - Inside a single-prompt autonomous Codex agent run (e.g. 1 user prompt + 120
///   tool-call rounds), each completed assistant/tool cycle (`[reasoning] + tool_calls +
///   all matching tool_outputs`) is ALSO its own atomic step!
/// - Pairing invariants: NEVER splits a `reasoning` item from its immediately following
///   message/tool call, and NEVER splits any `*_call` from its paired `*_call_output`.
fn split_into_turns(items: &[Value]) -> (Vec<Value>, Vec<Vec<Value>>) {
    let mut preamble = Vec::new();
    let mut steps: Vec<Vec<Value>> = Vec::new();
    let mut open_calls: HashSet<String> = HashSet::new();
    let mut current_step_had_tool_round = false;
    let mut current_step_had_assistant_msg = false;
    let mut pending_reasoning = false;

    for item in items {
        if is_whitespace_keepalive_assistant(item) {
            continue;
        }
        if item.get("type").and_then(Value::as_str) == Some("additional_tools") {
            preamble.push(item.clone());
            continue;
        }
        if steps.is_empty() && is_system_or_developer(item) {
            preamble.push(item.clone());
            continue;
        }

        let is_user = is_user_turn_start(item);
        let it = item.get("type").and_then(Value::as_str).unwrap_or("");
        let role = item.get("role").and_then(Value::as_str).unwrap_or("");
        let is_tool_out = is_tool_output_item(item);

        // Never start a new step right after a bare `reasoning` item unless a new user
        // turn arrives — keeps `reasoning` glued to its following message/tool_call!
        let start_new = steps.is_empty()
            || is_user
            || (!pending_reasoning
                && open_calls.is_empty()
                && !is_tool_out
                && (current_step_had_tool_round || current_step_had_assistant_msg)
                && (it == "reasoning"
                    || is_tool_call_type(it)
                    || matches!(
                        it,
                        "web_search_call"
                            | "file_search_call"
                            | "code_interpreter_call"
                            | "image_generation_call"
                    )
                    || role == "assistant"));

        if start_new {
            steps.push(vec![item.clone()]);
            open_calls.clear();
            current_step_had_tool_round = false;
            current_step_had_assistant_msg = false;
            pending_reasoning = false;
        } else {
            steps.last_mut().unwrap().push(item.clone());
        }

        if it == "reasoning" {
            pending_reasoning = true;
        } else if !is_current_time_reminder(item) {
            pending_reasoning = false;
        }

        let before_open = open_calls.len();
        collect_emitted_call_ids(item, &mut open_calls);
        collect_resolved_call_ids(item, &mut open_calls);
        if is_tool_out && before_open > 0 && open_calls.is_empty() {
            current_step_had_tool_round = true;
        }
        if (role == "assistant"
            || matches!(
                it,
                "web_search_call"
                    | "file_search_call"
                    | "code_interpreter_call"
                    | "image_generation_call"
                    | "mcp_call"
            ))
            && open_calls.is_empty()
        {
            current_step_had_assistant_msg = true;
        }
    }
    (preamble, steps)
}

/// Count work done per submitted archive, including a reused prefix. Count
/// clipping operations rather than claiming exact reconstruction or token loss.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FoldStats {
    pub steps: usize,
    pub truncations: usize,
    pub omitted_attachments: usize,
}

impl FoldStats {
    fn shorten(&mut self, s: &str, max_chars: usize) -> String {
        let char_count = s.chars().count();
        if char_count <= max_chars {
            return s.to_string();
        }
        self.truncations += 1;
        let head_n = (max_chars * 2) / 3;
        let tail_n = max_chars.saturating_sub(head_n);
        let head: String = s.chars().take(head_n).collect();
        let tail: String = s.chars().skip(char_count.saturating_sub(tail_n)).collect();
        let omitted = char_count.saturating_sub(head_n + tail_n);
        format!("{head}\n[... {omitted} chars omitted ...]\n{tail}")
    }
}

fn extract_text_and_attachments(
    content: &Value,
    is_responses: bool,
    attachments: &mut Vec<Value>,
    stats: &mut FoldStats,
) -> String {
    if let Some(s) = content.as_str() {
        return s.trim().to_string();
    }
    let Some(arr) = content.as_array() else {
        return String::new();
    };
    let mut texts = Vec::new();
    for part in arr {
        let pt = part.get("type").and_then(Value::as_str).unwrap_or("");
        match pt {
            "input_text" | "output_text" | "text" | "summary_text" => {
                if let Some(t) = part.get("text").and_then(Value::as_str) {
                    let trimmed = t.trim();
                    if !trimmed.is_empty() {
                        texts.push(trimmed.to_string());
                    }
                }
            }
            "input_image" | "input_file" | "image_url" | "image" | "document" => {
                attachments.push(part.clone());
                if is_responses {
                    texts.push(format!("[earlier {pt}]"));
                }
            }
            "tool_use" => {
                let name = part.get("name").and_then(Value::as_str).unwrap_or("tool");
                let input = part
                    .get("input")
                    .map(|v| stats.shorten(&v.to_string(), MAX_TOOL_ARGS_SNIPPET))
                    .unwrap_or_default();
                texts.push(format!("Tool call {name}({input})"));
            }
            "tool_result" => {
                let c = part
                    .get("content")
                    .map(|v| {
                        if let Some(s) = v.as_str() {
                            stats.shorten(s, MAX_TOOL_OUTPUT_SNIPPET)
                        } else {
                            let inner =
                                extract_text_and_attachments(v, is_responses, attachments, stats);
                            if inner.is_empty() {
                                stats.shorten(&v.to_string(), MAX_TOOL_OUTPUT_SNIPPET)
                            } else {
                                stats.shorten(&inner, MAX_TOOL_OUTPUT_SNIPPET)
                            }
                        }
                    })
                    .unwrap_or_default();
                texts.push(format!("Tool result: {c}"));
            }
            _ => {
                if let Some(t) = part.get("text").and_then(Value::as_str) {
                    let trimmed = t.trim();
                    if !trimmed.is_empty() {
                        texts.push(trimmed.to_string());
                    }
                }
            }
        }
    }
    texts.join("\n")
}

fn render_turn_to_transcript(
    turn_idx: usize,
    items: &[Value],
    is_responses: bool,
    attachments: &mut Vec<Value>,
    stats: &mut FoldStats,
) -> String {
    let mut lines = Vec::new();
    for item in items {
        // Drop noisy repetitive mid-thread `<current_time_reminder>` spam when folding
        if is_current_time_reminder(item) || is_whitespace_keepalive_assistant(item) {
            continue;
        }
        let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
        let role = item.get("role").and_then(Value::as_str).unwrap_or("");
        match item_type {
            "function_call" => {
                let name = item.get("name").and_then(Value::as_str).unwrap_or("fn");
                let args = item.get("arguments").and_then(Value::as_str).unwrap_or("");
                lines.push(format!(
                    "  -> Call {name}({})",
                    stats.shorten(args, MAX_TOOL_ARGS_SNIPPET)
                ));
            }
            "custom_tool_call"
            | "local_shell_call"
            | "shell_call"
            | "apply_patch_call"
            | "computer_call"
            | "mcp_call"
            | "mcp_approval_request" => {
                let name = item
                    .get("name")
                    .or_else(|| item.get("server_label"))
                    .and_then(Value::as_str)
                    .unwrap_or(item_type);
                let payload = item
                    .get("input")
                    .or_else(|| item.get("arguments"))
                    .or_else(|| item.get("action"))
                    .or_else(|| item.get("operation"))
                    .map(|v| {
                        v.as_str()
                            .map(str::to_string)
                            .unwrap_or_else(|| v.to_string())
                    })
                    .unwrap_or_default();
                lines.push(format!(
                    "  -> Tool {name}({})",
                    stats.shorten(&payload, MAX_TOOL_ARGS_SNIPPET)
                ));
                if let Some(out) = item.get("output") {
                    let out_txt = out.as_str().map(str::to_string).unwrap_or_else(|| {
                        extract_text_and_attachments(out, is_responses, attachments, stats)
                    });
                    if !out_txt.trim().is_empty() {
                        lines.push(format!(
                            "  <- Output: {}",
                            stats.shorten(out_txt.trim(), MAX_TOOL_OUTPUT_SNIPPET)
                        ));
                    }
                }
            }
            t if is_responses_tool_output_type(t) => {
                let out_txt = item
                    .get("output")
                    .map(|v| {
                        if let Some(s) = v.as_str() {
                            s.to_string()
                        } else {
                            extract_text_and_attachments(v, is_responses, attachments, stats)
                        }
                    })
                    .or_else(|| {
                        item.get("approve")
                            .and_then(Value::as_bool)
                            .map(|ok| format!("approved={ok}"))
                    })
                    .unwrap_or_default();
                lines.push(format!(
                    "  <- Output: {}",
                    stats.shorten(out_txt.trim(), MAX_TOOL_OUTPUT_SNIPPET)
                ));
            }
            "web_search_call"
            | "file_search_call"
            | "code_interpreter_call"
            | "image_generation_call" => {
                let detail = item
                    .get("action")
                    .or_else(|| item.get("queries"))
                    .or_else(|| item.get("code"))
                    .map(|v| stats.shorten(&v.to_string(), MAX_TOOL_ARGS_SNIPPET))
                    .unwrap_or_default();
                if !detail.is_empty() {
                    lines.push(format!("  -> {item_type}({detail})"));
                }
            }
            "agent_message" => {
                let author = item
                    .get("author")
                    .and_then(Value::as_str)
                    .unwrap_or("agent");
                let txt = item
                    .get("content")
                    .map(|c| extract_text_and_attachments(c, is_responses, attachments, stats))
                    .unwrap_or_default();
                if !txt.is_empty() {
                    lines.push(format!("[Agent {author}]: {}", stats.shorten(&txt, 3000)));
                }
            }
            "reasoning" => {
                if let Some(sum) = item.get("summary").and_then(Value::as_array) {
                    let s: Vec<&str> = sum
                        .iter()
                        .filter_map(|x| x.get("text").and_then(Value::as_str))
                        .map(str::trim)
                        .filter(|t| !t.is_empty())
                        .collect();
                    if !s.is_empty() {
                        lines.push(format!("  Reasoning: {}", stats.shorten(&s.join(" "), 500)));
                    }
                }
            }
            _ => {
                let content_txt = item
                    .get("content")
                    .map(|c| extract_text_and_attachments(c, is_responses, attachments, stats))
                    .unwrap_or_default();
                if let Some(tcs) = item.get("tool_calls").and_then(Value::as_array) {
                    for tc in tcs {
                        let name = tc
                            .pointer("/function/name")
                            .and_then(Value::as_str)
                            .unwrap_or("fn");
                        let args = tc
                            .pointer("/function/arguments")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        lines.push(format!(
                            "  -> Call {name}({})",
                            stats.shorten(args, MAX_TOOL_ARGS_SNIPPET)
                        ));
                    }
                }
                if !content_txt.is_empty() {
                    // Defensive guard: if an existing compacted archive ever passes through,
                    // never clip it down to 4000 chars or nest wrapper tags.
                    if content_txt.contains("<compacted_conversation_history") {
                        lines.push(content_txt);
                    } else {
                        let label = match role {
                            "user" => format!("[Step {}] User", turn_idx + 1),
                            "assistant" => "Assistant".to_string(),
                            "tool" => "  <- Tool".to_string(),
                            other if !other.is_empty() => other.to_string(),
                            _ => "Note".to_string(),
                        };
                        let cap = if role == "tool" {
                            MAX_TOOL_OUTPUT_SNIPPET
                        } else {
                            4000
                        };
                        lines.push(format!("{label}: {}", stats.shorten(&content_txt, cap)));
                    }
                }
            }
        }
    }
    lines.join("\n")
}

/// Computes the monotonic fold boundary:
/// - If a `pinned_boundary` is already active AND keeping `steps[pinned_boundary..]`
///   stays safely below `dual_trigger`, reuses `pinned_boundary` EXACTLY (giving
///   100% byte-identical folded prefix -> >95% prompt cache hits for ~60+ turns!).
/// - Otherwise, advances the boundary cleanly in one jump down to `keep_recent`
///   native steps (making sure post-fold `dual <= dual_trigger - 4`).
fn compute_watermark_boundary(
    steps: &[Vec<Value>],
    dual_total: usize,
    dual_trigger: usize,
    keep_recent: usize,
    pinned_boundary: usize,
    maximal: bool,
    force_reactive: bool,
) -> usize {
    let total_steps = steps.len();
    if total_steps <= 1 {
        return 0;
    }

    if maximal {
        let keep = keep_recent.max(1).min(total_steps.saturating_sub(1));
        return total_steps.saturating_sub(keep);
    }

    // Check if an existing pinned watermark still keeps post-fold `dual` safely below ceiling!
    if !force_reactive && pinned_boundary > 0 && pinned_boundary < total_steps {
        let tail_items: Vec<Value> = steps[pinned_boundary..]
            .iter()
            .flat_map(|s| s.iter().cloned())
            .collect();
        let tail_dual = count_turn_metrics(&tail_items).dual;
        if tail_dual + 1 < dual_trigger {
            return pinned_boundary;
        }
    }

    // Not over trigger yet -> stay 100% zero-touch!
    if !force_reactive && dual_total < dual_trigger {
        return 0;
    }

    // Advance the watermark to keep up to `keep_recent` trailing steps whose combined
    // `dual` stays comfortably below `dual_trigger` (allowing ~60+ turns of cache hits!).
    let safe_keep = keep_recent.max(2).min(total_steps.saturating_sub(1));
    let tail_dual_cap = if force_reactive {
        (dual_total / 2).clamp(6, safe_keep.max(12))
    } else {
        (dual_trigger / 2)
            .clamp(6, 42)
            .min(dual_trigger.saturating_sub(2).max(1))
    };

    let mut kept_steps = 0usize;
    let mut kept_items: Vec<Value> = Vec::new();
    for step in steps.iter().rev() {
        if kept_steps >= safe_keep {
            break;
        }
        let mut trial = step.clone();
        trial.extend(kept_items.iter().cloned());
        let trial_dual = count_turn_metrics(&trial).dual;
        if kept_steps > 0 && trial_dual > tail_dual_cap {
            break;
        }
        kept_items = trial;
        kept_steps += 1;
    }

    let kept = kept_steps.max(1).min(total_steps.saturating_sub(1));
    let boundary = total_steps - kept;
    if boundary <= pinned_boundary && force_reactive && pinned_boundary + 1 < total_steps {
        // Guarantee reactive fold strictly makes progress past any existing pinned watermark
        (pinned_boundary + 1).min(total_steps - 1)
    } else {
        boundary
    }
}

#[allow(dead_code)]
pub fn fold_body(
    body: &Bytes,
    session_key: Option<&str>,
    dual_trigger: usize,
    keep_recent: usize,
    maximal: bool,
) -> FoldResult {
    fold_body_with_watermark(
        body,
        session_key,
        dual_trigger,
        keep_recent,
        0,
        maximal,
        false,
    )
}

pub fn fold_body_reactive(
    body: &Bytes,
    session_key: Option<&str>,
    keep_recent: usize,
) -> FoldResult {
    let pinned = session_key
        .and_then(|sk| {
            store()
                .lock()
                .ok()?
                .sessions
                .get(sk)
                .map(|s| s.folded_boundary)
        })
        .unwrap_or(0);
    fold_body_with_watermark(
        body,
        session_key,
        DEFAULT_AUTO_PROACTIVE_DUAL,
        keep_recent,
        pinned,
        false,
        true,
    )
}

fn fold_body_with_watermark(
    body: &Bytes,
    session_key: Option<&str>,
    dual_trigger: usize,
    keep_recent: usize,
    pinned_boundary: usize,
    maximal: bool,
    force_reactive: bool,
) -> FoldResult {
    let unchanged = || FoldResult {
        body: body.clone(),
        changed: false,
        orig_items: 0,
        new_items: 0,
        dual_before: 0,
        dual_after: 0,
        stats: FoldStats::default(),
        new_boundary: pinned_boundary,
    };
    let Ok(mut val) = serde_json::from_slice::<Value>(body) else {
        return unchanged();
    };
    let Some(obj) = val.as_object_mut() else {
        return unchanged();
    };

    let (array_key, is_responses) = if obj.get("input").and_then(Value::as_array).is_some() {
        ("input", true)
    } else if obj.get("messages").and_then(Value::as_array).is_some() {
        ("messages", false)
    } else {
        return unchanged();
    };

    let items = obj
        .get(array_key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let orig_items = items.len();
    if orig_items < 3 {
        return unchanged();
    }

    let metrics_before = count_turn_metrics(&items);
    let (preamble, steps) = split_into_turns(&items);

    // Detect client-side auto-compact or thread rewind (same session_key, sharp drop in steps)
    // and reset stale pinned watermark so we never over-fold a freshly compacted thread!
    let mut effective_pinned = pinned_boundary;
    if let Some(sk) = session_key {
        if let Ok(mut st) = store().lock() {
            if let Some(entry) = st.sessions.get_mut(sk) {
                if !force_reactive
                    && entry.last_total_steps > 0
                    && steps.len().saturating_add(4) < entry.last_total_steps
                {
                    entry.folded_boundary = 0;
                    effective_pinned = 0;
                }
                if !force_reactive {
                    entry.last_total_steps = steps.len();
                }
            }
        }
    }

    let fold_n = compute_watermark_boundary(
        &steps,
        metrics_before.dual,
        dual_trigger,
        keep_recent,
        effective_pinned,
        maximal,
        force_reactive,
    );
    if fold_n == 0 {
        return unchanged();
    }

    let folded_steps = &steps[..fold_n];
    let recent_steps = &steps[fold_n..];

    // Compute deterministic prefix hash over folded_steps
    let prefix_hash = {
        let mut raw = String::new();
        for s in folded_steps {
            for item in s {
                raw.push_str(&item.to_string());
                raw.push('\n');
            }
        }
        sha256_hex(raw.as_bytes())
    };
    let cache_key = format!(
        "{}:{}:{}",
        session_key.unwrap_or("global"),
        array_key,
        &prefix_hash[..24]
    );

    // Cache `(transcript, attachments)` together so cache hits are 100% byte-identical
    // AND preserve screenshots from both `content` and tool `output`!
    let (transcript, mut attachments, stats) = if let Some(cached) =
        store().lock().ok().and_then(|mut s| {
            s.folds.get_mut(&cache_key).map(|e| {
                e.touched = Instant::now();
                (e.transcript.clone(), e.attachments.clone(), e.stats)
            })
        }) {
        cached
    } else {
        let mut stats = FoldStats {
            steps: fold_n,
            ..Default::default()
        };
        let mut att = Vec::new();
        let mut sections = Vec::with_capacity(folded_steps.len());
        for (i, s) in folded_steps.iter().enumerate() {
            let rendered = render_turn_to_transcript(i, s, is_responses, &mut att, &mut stats);
            if !rendered.is_empty() {
                sections.push(rendered);
            }
        }
        if att.len() > MAX_PRESERVED_ATTACHMENTS {
            stats.omitted_attachments = att.len() - MAX_PRESERVED_ATTACHMENTS;
            att.drain(..stats.omitted_attachments);
        }
        let mut combined = sections.join("\n\n");
        if combined.chars().count() > MAX_FOLDED_ARCHIVE_CHARS {
            combined = stats.shorten(&combined, MAX_FOLDED_ARCHIVE_CHARS);
        }
        let wrapped = format!(
            "<compacted_conversation_history steps=\"1-{fold_n}\" truncations=\"{}\" omitted_attachments=\"{}\" note=\"Earlier steps summarized. Long arguments, results and messages may be truncated. Re-read original files or ask for missing details before relying on omitted content.\">\n{combined}\n</compacted_conversation_history>",
            stats.truncations, stats.omitted_attachments
        );
        if let Ok(mut s) = store().lock() {
            s.prune_if_needed();
            s.folds.insert(
                cache_key,
                FoldCacheEntry {
                    stats,
                    transcript: wrapped.clone(),
                    attachments: att.clone(),
                    touched: Instant::now(),
                },
            );
        }
        (wrapped, att, stats)
    };

    let folded_item = if is_responses {
        let mut content = vec![json!({
            "type": "input_text",
            "text": transcript
        })];
        content.append(&mut attachments);
        json!({
            "type": "message",
            "role": "user",
            "content": content
        })
    } else if attachments.is_empty() {
        json!({
            "role": "user",
            "content": transcript
        })
    } else {
        let mut content = vec![json!({
            "type": "text",
            "text": transcript
        })];
        content.append(&mut attachments);
        json!({
            "role": "user",
            "content": content
        })
    };

    // Strip `previous_response_id` because `input` now carries the full compacted history
    obj.remove("previous_response_id");

    // Reassemble: preamble + folded_item + [optional assistant ack] + recent_steps
    let mut new_arr: Vec<Value> = Vec::with_capacity(preamble.len() + 2 + recent_steps.len() * 3);
    new_arr.extend(preamble);
    new_arr.push(folded_item);

    // Prevent two consecutive `role: "user"` items on strict Chat/Anthropic bridges
    let tail_starts_with_user = recent_steps
        .first()
        .and_then(|s| s.first())
        .is_some_and(is_user_turn_start);
    if !is_responses && tail_starts_with_user {
        new_arr.push(json!({
            "role": "assistant",
            "content": "Continuing from the summary and recent messages."
        }));
    }

    // Track emitted call_ids in recent_steps to guarantee ZERO orphaned tool outputs
    let mut seen_call_ids: HashSet<String> = HashSet::new();
    for s in recent_steps {
        for item in s {
            collect_emitted_call_ids(item, &mut seen_call_ids);
            let it = item.get("type").and_then(Value::as_str).unwrap_or("");
            if matches!(
                it,
                "function_call_output"
                    | "custom_tool_call_output"
                    | "local_shell_call_output"
                    | "shell_call_output"
                    | "apply_patch_call_output"
                    | "computer_call_output"
            ) {
                if let Some(cid) = item.get("call_id").and_then(Value::as_str) {
                    if !seen_call_ids.contains(cid) {
                        continue;
                    }
                }
            } else if it == "mcp_approval_response" {
                if let Some(cid) = item.get("approval_request_id").and_then(Value::as_str) {
                    if !seen_call_ids.contains(cid) {
                        continue;
                    }
                }
            } else if item.get("role").and_then(Value::as_str) == Some("tool") {
                if let Some(cid) = item.get("tool_call_id").and_then(Value::as_str) {
                    if !seen_call_ids.contains(cid) {
                        continue;
                    }
                }
            } else if item.get("role").and_then(Value::as_str) == Some("user") {
                // Filter orphaned Anthropic `tool_result` blocks inside user content arrays
                if let Some(arr_c) = item.get("content").and_then(Value::as_array) {
                    if arr_c
                        .iter()
                        .any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
                    {
                        let mut filtered_item = item.clone();
                        if let Some(fc) = filtered_item
                            .get_mut("content")
                            .and_then(Value::as_array_mut)
                        {
                            fc.retain(|b| {
                                if b.get("type").and_then(Value::as_str) == Some("tool_result") {
                                    b.get("tool_use_id")
                                        .and_then(Value::as_str)
                                        .is_some_and(|id| seen_call_ids.contains(id))
                                } else {
                                    true
                                }
                            });
                            if fc.is_empty() {
                                continue;
                            }
                        }
                        new_arr.push(filtered_item);
                        continue;
                    }
                }
            }
            new_arr.push(item.clone());
        }
    }

    let metrics_after = count_turn_metrics(&new_arr);
    let new_items = new_arr.len();
    if new_items >= orig_items && metrics_after.dual >= metrics_before.dual && !force_reactive {
        return unchanged();
    }

    obj.insert(array_key.to_string(), Value::Array(new_arr));
    let Ok(vec) = serde_json::to_vec(&val) else {
        return unchanged();
    };
    FoldResult {
        body: Bytes::from(vec),
        changed: true,
        orig_items,
        new_items,
        dual_before: metrics_before.dual,
        dual_after: metrics_after.dual,
        stats,
        new_boundary: fold_n,
    }
}

// ---------------------------------------------------------------------------
// 3. On-Demand `/v1/responses/compact` Escalation (cached per prefix)
// ---------------------------------------------------------------------------

/// Calls `{base_url}/responses/compact` when bounded folding alone cannot clear
/// a hard context/turn ceiling, caching the compacted output per conversation prefix.
pub async fn try_compact_escalation(
    client: &reqwest::Client,
    base_url: &str,
    headers: &reqwest::header::HeaderMap,
    body: &Bytes,
    session_key: Option<&str>,
) -> Option<Bytes> {
    let mut val: Value = serde_json::from_slice(body).ok()?;
    let obj = val.as_object_mut()?;
    let model = obj.get("model")?.as_str()?.trim().to_string();
    let input = obj.get("input")?.as_array()?.clone();
    if model.is_empty() || input.len() < 4 {
        return None;
    }

    // Turn-aligned 80% prefix split via `split_into_turns` so we NEVER sever a `*_call`
    // from its `*_output` or detach `reasoning` from its following item!
    let (preamble, steps) = split_into_turns(&input);
    if steps.len() < 3 {
        return None;
    }
    let compact_step_count = ((steps.len() * 4) / 5).max(1).min(steps.len() - 1);
    let mut prefix_items: Vec<Value> = preamble;
    for s in &steps[..compact_step_count] {
        prefix_items.extend(s.iter().cloned());
    }
    let tail_items: Vec<Value> = steps[compact_step_count..]
        .iter()
        .flat_map(|s| s.iter().cloned())
        .collect();

    let prefix_str = serde_json::to_string(&prefix_items).unwrap_or_default();
    let key = format!(
        "{}:{}",
        session_key.unwrap_or("global"),
        &sha256_hex(prefix_str.as_bytes())[..24]
    );
    if let Some(cached) = store().lock().ok().and_then(|mut s| {
        s.compacts.get_mut(&key).map(|e| {
            e.touched = Instant::now();
            e.output.clone()
        })
    }) {
        let mut combined = cached;
        combined.extend(tail_items);
        obj.insert("input".to_string(), Value::Array(combined));
        obj.remove("previous_response_id");
        return serde_json::to_vec(&val).ok().map(Bytes::from);
    }

    let mut compact_req = json!({
        "model": model,
        "input": prefix_items,
    });
    if let Some(inst) = obj.get("instructions").and_then(Value::as_str) {
        if !inst.is_empty() {
            compact_req["instructions"] = json!(inst);
        }
    }

    let compact_url = format!("{}/responses/compact", base_url.trim_end_matches('/'));
    let mut req_headers = headers.clone();
    req_headers.remove(reqwest::header::CONTENT_LENGTH);
    req_headers.remove(reqwest::header::CONTENT_ENCODING);
    req_headers.insert(
        reqwest::header::CONTENT_TYPE,
        reqwest::header::HeaderValue::from_static("application/json"),
    );

    let resp = client
        .post(&compact_url)
        .headers(req_headers)
        .timeout(std::time::Duration::from_secs(20))
        .json(&compact_req)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let compact_json = crate::reply::json(resp, crate::reply::MAX_ANSWER).await?;
    let output = compact_json
        .get("output")
        .and_then(Value::as_array)?
        .clone();
    if output.is_empty() {
        return None;
    }

    if let Ok(mut s) = store().lock() {
        s.prune_if_needed();
        s.compacts.insert(
            key,
            CompactCacheEntry {
                output: output.clone(),
                touched: Instant::now(),
            },
        );
    }
    let mut combined = output;
    combined.extend(tail_items);
    obj.insert("input".to_string(), Value::Array(combined));
    obj.remove("previous_response_id");
    serde_json::to_vec(&val).ok().map(Bytes::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn make_responses_turns(n: usize) -> Value {
        let mut input = vec![json!({"role": "developer", "content": "You are Codex."})];
        for i in 0..n {
            input.push(json!({
                "type": "message",
                "role": "user",
                "content": [{ "type": "input_text", "text": format!("User task {i}") }]
            }));
            input.push(json!({
                "type": "function_call",
                "call_id": format!("call_{i}"),
                "name": "shell",
                "arguments": format!("{{\"cmd\":\"echo step {i}\"}}")
            }));
            input.push(json!({
                "type": "function_call_output",
                "call_id": format!("call_{i}"),
                "output": format!("step {i} ok")
            }));
            input.push(json!({
                "type": "message",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": format!("Done {i}") }]
            }));
        }
        json!({
            "model": "gpt-6.3-astra",
            "prompt_cache_key": "sess_test_1",
            "input": input
        })
    }

    #[test]
    fn decode_inbound_gzip_body_round_trips() {
        let original =
            br#"{"model":"gpt-6.3-astra","stream":true,"input":[{"role":"user","content":"hi"}]}"#;
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(original).unwrap();
        let gz = Bytes::from(enc.finish().unwrap());
        let mut h = axum::http::HeaderMap::new();
        h.insert(
            axum::http::header::CONTENT_ENCODING,
            "gzip".parse().unwrap(),
        );
        let decoded = decode_inbound_body(&h, &gz).expect("gzip should decode");
        assert_eq!(decoded.as_ref(), original);
    }

    #[test]
    fn decode_inbound_zstd_body_round_trips() {
        let original =
            br#"{"model":"gpt-6.3-astra","stream":true,"input":[{"role":"user","content":"hi"}]}"#;
        let zst_frame: &[u8] = &[
            40, 181, 47, 253, 32, 80, 77, 2, 0, 2, 69, 17, 24, 144, 167, 26, 3, 162, 84, 22, 179,
            221, 214, 168, 228, 131, 223, 255, 129, 65, 228, 111, 205, 198, 238, 44, 1, 47, 240,
            54, 133, 241, 77, 185, 73, 9, 30, 107, 178, 54, 158, 71, 233, 14, 128, 111, 91, 201,
            60, 178, 233, 226, 168, 164, 46, 123, 92, 116, 89, 33, 196, 80, 144, 93, 132, 241, 147,
            3, 133, 118, 1, 0,
        ];
        let mut h = axum::http::HeaderMap::new();
        h.insert(
            axum::http::header::CONTENT_ENCODING,
            "zstd".parse().unwrap(),
        );
        let decoded = decode_inbound_body(&h, &Bytes::from_static(zst_frame))
            .expect("zstd Codex frame should decode");
        assert_eq!(decoded.as_ref(), original);
    }

    #[test]
    fn auto_mode_is_zero_touch_below_threshold() {
        let raw = Bytes::from(make_responses_turns(12).to_string());
        let out = preflight(
            raw.clone(),
            Some("p:zero_touch"),
            FilterMode::Auto,
            0,
            20,
            0,
            false,
        );
        assert!(!out.folded);
        assert!(!out.decrypt_repaired);
        assert!(out.session_alias.is_none());
        assert_eq!(out.body, raw);
    }

    #[test]
    fn auto_mode_proactively_compacts_at_default_86_and_pins_watermark_for_cache() {
        // 50 user+tool+assistant turns => 50*2 = 100 u2_assistant_calls (> 86 proactive ceiling!)
        let sk = "p:proactive_watermark";
        let b50 = Bytes::from(make_responses_turns(50).to_string());
        let p1 = preflight(b50, Some(sk), FilterMode::Auto, 0, 20, 0, false);
        assert!(
            p1.folded,
            "Auto mode must proactively compact when dual >= 86"
        );
        assert!(
            p1.dual_after < 60,
            "Post-fold dual={} must be well below 100",
            p1.dual_after
        );

        let v1: Value = serde_json::from_slice(&p1.body).unwrap();
        let folded_txt_1 = v1["input"][1]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();

        // Next 5 turns MUST reuse the EXACT SAME pinned folded watermark -> 100% cache hit!
        for extra in 1..=5 {
            let bn = Bytes::from(make_responses_turns(50 + extra).to_string());
            let pn = preflight(bn, Some(sk), FilterMode::Auto, 0, 20, 0, false);
            assert!(pn.folded);
            let vn: Value = serde_json::from_slice(&pn.body).unwrap();
            let folded_txt_n = vn["input"][1]["content"][0]["text"].as_str().unwrap();
            assert_eq!(
                folded_txt_1, folded_txt_n,
                "Pinned watermark must keep byte-identical folded prefix on turn +{}",
                extra
            );
        }
    }

    #[test]
    fn dual_metric_counts_v1_blocks_and_u2_calls_while_skipping_keepalives() {
        let items = vec![
            json!({"role":"user","content":"start"}),
            json!({"role":"assistant","id":"msg_subfirst_1","content":[{"type":"output_text","text":"   "}]}),
            json!({"type":"reasoning","summary":[]}),
            json!({"type":"custom_tool_call","call_id":"c1","name":"exec","input":"ls"}),
            json!({"type":"custom_tool_call_output","call_id":"c1","output":"ok"}),
            json!({"role":"assistant","content":[{"type":"output_text","text":"done"}]}),
        ];
        let m = count_turn_metrics(&items);
        // Keepalive skipped; block 1 = reasoning+custom_tool_call, block 2 = assistant
        assert_eq!(m.v1_blocks, 2);
        // u2 = 1 custom_tool_call + 1 non-keepalive assistant = 2
        assert_eq!(m.u2_assistant_calls, 2);
        assert_eq!(m.dual, 2);
    }

    #[test]
    fn native_attachments_from_content_and_tool_output_survive_cache_hit() {
        let mut req = make_responses_turns(30);
        req["input"][1]["content"] = json!([
            { "type": "input_text", "text": "Inspect this screenshot" },
            { "type": "input_image", "image_url": "data:image/png;base64,AAAA" }
        ]);
        req["input"][3]["output"] = json!([
            { "type": "input_text", "text": "Rendered screenshot" },
            { "type": "input_image", "image_url": "data:image/png;base64,BBBB" }
        ]);
        let body = Bytes::from(req.to_string());
        let r1 = fold_body_reactive(&body, Some("p:img_cache"), 5);
        // Second call hits FoldCacheEntry -> MUST still keep BOTH screenshots!
        let r2 = fold_body_reactive(&body, Some("p:img_cache"), 5);
        assert!(r1.changed && r2.changed);
        for res in [r1, r2] {
            let v: Value = serde_json::from_slice(&res.body).unwrap();
            let content = v["input"][1]["content"].as_array().unwrap();
            assert!(content
                .iter()
                .any(|p| p["image_url"] == "data:image/png;base64,AAAA"));
            assert!(content
                .iter()
                .any(|p| p["image_url"] == "data:image/png;base64,BBBB"));
        }
    }

    #[test]
    fn decrypt_repair_strips_rs_and_amsg_and_encrypted_outputs() {
        let req = json!({
            "model": "gpt-6.3-astra",
            "previous_response_id": "resp_old_provider",
            "input": [
                { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "hi" }] },
                { "type": "reasoning", "id": "rs_deadbeef", "summary": [], "encrypted_content": "opaque_a" },
                { "type": "reasoning", "id": "rs_keep", "summary": [{ "type": "summary_text", "text": "checked file" }], "encrypted_content": "opaque_b" },
                { "type": "agent_message", "id": "amsg_1234", "author": "/root/a", "content": [{ "type": "input_text", "text": "done" }], "encrypted_content": "opaque_c" },
                { "type": "compaction", "encrypted_content": "opaque_compact" },
                { "type": "custom_tool_call", "call_id": "c1", "name": "shell", "input": "ls" },
                { "type": "custom_tool_call_output", "call_id": "c1", "output": "ok", "encrypted_content": "opaque_out" }
            ]
        });
        let (repaired, changed) = strip_undecryptable_content(&Bytes::from(req.to_string()));
        assert!(changed);
        let v: Value = serde_json::from_slice(&repaired).unwrap();
        assert!(v.get("previous_response_id").is_none());
        let arr = v["input"].as_array().unwrap();
        assert_eq!(arr.len(), 5);
        assert!(arr[2].get("id").is_none(), "amsg_* id must be stripped");
        assert!(arr[2].get("encrypted_content").is_none());
        assert_eq!(arr[4]["output"], "ok");
    }

    #[test]
    fn epoch_session_rotation_emits_valid_uuidv7_across_headers_and_body() {
        let raw = Bytes::from(
            json!({
                "model": "gpt-6.3-astra",
                "prompt_cache_key": "orig_sess",
                "client_metadata": { "session_id": "orig_sess", "thread_id": "orig_t" },
                "input": [{ "role": "user", "content": "hi" }]
            })
            .to_string(),
        );
        let sk = "p:epoch_v7";
        let _ = preflight(raw.clone(), Some(sk), FilterMode::Auto, 0, 20, 1, false);
        let r2 = preflight(raw, Some(sk), FilterMode::Auto, 0, 20, 1, false);
        assert!(r2.rotated_epoch);
        let alias = r2.session_alias.unwrap();
        // RFC 9562 UUIDv7 format: 36 chars, version '7' at index 14
        assert_eq!(alias.len(), 36);
        assert_eq!(alias.as_bytes()[14], b'7');
        let v2: Value = serde_json::from_slice(&r2.body).unwrap();
        assert_eq!(v2["prompt_cache_key"], alias);
        assert_eq!(v2["client_metadata"]["session_id"], alias);

        let mut hdrs = reqwest::header::HeaderMap::new();
        hdrs.insert("x-codex-window-id", "old-uuid:2".parse().unwrap());
        hdrs.insert("thread-id", "old-uuid".parse().unwrap());
        apply_session_alias_to_headers(&mut hdrs, &alias);
        assert_eq!(hdrs["x-codex-window-id"], format!("{alias}:2"));
        assert_eq!(hdrs["thread-id"], alias);
    }

    #[test]
    fn clipping_and_omitted_attachments_are_counted_on_cached_prefixes_too() {
        let mut request = make_responses_turns(120);
        let images = request["input"][1]["content"].as_array_mut().unwrap();
        for n in 0..MAX_PRESERVED_ATTACHMENTS + 3 {
            images.push(json!({"type":"input_image", "image_url":format!("data:image/png;base64,fixture{n}")}));
        }
        request["input"][3]["output"] = json!(format!(
            "{}middle-only{}",
            "x".repeat(1400),
            "z".repeat(1400)
        ));
        let body = Bytes::from(request.to_string());
        let run = || fold_body(&body, Some("accounted-loss"), 86, 20, false);
        let first = run();
        assert!(first.changed && first.stats.steps > 0);
        assert_eq!(
            (first.stats.truncations, first.stats.omitted_attachments),
            (1, 3)
        );
        let answer = String::from_utf8_lossy(&first.body);
        assert!(answer.contains("omitted_attachments") && answer.contains("chars omitted"));
        assert!(!answer.contains("middle-only"));
        let cached = run();
        assert_eq!(cached.stats, first.stats);
        assert_eq!(cached.body, first.body);
        let off = preflight(
            body.clone(),
            Some("accounted-loss"),
            FilterMode::Off,
            86,
            20,
            0,
            false,
        );
        assert_eq!(off.body, body);
        assert_eq!(off.fold_stats, FoldStats::default());
    }

    #[test]
    fn single_prompt_120_autonomous_codex_tool_steps_with_reminders_keep_recent_tail() {
        let mut input = vec![
            json!({"role": "developer", "content": "You are Codex."}),
            json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Build the entire project end to end"}]}),
        ];
        // Realistic Codex Desktop rollout: 1 user prompt + 120 autonomous custom_tool_call +
        // local_shell_call + apply_patch_call steps interleaved with `<current_time_reminder>`!
        for i in 0..120 {
            let cid = format!("auto_call_{i}");
            input.push(json!({"type": "reasoning", "summary": [{"type": "summary_text", "text": format!("step {i}")}]}));
            match i % 3 {
                0 => {
                    input.push(json!({"type": "custom_tool_call", "call_id": cid, "name": "exec", "input": format!("step {i}")}));
                    input.push(json!({"type": "custom_tool_call_output", "call_id": cid, "output": [{"type": "input_text", "text": format!("result {i}")}]}));
                }
                1 => {
                    input.push(json!({"type": "local_shell_call", "call_id": cid, "action": {"command": ["echo", format!("{i}")]}}));
                    input.push(json!({"type": "local_shell_call_output", "call_id": cid, "output": format!("shell {i}")}));
                }
                _ => {
                    input.push(json!({"type": "apply_patch_call", "call_id": cid, "operation": {"path": "a.rs"}}));
                    input.push(json!({"type": "apply_patch_call_output", "call_id": cid, "output": "patched"}));
                }
            }
            input.push(json!({"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "<current_time_reminder>It is 2026-12-26</current_time_reminder>"}]}));
        }
        let body = Bytes::from(json!({"model": "gpt-6.3-astra", "input": input}).to_string());
        let res = preflight(
            body,
            Some("p:single_auto_120"),
            FilterMode::Auto,
            0,
            20,
            0,
            false,
        );
        assert!(
            res.folded,
            "Single-prompt 120-step autonomous Codex session MUST proactively compact!"
        );
        assert!(
            res.dual_after < 40,
            "Post-fold dual={} must be well below 100!",
            res.dual_after
        );

        let v: Value = serde_json::from_slice(&res.body).unwrap();
        let arr = v["input"].as_array().unwrap();
        assert_eq!(arr[0]["role"], "developer");
        let folded_txt = arr[1]["content"][0]["text"].as_str().unwrap();
        assert!(folded_txt.contains("may be truncated"));
        assert!(folded_txt.contains("Build the entire project end to end"));
        assert!(
            !folded_txt.contains("<current_time_reminder>"),
            "Time reminder spam must be filtered from folded archive"
        );
        // Verify ZERO orphaned tool outputs in the native recent tail
        let mut seen = HashSet::new();
        for item in &arr[2..] {
            collect_emitted_call_ids(item, &mut seen);
            let it = item.get("type").and_then(Value::as_str).unwrap_or("");
            if is_responses_tool_output_type(it) {
                assert!(
                    seen.contains(item["call_id"].as_str().unwrap()),
                    "Orphaned {it} in folded tail!"
                );
            }
        }
    }

    #[test]
    fn real_world_relay_errors_are_classified_accurately() {
        assert!(is_turn_or_history_limit_error(
            400,
            "当前会话模型已回复 100 轮，达到上限"
        ));
        assert!(is_turn_or_history_limit_error(
            200,
            "session_turn_limit_exceeded: this conversation has reached 100 model turns"
        ));
        assert!(is_turn_or_history_limit_error(
            400,
            "上下文过长，请开启新对话"
        ));
        assert!(is_decrypt_error(400, "the encrypted content for item amsg_123 could not be verified. reason: encrypted content hydration failed"));
        assert!(is_decrypt_error(
            200,
            "invalid_encrypted_content: organization_id did not match"
        ));
        assert!(is_session_request_limit_error(
            429,
            "本会话累计调用已达 100 次上限"
        ));
        assert!(!is_turn_or_history_limit_error(400, "invalid api key"));
        // B9 regressions: schema errors and standard RPM 429s must NOT false-trigger!
        assert!(!is_turn_or_history_limit_error(
            400,
            "invalid schema in input array at index 2"
        ));
        assert!(!is_session_request_limit_error(
            429,
            "rate_limit_error: request_limit_exceeded per minute"
        ));
    }

    #[test]
    fn multi_member_gzip_and_multi_header_encoding_decode_completely() {
        let p1 = br#"{"model":"gpt-6.3-astra","#;
        let p2 = br#""stream":true,"input":[]}"#;
        let mut combined_gz = Vec::new();
        for part in [&p1[..], &p2[..]] {
            let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            enc.write_all(part).unwrap();
            combined_gz.extend(enc.finish().unwrap());
        }
        let mut h = axum::http::HeaderMap::new();
        h.append(
            axum::http::header::CONTENT_ENCODING,
            "identity".parse().unwrap(),
        );
        h.append(
            axum::http::header::CONTENT_ENCODING,
            "gzip".parse().unwrap(),
        );
        let decoded = decode_inbound_body(&h, &Bytes::from(combined_gz))
            .expect("multi-member gzip across multiple headers must decode completely");
        assert_eq!(
            decoded.as_ref(),
            br#"{"model":"gpt-6.3-astra","stream":true,"input":[]}"#
        );
    }

    #[test]
    fn watermark_resets_after_client_compact_and_preserves_additional_tools() {
        let sk = "p:client_compact_reset";
        // Turn 90 triggers proactive fold and pins watermark
        let mut input90 = vec![
            json!({"role": "developer", "content": "sys"}),
            json!({"type": "additional_tools", "id": "at_1", "role": "developer", "tools": [{"name": "exec"}]}),
            json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "go"}]}),
        ];
        for i in 0..90 {
            input90.push(json!({"type": "custom_tool_call", "call_id": format!("c{i}"), "name": "exec", "input": "x"}));
            input90.push(json!({"type": "custom_tool_call_output", "call_id": format!("c{i}"), "output": "ok"}));
        }
        let r1 = preflight(
            Bytes::from(json!({"model": "gpt-6.3-astra", "input": input90}).to_string()),
            Some(sk),
            FilterMode::Auto,
            0,
            20,
            0,
            false,
        );
        assert!(r1.folded);
        // Verify additional_tools survived untouched in preamble!
        let v1: Value = serde_json::from_slice(&r1.body).unwrap();
        assert!(
            v1["input"]
                .as_array()
                .unwrap()
                .iter()
                .any(|it| it.get("type").and_then(Value::as_str) == Some("additional_tools")),
            "additional_tools must remain pinned in preamble"
        );

        // Client runs its own 230k auto-compact: thread drops to 3 steps!
        let compact_body = Bytes::from(make_responses_turns(3).to_string());
        let r_compact = preflight(compact_body, Some(sk), FilterMode::Auto, 0, 20, 0, false);
        assert!(!r_compact.folded);

        // Later grows to 35 steps (dual=70 < 86): stale watermark MUST have been reset (stay zero-touch!)
        let mid_body = Bytes::from(make_responses_turns(35).to_string());
        let r_mid = preflight(mid_body, Some(sk), FilterMode::Auto, 0, 20, 0, false);
        assert!(
            !r_mid.folded,
            "After client auto-compact reset, dual=70 (<86) must stay zero-touch!"
        );
    }

    #[test]
    fn parallel_tool_bursts_fold_down_comfortably_below_ceiling() {
        let mut input = vec![
            json!({"role": "developer", "content": "sys"}),
            json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "go"}]}),
        ];
        // 25 steps x 4 parallel tool calls each => dual = 100
        for s in 0..25 {
            for k in 0..4 {
                input.push(json!({"type": "custom_tool_call", "call_id": format!("c{s}_{k}"), "name": "exec", "input": "x"}));
            }
            for k in 0..4 {
                input.push(json!({"type": "custom_tool_call_output", "call_id": format!("c{s}_{k}"), "output": "ok"}));
            }
        }
        let r = preflight(
            Bytes::from(json!({"model": "gpt-6.3-astra", "input": input}).to_string()),
            Some("p:parallel_burst"),
            FilterMode::Auto,
            0,
            20,
            0,
            false,
        );
        assert!(r.folded);
        assert!(
            r.dual_after <= 44,
            "Parallel burst fold must leave >=40 turns of cache headroom, got dual_after={}",
            r.dual_after
        );
    }
}
