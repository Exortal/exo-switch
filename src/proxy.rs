use crate::anti_luna::{
    blocked, blocked_protocol_model, extract_model_from_value, luna_block_response, scan_sse_lines,
    strip_blocked_models,
};
use crate::codex_tools::CallShapes;
use crate::config::{
    normalize_base_url, resolve_active_provider, resolve_provider_display_name, trace_line,
    ProviderEntry, ProxyConfig,
};
use crate::features::{
    anthropic_json_to_responses_json, chat_json_to_responses_json, extract_tokens_from_sse_line,
    extract_usage_tokens_full, load_usage_stats, pick_failover_candidates,
    responses_to_anthropic_messages, responses_to_chat_completions, save_usage_stats,
    AnthropicToResponsesSse, ChatToResponsesSse, CircuitBreaker, DailyTokenBucket,
    PersistedUsageStats, TokenUsage,
};
use crate::wire::gemini;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BridgeMode {
    None,
    Chat,
    Anthropic,
    Gemini,
}

static CLAUDE_ALIAS_MAP: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
static CLAUDE_DOT_RE: OnceLock<Regex> = OnceLock::new();

fn claude_alias_map() -> &'static Mutex<HashMap<String, String>> {
    CLAUDE_ALIAS_MAP.get_or_init(|| {
        let mut initial = HashMap::new();
        let path = crate::config::claude_desktop_aliases_path();
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(map) =
                serde_json::from_str::<HashMap<String, String>>(raw.trim_start_matches('\u{feff}'))
            {
                initial = map;
            }
        }
        Mutex::new(initial)
    })
}

/// Reads the saved names again after they were put back by an undo.
pub fn reload_claude_model_aliases() {
    let saved = std::fs::read_to_string(crate::config::claude_desktop_aliases_path())
        .ok()
        .and_then(|raw| serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok())
        .unwrap_or_default();
    if let Ok(mut map) = claude_alias_map().lock() {
        *map = saved;
    }
}

/// The combined-list ID behind the model name an app sent. `Err` if the name was
/// Exo's but no longer stands for a model.
pub fn combined_model_id(model: &str) -> Result<Option<String>, ()> {
    let base = strip_one_m_suffix(model);
    if let Some(id) = crate::aggregation::canonical(base) {
        return Ok(Some(id));
    }
    let known = claude_alias_map()
        .lock()
        .ok()
        .and_then(|m| m.get(base).cloned());
    match known.as_deref().and_then(crate::aggregation::canonical) {
        Some(id) => Ok(Some(id)),
        None if crate::wiring::is_lasting_claude_route(base) => Err(()),
        None => Ok(None),
    }
}

pub fn register_claude_model_aliases(aliases: &[(String, String)]) {
    if let Ok(mut map) = claude_alias_map().lock() {
        map.clear();
        for (alias, upstream) in aliases {
            let a = alias.trim();
            let u = upstream.trim();
            if !a.is_empty() && !u.is_empty() && a != u {
                map.insert(a.to_string(), u.to_string());
            }
        }
        if let Ok(body) = serde_json::to_string_pretty(&*map) {
            let path = crate::config::claude_desktop_aliases_path();
            let _ = crate::config::atomic_write_file(&path, format!("{}\n", body).as_bytes());
        }
    }
}

fn strip_one_m_suffix(model: &str) -> &str {
    let trimmed = model.trim();
    if trimmed.len() >= 4
        && trimmed.is_char_boundary(trimmed.len() - 4)
        && trimmed[trimmed.len() - 4..].eq_ignore_ascii_case("[1m]")
    {
        trimmed[..trimmed.len() - 4].trim_end()
    } else {
        trimmed
    }
}

fn model_bytes_regex() -> &'static Regex {
    static MODEL_BYTES_RE: OnceLock<Regex> = OnceLock::new();
    MODEL_BYTES_RE.get_or_init(|| Regex::new(r#""model"\s*:\s*"([^"]{1,160})""#).unwrap())
}

fn normalize_claude_model_id(raw_id: &str) -> String {
    let re =
        CLAUDE_DOT_RE.get_or_init(|| Regex::new(r"(?i)(claude-[a-z0-9-]+?-\d+)\.(\d+)").unwrap());
    let clean = re.replace_all(raw_id, "$1-$2").to_string();
    if clean != raw_id {
        if let Ok(mut map) = claude_alias_map().lock() {
            if map.len() >= 4096 && !map.contains_key(&clean) {
                map.clear();
            }
            map.insert(clean.clone(), raw_id.to_string());
        }
    }
    clean
}

fn normalize_claude_models_json(raw: &Bytes) -> Bytes {
    let Ok(mut val) = serde_json::from_slice::<Value>(raw) else {
        return raw.clone();
    };
    let mut changed = false;
    if let Some(arr) = val.get_mut("data").and_then(|v| v.as_array_mut()) {
        for item in arr.iter_mut() {
            if let Some(id_str) = item
                .get("id")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
            {
                let clean = normalize_claude_model_id(&id_str);
                if clean != id_str {
                    if let Some(obj) = item.as_object_mut() {
                        obj.insert("id".into(), Value::String(clean));
                        changed = true;
                    }
                }
            }
        }
    }
    if changed {
        serde_json::to_vec(&val)
            .map(Bytes::from)
            .unwrap_or_else(|_| raw.clone())
    } else {
        raw.clone()
    }
}

fn resolve_claude_model_alias(model: &str, body: Bytes) -> (String, Bytes) {
    let base = strip_one_m_suffix(model);
    let mapped = claude_alias_map()
        .lock()
        .ok()
        .and_then(|m| m.get(model).or_else(|| m.get(base)).cloned());
    if let Some(upstream_id) = mapped {
        if upstream_id != model {
            let rewritten = rewrite_request_model(&body, &upstream_id);
            return (upstream_id, rewritten);
        }
    }
    if base != model && !base.is_empty() {
        let rewritten = rewrite_request_model(&body, base);
        return (base.to_string(), rewritten);
    }
    (model.to_string(), body)
}

const CHROME_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const DEFAULT_CODEX_UA: &str = "codex_cli_rs/0.164.0 (Windows 10.0.22631; x86_64)";
const DEFAULT_CLAUDE_UA: &str = "claude-cli/2.1.0 (external, cli)";

fn observed_ua_store() -> &'static Mutex<(Option<String>, Option<String>, Option<String>)> {
    static STORE: OnceLock<Mutex<(Option<String>, Option<String>, Option<String>)>> =
        OnceLock::new();
    STORE.get_or_init(|| Mutex::new((None, None, None)))
}

pub(crate) fn record_observed_ua(ua: &str) {
    let trimmed = ua.trim();
    if trimmed.is_empty() || trimmed.len() > 256 {
        return;
    }
    let low = trimmed.to_ascii_lowercase();
    if let Ok(mut g) = observed_ua_store().lock() {
        if low.contains("codex") {
            g.0 = Some(trimmed.to_string());
        } else if low.contains("claude") {
            g.1 = Some(trimmed.to_string());
        }
        g.2 = Some(trimmed.to_string());
    }
}

pub(crate) fn last_codex_ua() -> String {
    observed_ua_store()
        .lock()
        .ok()
        .and_then(|g| g.0.clone())
        .unwrap_or_else(|| DEFAULT_CODEX_UA.to_string())
}

pub(crate) fn last_claude_ua() -> String {
    observed_ua_store()
        .lock()
        .ok()
        .and_then(|g| g.1.clone())
        .unwrap_or_else(|| DEFAULT_CLAUDE_UA.to_string())
}

pub(crate) fn last_any_ua() -> String {
    observed_ua_store()
        .lock()
        .ok()
        .and_then(|g| g.2.clone().or_else(|| g.0.clone()).or_else(|| g.1.clone()))
        .unwrap_or_else(|| DEFAULT_CODEX_UA.to_string())
}

fn apply_anthropic_compat_headers(
    headers: &mut reqwest::header::HeaderMap,
    api_key: &str,
    eff_sub: &str,
    base_url: &str,
    model: &str,
) {
    let bl = base_url.to_ascii_lowercase();
    let ml = model.to_ascii_lowercase();
    let is_anth = eff_sub.to_ascii_lowercase().starts_with("messages")
        || bl.contains("anthropic.com")
        || bl.contains("routixai")
        || ml.starts_with("claude");
    if !is_anth {
        return;
    }
    // Preserve single-auth parity: only inject x-api-key if Authorization was not sent
    // (or when hitting official anthropic.com / routixai which expect x-api-key — in which
    // case remove Authorization so we never leak dual auth headers).
    let needs_x_api_key = !headers.contains_key(reqwest::header::AUTHORIZATION)
        || bl.contains("anthropic.com")
        || bl.contains("routixai");
    if needs_x_api_key && !api_key.is_empty() {
        headers.remove(reqwest::header::AUTHORIZATION);
        if let Ok(hv) = reqwest::header::HeaderValue::from_str(api_key) {
            headers.insert("x-api-key", hv);
        }
    }
    if !headers.contains_key("anthropic-version") {
        headers.insert(
            "anthropic-version",
            reqwest::header::HeaderValue::from_static("2023-06-01"),
        );
    }
    // Never overwrite a real client User-Agent (e.g. claude-cli/...) with Chrome UA.
    if bl.contains("routixai") {
        headers.insert(
            reqwest::header::USER_AGENT,
            reqwest::header::HeaderValue::from_static(CHROME_UA),
        );
    } else if !headers.contains_key(reqwest::header::USER_AGENT) {
        if let Ok(hv) = reqwest::header::HeaderValue::from_str(&last_claude_ua()) {
            headers.insert(reqwest::header::USER_AGENT, hv);
        }
    }
}

fn should_bridge_responses_error(status_u16: u16, err_lower: &str) -> bool {
    matches!(status_u16, 404 | 405 | 501)
        || (status_u16 == 400
            && (err_lower.contains("not supported")
                || err_lower.contains("unsupported")
                || err_lower.contains("chat/completions")
                || err_lower.contains("/messages")
                || err_lower.contains("invalid url")
                || err_lower.contains("unknown endpoint")))
}
use crate::probe::{ModelProbeResult, ProviderProbeState};
use crate::usage_sync::{append_proxy_event, clear_proxy_events_log, UsageSyncStore};
use crate::wiring::CodexSyncWatcher;
use axum::body::Body;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use bytes::Bytes;
use chrono::Local;
use futures_util::StreamExt;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, mpsc, Semaphore};
use tokio_stream::wrappers::ReceiverStream;

const REQ_STRIP_HEADERS: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailers",
    "transfer-encoding",
    "upgrade",
    "host",
    "content-length",
    "accept-encoding",
    "x-forwarded-for",
    "x-forwarded-host",
    "x-forwarded-proto",
    "forwarded",
    "via",
    "origin",
    "referer",
];

const RESP_STRIP_HEADERS: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailers",
    "transfer-encoding",
    "upgrade",
    "host",
    "content-length",
    "content-encoding",
    "accept-encoding",
];

fn safe_secs(secs: f64) -> Duration {
    if secs.is_finite() && secs > 0.0 {
        Duration::from_secs_f64(secs.min(65.0))
    } else {
        Duration::from_millis(100)
    }
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn safe_ct_header(ct: &str) -> HeaderValue {
    HeaderValue::from_str(ct).unwrap_or_else(|_| HeaderValue::from_static("application/json"))
}

pub struct KeySlot {
    pub key: String,
    /// Held only while a request waits for its turn to be sent, never while
    /// the answer streams, so one key can carry several streams at once.
    pub lock: Arc<tokio::sync::Mutex<()>>,
    pub meta: Mutex<KeySlotMeta>,
    /// Answers streaming on this key right now.
    streams: AtomicUsize,
}

/// Counts one running stream on a key for as long as it is held.
struct StreamSeat(Arc<KeySlot>);

impl StreamSeat {
    fn take(slot: &Arc<KeySlot>) -> Self {
        slot.streams.fetch_add(1, Ordering::Relaxed);
        Self(slot.clone())
    }
}

impl Drop for StreamSeat {
    fn drop(&mut self) {
        self.0.streams.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub struct KeySlotMeta {
    pub cooldown_until: f64,
    pub last_used: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ActivityRecord {
    pub id: u64,
    pub time: String,
    pub pid: String,
    /// Tool that sent the request (codex, claude, ...).
    pub client: String,
    pub provider: String,
    pub selected_model: String,
    pub actual_model: String,
    pub calls: u32,
    pub status: u16,
    pub duration: f64,
    pub ttft_ms: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub swapped: bool,
    pub failover_used: bool,
    pub translated: bool,
    #[serde(skip)]
    pub started_at: Instant,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelUsageRecord {
    pub provider: String,
    pub model: String,
    #[serde(default)]
    pub selected: u64,
    #[serde(default)]
    pub actual_calls: u64,
    #[serde(default)]
    pub failed: u64,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cached_tokens: u64,
    #[serde(default)]
    pub avg_ttft_ms: u64,
    #[serde(default)]
    pub last_call: String,
}

pub struct AppState {
    pub enabled: AtomicBool,
    /// Copy-on-write Arc<ProxyConfig> for O(1) zero-allocation hot-path reads.
    pub cfg: RwLock<Arc<ProxyConfig>>,
    pub client: reqwest::Client,
    pub(crate) session_client: reqwest::Client,
    pub(crate) balances: crate::balance::Store,
    pub circuit_breaker: CircuitBreaker,
    pub slots: Mutex<HashMap<String, Vec<Arc<KeySlot>>>>,
    pub pacers: Mutex<HashMap<String, Arc<tokio::sync::Mutex<f64>>>>,
    pub activity: Mutex<VecDeque<ActivityRecord>>,
    pub model_usage: Mutex<HashMap<(String, String), ModelUsageRecord>>,
    pub probe_states: Mutex<HashMap<String, ProviderProbeState>>,
    pub codex_watcher: Mutex<CodexSyncWatcher>,
    pub events_tx: broadcast::Sender<String>,
    pub shutdown: Arc<tokio::sync::Notify>,
    pub probe_sem: Arc<Semaphore>,
    pub batch_cancel: AtomicBool,
    pub batch_id: AtomicU64,
    pub batch_remaining: AtomicUsize,
    pub batch_running: AtomicBool,
    pub provider_cancel: Mutex<HashSet<String>>,
    pub seq: AtomicU64,
    pub total_requests: AtomicU64,
    pub total_actual_calls: AtomicU64,
    pub in_progress: AtomicUsize,
    pub failed_requests: AtomicU64,
    pub total_errors: AtomicU64,
    pub luna_blocks: AtomicU64,
    pub model_upgrades: AtomicU64,
    pub turns_folded: AtomicU64,
    pub decrypt_repairs: AtomicU64,
    pub session_rotations: AtomicU64,
    pub auto_compactions: AtomicU64,
    pub secrets_redacted: AtomicU64,
    pub total_input_tokens: AtomicU64,
    pub total_output_tokens: AtomicU64,
    pub total_cached_tokens: AtomicU64,
    pub daily_buckets: Mutex<BTreeMap<String, DailyTokenBucket>>,
    pub usage_dirty: AtomicBool,
    pub usage_sync: UsageSyncStore,
    pub plugins: Mutex<crate::plugins::Catalog>,
    pub external_cache_hits: AtomicU64,
    pub external_cache_misses: AtomicU64,
    pub external_cache_writes: AtomicU64,
}

impl AppState {
    pub fn new(cfg: ProxyConfig) -> Arc<Self> {
        let client_builder = || {
            reqwest::Client::builder()
                .tcp_nodelay(true)
                .tcp_keepalive(Duration::from_secs(30))
                .pool_max_idle_per_host(4)
                .pool_idle_timeout(Duration::from_secs(45))
                .connect_timeout(Duration::from_secs(20))
                .read_timeout(Duration::from_secs(300))
        };
        let session_client = client_builder()
            .redirect(reqwest::redirect::Policy::none())
            .https_only(true)
            .build()
            .expect("build session client");
        // Never redirect a provider's custom API-key headers to another origin.
        let client = client_builder()
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() < 10
                    && attempt
                        .previous()
                        .first()
                        .is_some_and(|first| first.origin() == attempt.url().origin())
                {
                    attempt.follow()
                } else {
                    attempt.stop()
                }
            }))
            .build()
            .expect("build reqwest client");

        let (events_tx, _) = broadcast::channel(256);

        let mut probe_states = HashMap::with_capacity(cfg.providers.len());
        for pid in cfg.providers.keys() {
            probe_states.insert(pid.clone(), ProviderProbeState::default());
        }

        let persisted = load_usage_stats();
        let mut usage_map = HashMap::with_capacity(persisted.model_usage.len());
        for rec in persisted.model_usage {
            usage_map.insert((rec.provider.clone(), rec.model.clone()), rec);
        }
        let mut daily_map = BTreeMap::new();
        for b in persisted.daily_buckets {
            if !b.date.is_empty() {
                daily_map.insert(b.date.clone(), b);
            }
        }

        Arc::new(Self {
            enabled: AtomicBool::new(true),
            usage_sync: UsageSyncStore::with_sources(&cfg.history_sources),
            cfg: RwLock::new(Arc::new(cfg)),
            client,
            session_client,
            balances: Default::default(),
            circuit_breaker: CircuitBreaker::default(),
            slots: Mutex::new(HashMap::new()),
            pacers: Mutex::new(HashMap::new()),
            activity: Mutex::new(VecDeque::with_capacity(100)),
            model_usage: Mutex::new(usage_map),
            probe_states: Mutex::new(probe_states),
            codex_watcher: Mutex::new(CodexSyncWatcher::default()),
            events_tx,
            shutdown: Arc::new(tokio::sync::Notify::new()),
            probe_sem: Arc::new(Semaphore::new(4)),
            batch_cancel: AtomicBool::new(false),
            batch_id: AtomicU64::new(0),
            batch_remaining: AtomicUsize::new(0),
            batch_running: AtomicBool::new(false),
            provider_cancel: Mutex::new(HashSet::new()),
            seq: AtomicU64::new(0),
            total_requests: AtomicU64::new(persisted.total_requests),
            total_actual_calls: AtomicU64::new(persisted.total_actual_calls),
            in_progress: AtomicUsize::new(0),
            failed_requests: AtomicU64::new(persisted.failed_requests),
            total_errors: AtomicU64::new(0),
            luna_blocks: AtomicU64::new(persisted.luna_blocks),
            model_upgrades: AtomicU64::new(0),
            turns_folded: AtomicU64::new(0),
            decrypt_repairs: AtomicU64::new(0),
            session_rotations: AtomicU64::new(0),
            auto_compactions: AtomicU64::new(0),
            secrets_redacted: AtomicU64::new(persisted.secrets_redacted),
            total_input_tokens: AtomicU64::new(persisted.total_input_tokens),
            total_output_tokens: AtomicU64::new(persisted.total_output_tokens),
            total_cached_tokens: AtomicU64::new(persisted.total_cached_tokens),
            daily_buckets: Mutex::new(daily_map),
            usage_dirty: AtomicBool::new(false),
            plugins: Mutex::new(crate::plugins::Catalog::load()),
            external_cache_hits: AtomicU64::new(0),
            external_cache_misses: AtomicU64::new(0),
            external_cache_writes: AtomicU64::new(0),
        })
    }

    #[inline]
    pub fn config_snapshot(&self) -> Arc<ProxyConfig> {
        Arc::clone(&self.cfg.read().unwrap())
    }

    pub fn update_config<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&mut ProxyConfig) -> R,
    {
        let mut w = self.cfg.write().unwrap();
        let mut next = (**w).clone();
        let res = f(&mut next);
        *w = Arc::new(next);
        res
    }

    /// Persist a draft under the same writer lock as in-memory changes. A failed
    /// write must not publish the draft or trigger work based on unsaved settings.
    pub fn persist_config<R>(
        &self,
        change: impl FnOnce(&mut ProxyConfig) -> Result<R, String>,
    ) -> Result<R, String> {
        let mut current = self.cfg.write().unwrap();
        let mut draft = (**current).clone();
        let result = change(&mut draft)?;
        crate::config::save_config(&draft)?;
        self.usage_sync.set_sources(&draft.history_sources);
        *current = Arc::new(draft);
        Ok(result)
    }

    pub fn emit_event(&self, kind: &str, payload: Value) {
        if self.events_tx.receiver_count() == 0 {
            return;
        }
        let msg = json!({ "kind": kind, "data": payload }).to_string();
        let _ = self.events_tx.send(msg);
    }

    /// Zero-allocation steady-state key slot picker (only resyncs when keys change).
    fn pick_best_slot(
        &self,
        pid: &str,
        entry_keys: &[String],
        exclude: &HashSet<String>,
    ) -> Option<Arc<KeySlot>> {
        let mut map = self.slots.lock().ok()?;
        let existing = map.entry(pid.to_string()).or_default();

        let needs_sync = existing.len() != entry_keys.len()
            || existing
                .iter()
                .zip(entry_keys.iter())
                .any(|(s, k)| s.key != k.trim());

        if needs_sync {
            let mut by_key: HashMap<String, Arc<KeySlot>> =
                existing.drain(..).map(|s| (s.key.clone(), s)).collect();
            for raw_k in entry_keys {
                let k = raw_k.trim();
                // The caller supplies a single empty slot only for loopback.
                if k.is_empty() && entry_keys.len() > 1 {
                    continue;
                }
                let slot = by_key.remove(k).unwrap_or_else(|| {
                    Arc::new(KeySlot {
                        key: k.to_string(),
                        lock: Arc::new(tokio::sync::Mutex::new(())),
                        meta: Mutex::new(KeySlotMeta::default()),
                        streams: AtomicUsize::new(0),
                    })
                });
                existing.push(slot);
            }
        }

        let now = now_secs();
        let mut best: Option<(Arc<KeySlot>, f64, f64)> = None;
        for s in existing.iter() {
            if exclude.contains(&s.key) {
                continue;
            }
            let (cd, lu) = s
                .meta
                .lock()
                .map(|m| ((m.cooldown_until - now).max(0.0), m.last_used))
                .unwrap_or((0.0, 0.0));
            let take = match &best {
                None => true,
                Some((_, b_cd, b_lu)) => cd < *b_cd || (cd == *b_cd && lu < *b_lu),
            };
            if take {
                best = Some((Arc::clone(s), cd, lu));
            }
        }
        best.map(|(s, _, _)| s)
    }

    /// Waits only while a provider has asked for a pause (see `pacer_backoff`).
    /// Requests held back by it then go out one after another, a moment apart;
    /// without a pause nothing waits, so parallel agents are not slowed down.
    pub async fn pacer_wait(&self, pid: &str) {
        let pacer = {
            let mut map = self.pacers.lock().unwrap();
            map.entry(pid.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(0.0)))
                .clone()
        };
        let wait = {
            let mut until = pacer.lock().await;
            let wait = *until - now_secs();
            if wait <= 0.0 {
                return;
            }
            *until += 0.1;
            wait
        };
        tokio::time::sleep(safe_secs(wait.min(60.0))).await;
    }

    /// Pushes the per-provider pacer forward after a 429 so concurrent requests
    /// wait cleanly behind the rate-limit window instead of stampeding upstream.
    pub async fn pacer_backoff(&self, pid: &str, delay_secs: f64) {
        if !delay_secs.is_finite() || delay_secs <= 0.0 {
            return;
        }
        let pacer = {
            let mut map = self.pacers.lock().unwrap();
            map.entry(pid.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(0.0)))
                .clone()
        };
        let mut next_ts = pacer.lock().await;
        let target = now_secs() + delay_secs.min(60.0);
        if target > *next_ts {
            *next_ts = target;
        }
    }

    pub fn begin_request(&self, pid: &str, provider: &str, selected_model: &str) -> u64 {
        let id = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        crate::live::note_request(id);
        self.total_requests.fetch_add(1, Ordering::Relaxed);
        self.in_progress.fetch_add(1, Ordering::Relaxed);
        let now_ts = Local::now().format("%H:%M:%S").to_string();
        let sel_clean = if selected_model.trim().is_empty() {
            "(none)".to_string()
        } else {
            selected_model.trim().to_string()
        };
        let rec = ActivityRecord {
            id,
            time: now_ts.clone(),
            pid: pid.to_string(),
            client: crate::live::current_client(),
            provider: provider.to_string(),
            selected_model: sel_clean.clone(),
            actual_model: String::new(),
            calls: 0,
            status: 0,
            duration: 0.0,
            ttft_ms: 0,
            input_tokens: 0,
            output_tokens: 0,
            cached_tokens: 0,
            swapped: false,
            failover_used: false,
            translated: false,
            started_at: Instant::now(),
        };
        let snap = rec.clone();
        if let Ok(mut q) = self.activity.lock() {
            q.push_front(rec);
            while q.len() > 100 {
                q.pop_back();
            }
        }
        if let Ok(mut u) = self.model_usage.lock() {
            let entry = u
                .entry((provider.to_string(), sel_clean.clone()))
                .or_insert_with(|| ModelUsageRecord {
                    provider: provider.to_string(),
                    model: sel_clean,
                    selected: 0,
                    actual_calls: 0,
                    failed: 0,
                    input_tokens: 0,
                    output_tokens: 0,
                    cached_tokens: 0,
                    avg_ttft_ms: 0,
                    last_call: now_ts.clone(),
                });
            entry.selected += 1;
            entry.last_call = now_ts;
        }
        self.emit_event("activity", serde_json::to_value(&snap).unwrap_or_default());
        id
    }

    pub fn record_attempt(&self, rec_id: u64, sent_model: &str) {
        self.total_actual_calls.fetch_add(1, Ordering::Relaxed);
        let snap = if let Ok(mut q) = self.activity.lock() {
            if let Some(r) = q.iter_mut().find(|r| r.id == rec_id) {
                r.calls += 1;
                if !sent_model.is_empty() {
                    r.selected_model = sent_model.to_string();
                }
                Some(r.clone())
            } else {
                None
            }
        } else {
            None
        };
        if let Some(s) = snap {
            self.emit_event("activity", serde_json::to_value(&s).unwrap_or_default());
        }
    }

    pub fn mark_ttft(&self, rec_id: Option<u64>, ttft_ms: u64) {
        let Some(id) = rec_id else { return };
        if let Ok(mut q) = self.activity.lock() {
            if let Some(r) = q.iter_mut().find(|r| r.id == id) {
                if r.ttft_ms == 0 {
                    r.ttft_ms = ttft_ms;
                }
            }
        }
    }

    pub fn mark_route_flags(
        &self,
        rec_id: Option<u64>,
        pid: &str,
        provider_name: &str,
        failover_used: bool,
        translated: bool,
    ) {
        let Some(id) = rec_id else { return };
        if let Ok(mut q) = self.activity.lock() {
            if let Some(r) = q.iter_mut().find(|r| r.id == id) {
                r.pid = pid.to_string();
                r.provider = provider_name.to_string();
                if failover_used {
                    r.failover_used = true;
                }
                if translated {
                    r.translated = true;
                }
            }
        }
    }

    pub fn flush_usage_stats(&self) {
        if !self.usage_dirty.swap(false, Ordering::Relaxed) {
            return;
        }
        let daily_buckets = self
            .daily_buckets
            .lock()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default();
        let stats = PersistedUsageStats {
            total_requests: self.total_requests.load(Ordering::Relaxed),
            total_actual_calls: self.total_actual_calls.load(Ordering::Relaxed),
            failed_requests: self.failed_requests.load(Ordering::Relaxed),
            luna_blocks: self.luna_blocks.load(Ordering::Relaxed),
            secrets_redacted: self.secrets_redacted.load(Ordering::Relaxed),
            total_input_tokens: self.total_input_tokens.load(Ordering::Relaxed),
            total_output_tokens: self.total_output_tokens.load(Ordering::Relaxed),
            total_cached_tokens: self.total_cached_tokens.load(Ordering::Relaxed),
            model_usage: self.model_usage_snapshot(),
            daily_buckets,
        };
        save_usage_stats(&stats);
    }

    pub fn reset_usage_stats(&self) {
        self.total_requests.store(0, Ordering::Relaxed);
        self.total_actual_calls.store(0, Ordering::Relaxed);
        self.failed_requests.store(0, Ordering::Relaxed);
        self.luna_blocks.store(0, Ordering::Relaxed);
        self.model_upgrades.store(0, Ordering::Relaxed);
        self.turns_folded.store(0, Ordering::Relaxed);
        self.decrypt_repairs.store(0, Ordering::Relaxed);
        self.session_rotations.store(0, Ordering::Relaxed);
        self.auto_compactions.store(0, Ordering::Relaxed);
        self.secrets_redacted.store(0, Ordering::Relaxed);
        self.total_input_tokens.store(0, Ordering::Relaxed);
        self.total_output_tokens.store(0, Ordering::Relaxed);
        self.total_cached_tokens.store(0, Ordering::Relaxed);
        if let Ok(mut u) = self.model_usage.lock() {
            u.clear();
        }
        if let Ok(mut a) = self.activity.lock() {
            a.clear();
        }
        if let Ok(mut d) = self.daily_buckets.lock() {
            d.clear();
        }
        self.usage_dirty.store(true, Ordering::Relaxed);
        self.flush_usage_stats();
        clear_proxy_events_log();
        let _ = self.usage_sync.sync_if_needed(true);
        self.emit_event(
            "usage",
            json!({
                "total_requests": 0,
                "total_actual_calls": 0,
                "in_progress": self.in_progress.load(Ordering::Relaxed),
                "failed_requests": 0,
                "luna_blocks": 0,
                "model_upgrades": 0,
                "turns_folded": 0,
                "decrypt_repairs": 0,
                "session_rotations": 0,
                "auto_compactions": 0,
                "secrets_redacted": 0,
                "total_input_tokens": 0,
                "total_output_tokens": 0,
                "total_cached_tokens": 0,
                "model_usage": [],
                "token_analytics": self.token_analytics_snapshot(),
            }),
        );
    }

    pub fn emit_usage_snapshot(&self) {
        self.emit_event(
            "usage",
            json!({
                "total_requests": self.total_requests.load(Ordering::Relaxed),
                "total_actual_calls": self.total_actual_calls.load(Ordering::Relaxed),
                "in_progress": self.in_progress.load(Ordering::Relaxed),
                "failed_requests": self.failed_requests.load(Ordering::Relaxed),
                "luna_blocks": self.luna_blocks.load(Ordering::Relaxed),
                "model_upgrades": self.model_upgrades.load(Ordering::Relaxed),
                "turns_folded": self.turns_folded.load(Ordering::Relaxed),
                "decrypt_repairs": self.decrypt_repairs.load(Ordering::Relaxed),
                "session_rotations": self.session_rotations.load(Ordering::Relaxed),
                "auto_compactions": self.auto_compactions.load(Ordering::Relaxed),
                "secrets_redacted": self.secrets_redacted.load(Ordering::Relaxed),
                "total_input_tokens": self.total_input_tokens.load(Ordering::Relaxed),
                "total_output_tokens": self.total_output_tokens.load(Ordering::Relaxed),
                "total_cached_tokens": self.total_cached_tokens.load(Ordering::Relaxed),
                "model_usage": self.model_usage_snapshot(),
                "token_analytics": self.token_analytics_snapshot(),
            }),
        );
    }

    /// Feeds real-time proxy 200 OK / failure outcomes back into `probe_states` so
    /// dead failover providers are immediately excluded and live working models stay marked healthy.
    pub fn record_live_model_health(
        &self,
        pid: &str,
        model: &str,
        ok: bool,
        code: u16,
        latency_ms: u64,
        served: &str,
        detail: &str,
        force_provider_down: bool,
    ) {
        let model_clean = model.trim();
        let now_str = Local::now().format("%H:%M:%S").to_string();
        let updated_probe: Option<ProviderProbeState> = if let Ok(mut map) =
            self.probe_states.lock()
        {
            let pr = map.entry(pid.to_string()).or_default();
            if ok {
                let mut changed = false;
                if !model_clean.is_empty() {
                    let already_ok = pr
                        .model_results
                        .get(model_clean)
                        .map(|r| r.state == "ok")
                        .unwrap_or(false);
                    if !already_ok {
                        changed = true;
                    }
                    pr.model_results.insert(
                        model_clean.to_string(),
                        ModelProbeResult {
                            model: model_clean.to_string(),
                            state: "ok".to_string(),
                            tag: "200 OK".to_string(),
                            code: 200,
                            ms: latency_ms,
                            served: if !served.trim().is_empty() {
                                served.trim().to_string()
                            } else {
                                model_clean.to_string()
                            },
                            mismatch: false,
                            detail: "Verified live via proxy".to_string(),
                        },
                    );
                }
                if !matches!(pr.state.as_str(), "online" | "degraded") {
                    pr.state = "online".to_string();
                    pr.status_label = "ONLINE".to_string();
                    pr.latency_ms = latency_ms;
                    pr.checked_at = now_str;
                    pr.detail = "Verified live via proxy".to_string();
                    changed = true;
                }
                if changed {
                    Some(pr.clone())
                } else {
                    None
                }
            } else {
                let (m_state, m_tag) = match code {
                    401 | 403 => ("auth401", format!("HTTP {}", code)),
                    429 => ("ratelimit", "429 RATE".to_string()),
                    0 => ("netfail", "NET ERR".to_string()),
                    _ => ("fail", format!("HTTP {}", code)),
                };
                if !model_clean.is_empty() {
                    pr.model_results.insert(
                        model_clean.to_string(),
                        ModelProbeResult {
                            model: model_clean.to_string(),
                            state: m_state.to_string(),
                            tag: m_tag.clone(),
                            code,
                            ms: latency_ms,
                            served: String::new(),
                            mismatch: false,
                            detail: detail.to_string(),
                        },
                    );
                }
                pr.checked_at = now_str;
                pr.latency_ms = latency_ms;
                if matches!(code, 401 | 403) {
                    pr.state = "auth".to_string();
                    pr.status_label = "AUTH ERR".to_string();
                    pr.detail = detail.to_string();
                } else if force_provider_down || !pr.model_results.values().any(|r| r.state == "ok")
                {
                    pr.state = if code == 0 {
                        "offline".to_string()
                    } else if code == 429 {
                        "rate_limit".to_string()
                    } else {
                        "error".to_string()
                    };
                    pr.status_label = m_tag;
                    pr.detail = detail.to_string();
                }
                Some(pr.clone())
            }
        } else {
            None
        };

        if let Some(st) = updated_probe {
            self.emit_event("probe_update", json!({ "pid": pid, "probe": st }));
        }
    }

    pub fn finish_request(&self, rec_id: Option<u64>, status: u16, actual_model: &str) {
        self.finish_request_usage(rec_id, status, actual_model, TokenUsage::default());
    }

    pub fn finish_request_with_tokens(
        &self,
        rec_id: Option<u64>,
        status: u16,
        actual_model: &str,
        in_tok: u64,
        out_tok: u64,
    ) {
        self.finish_request_usage(
            rec_id,
            status,
            actual_model,
            TokenUsage {
                input: in_tok,
                output: out_tok,
                cached: 0,
                ..Default::default()
            },
        );
    }

    pub fn finish_request_usage(
        &self,
        rec_id: Option<u64>,
        status: u16,
        actual_model: &str,
        usage: TokenUsage,
    ) {
        let in_tok = usage.input;
        let out_tok = usage.output;
        let cached_tok = usage.cached;
        let Some(id) = rec_id else { return };
        let mut cur = self.in_progress.load(Ordering::Relaxed);
        while let Some(next) = cur.checked_sub(1) {
            match self.in_progress.compare_exchange_weak(
                cur,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
        if status != 200 {
            self.failed_requests.fetch_add(1, Ordering::Relaxed);
        }
        if in_tok > 0 {
            self.total_input_tokens.fetch_add(in_tok, Ordering::Relaxed);
        }
        if out_tok > 0 {
            self.total_output_tokens
                .fetch_add(out_tok, Ordering::Relaxed);
        }
        if cached_tok > 0 {
            self.total_cached_tokens
                .fetch_add(cached_tok, Ordering::Relaxed);
        }
        let now_local = Local::now();
        let now_ts = now_local.format("%H:%M:%S").to_string();
        let today_key = now_local.format("%Y-%m-%d").to_string();
        if let Ok(mut buckets) = self.daily_buckets.lock() {
            let b = buckets
                .entry(today_key.clone())
                .or_insert_with(|| DailyTokenBucket {
                    date: today_key,
                    ..Default::default()
                });
            b.requests += 1;
            if status != 200 {
                b.failed += 1;
            }
            b.input_tokens += in_tok;
            b.output_tokens += out_tok;
            b.cached_tokens += cached_tok;
            while buckets.len() > 90 {
                if let Some(oldest) = buckets.keys().next().cloned() {
                    buckets.remove(&oldest);
                } else {
                    break;
                }
            }
        }
        let updated = if let Ok(mut q) = self.activity.lock() {
            if let Some(r) = q.iter_mut().find(|r| r.id == id) {
                r.status = status;
                r.duration = (r.started_at.elapsed().as_secs_f64() * 100.0).round() / 100.0;
                if r.ttft_ms == 0 {
                    r.ttft_ms = r.started_at.elapsed().as_millis() as u64;
                }
                if in_tok > 0 {
                    r.input_tokens = in_tok;
                }
                if out_tok > 0 {
                    r.output_tokens = out_tok;
                }
                if cached_tok > 0 {
                    r.cached_tokens = cached_tok;
                }
                if !actual_model.is_empty() {
                    r.actual_model = actual_model.to_string();
                    let sel = r.selected_model.trim().to_lowercase();
                    let act = actual_model.trim().to_lowercase();
                    r.swapped = !sel.is_empty() && !act.is_empty() && sel != act && sel != "(none)";
                }
                Some(r.clone())
            } else {
                None
            }
        } else {
            None
        };
        if let Some(snap) = updated {
            crate::live::note_finished(&snap);
            let calls = snap.calls.max(1) as u64;
            let failed_calls = if status == 200 {
                calls.saturating_sub(1)
            } else {
                calls
            };
            let credited_model = if !snap.actual_model.trim().is_empty() {
                snap.actual_model.trim().to_string()
            } else {
                snap.selected_model.clone()
            };
            if let Ok(mut u) = self.model_usage.lock() {
                let entry = u
                    .entry((snap.provider.clone(), credited_model.clone()))
                    .or_insert_with(|| ModelUsageRecord {
                        provider: snap.provider.clone(),
                        model: credited_model.clone(),
                        selected: 0,
                        actual_calls: 0,
                        failed: 0,
                        input_tokens: 0,
                        output_tokens: 0,
                        cached_tokens: 0,
                        avg_ttft_ms: 0,
                        last_call: now_ts.clone(),
                    });
                entry.actual_calls += calls;
                entry.failed += failed_calls;
                entry.input_tokens += in_tok;
                entry.output_tokens += out_tok;
                entry.cached_tokens += cached_tok;
                if snap.ttft_ms > 0 {
                    entry.avg_ttft_ms = if entry.avg_ttft_ms == 0 {
                        snap.ttft_ms
                    } else {
                        (entry.avg_ttft_ms * 3 + snap.ttft_ms) / 4
                    };
                }
                entry.last_call = now_ts;
            }
            if self.config_snapshot().log_proxy_events {
                append_proxy_event(&snap.provider, &credited_model, usage, snap.ttft_ms, status);
            }
            self.usage_dirty.store(true, Ordering::Relaxed);
            self.emit_event("activity", serde_json::to_value(&snap).unwrap_or_default());
            self.emit_event(
                "usage",
                json!({
                    "total_requests": self.total_requests.load(Ordering::Relaxed),
                    "total_actual_calls": self.total_actual_calls.load(Ordering::Relaxed),
                    "in_progress": self.in_progress.load(Ordering::Relaxed),
                    "failed_requests": self.failed_requests.load(Ordering::Relaxed),
                    "luna_blocks": self.luna_blocks.load(Ordering::Relaxed),
                    "secrets_redacted": self.secrets_redacted.load(Ordering::Relaxed),
                    "total_input_tokens": self.total_input_tokens.load(Ordering::Relaxed),
                    "total_output_tokens": self.total_output_tokens.load(Ordering::Relaxed),
                    "total_cached_tokens": self.total_cached_tokens.load(Ordering::Relaxed),
                    "model_usage": self.model_usage_snapshot(),
                    "token_analytics": self.token_analytics_snapshot(),
                }),
            );
        }
    }

    pub fn activity_snapshot(&self) -> Vec<ActivityRecord> {
        self.activity
            .lock()
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn model_usage_snapshot(&self) -> Vec<ModelUsageRecord> {
        let mut out: Vec<ModelUsageRecord> = self
            .model_usage
            .lock()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default();
        out.sort_by(|a, b| {
            b.selected
                .cmp(&a.selected)
                .then_with(|| b.actual_calls.cmp(&a.actual_calls))
                .then_with(|| a.provider.cmp(&b.provider))
        });
        out
    }

    pub fn token_analytics_snapshot(&self) -> Value {
        let buckets = self
            .daily_buckets
            .lock()
            .map(|b| b.clone())
            .unwrap_or_default();
        let today = Local::now().date_naive();

        let sum_days = |days: i64| -> Value {
            let mut inp = 0u64;
            let mut out_t = 0u64;
            let mut cached = 0u64;
            let mut reqs = 0u64;
            let mut failed = 0u64;
            for offset in 0..days {
                let d = (today - chrono::Duration::days(offset))
                    .format("%Y-%m-%d")
                    .to_string();
                if let Some(b) = buckets.get(&d) {
                    inp += b.input_tokens;
                    out_t += b.output_tokens;
                    cached += b.cached_tokens;
                    reqs += b.requests;
                    failed += b.failed;
                }
            }
            json!({
                "input_tokens": inp,
                "output_tokens": out_t,
                "cached_tokens": cached,
                "total_tokens": inp + out_t,
                "requests": reqs,
                "failed": failed,
            })
        };

        let all_in = self.total_input_tokens.load(Ordering::Relaxed);
        let all_out = self.total_output_tokens.load(Ordering::Relaxed);
        let all_cached = self.total_cached_tokens.load(Ordering::Relaxed);
        let all_reqs = self.total_requests.load(Ordering::Relaxed);
        let all_failed = self.failed_requests.load(Ordering::Relaxed);

        let mut daily = Vec::with_capacity(14);
        for offset in (0..14i64).rev() {
            let dt = today - chrono::Duration::days(offset);
            let key = dt.format("%Y-%m-%d").to_string();
            let label = dt.format("%m/%d").to_string();
            let b = buckets.get(&key);
            let inp = b.map(|x| x.input_tokens).unwrap_or(0);
            let out_t = b.map(|x| x.output_tokens).unwrap_or(0);
            let cached = b.map(|x| x.cached_tokens).unwrap_or(0);
            let reqs = b.map(|x| x.requests).unwrap_or(0);
            let failed = b.map(|x| x.failed).unwrap_or(0);
            daily.push(json!({
                "date": key,
                "label": label,
                "input_tokens": inp,
                "output_tokens": out_t,
                "cached_tokens": cached,
                "total_tokens": inp + out_t,
                "requests": reqs,
                "failed": failed,
            }));
        }

        let mut prov_map: HashMap<String, (u64, u64, u64, u64, u64, u64)> = HashMap::new();
        for row in self.model_usage_snapshot() {
            let e = prov_map.entry(row.provider).or_insert((0, 0, 0, 0, 0, 0));
            e.0 += row.input_tokens;
            e.1 += row.output_tokens;
            e.2 += row.cached_tokens;
            e.3 += row.selected;
            e.4 += row.actual_calls;
            e.5 += row.failed;
        }
        let mut by_provider: Vec<Value> = prov_map
            .into_iter()
            .map(|(provider, (inp, out_t, cached, sel, act, fail))| {
                json!({
                    "provider": provider,
                    "input_tokens": inp,
                    "output_tokens": out_t,
                    "cached_tokens": cached,
                    "total_tokens": inp + out_t,
                    "selected": sel,
                    "actual_calls": act,
                    "failed": fail,
                })
            })
            .collect();
        by_provider.sort_by(|a, b| {
            let ta = a["total_tokens"].as_u64().unwrap_or(0);
            let tb = b["total_tokens"].as_u64().unwrap_or(0);
            let sa = a["selected"].as_u64().unwrap_or(0);
            let sb = b["selected"].as_u64().unwrap_or(0);
            tb.cmp(&ta).then_with(|| sb.cmp(&sa))
        });

        json!({
            "today": sum_days(1),
            "week": sum_days(7),
            "month": sum_days(30),
            "all_time": {
                "input_tokens": all_in,
                "output_tokens": all_out,
                "cached_tokens": all_cached,
                "total_tokens": all_in + all_out,
                "requests": all_reqs,
                "failed": all_failed,
            },
            "daily": daily,
            "by_provider": by_provider,
        })
    }
}

pub fn is_gemini_path(clean_sub: &str) -> bool {
    let path = clean_sub.trim_matches('/').to_ascii_lowercase();
    path.contains("models/")
        && [":generatecontent", ":streamgeneratecontent", ":counttokens"]
            .iter()
            .any(|suffix| path.ends_with(suffix))
}

fn gemini_model_from_path(clean_sub: &str) -> String {
    let path = clean_sub.trim_matches('/');
    let Some(models) = path.find("models/") else {
        return String::new();
    };
    path[models + 7..]
        .split(':')
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

pub fn is_inference_path(clean_sub: &str) -> bool {
    matches!(
        clean_sub.trim_matches('/').to_lowercase().as_str(),
        "responses" | "chat/completions" | "completions" | "messages"
    ) || is_gemini_path(clean_sub)
}

#[derive(Deserialize, Default)]
struct RequestMeta {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    stream: Option<bool>,
}

/// Zero-DOM-allocation extraction of (model, is_stream) from large JSON payloads.
fn extract_request_meta(body: &[u8], query: Option<&str>, path: &str) -> (String, bool) {
    let mut model = String::new();
    let mut stream = false;
    if !body.is_empty() {
        if let Ok(meta) = serde_json::from_slice::<RequestMeta>(body) {
            if let Some(m) = meta.model {
                let s = m.trim();
                if !s.is_empty() {
                    model = s.to_string();
                }
            }
            stream = meta.stream.unwrap_or(false);
        }
    }
    if model.is_empty() {
        if let Some(q) = query {
            for pair in q.split('&') {
                if let Some(val) = pair.strip_prefix("model=") {
                    let s = val.trim();
                    if !s.is_empty() {
                        model = s.to_string();
                        break;
                    }
                }
            }
        }
    }
    if is_gemini_path(path) {
        model = gemini_model_from_path(path);
        // :streamGenerateContent defaults to a JSON array unless alt=sse.
        // A tool argument named "stream" never controls the transport.
        stream = path
            .trim_end_matches('/')
            .to_ascii_lowercase()
            .ends_with(":streamgeneratecontent")
            && query.is_some_and(|q| q.split('&').any(|p| p.eq_ignore_ascii_case("alt=sse")));
    }
    (model, stream)
}

fn extract_model_from_reqwest_headers(headers: &reqwest::header::HeaderMap) -> String {
    for hk in [
        "openai-model",
        "x-model",
        "x-upstream-model",
        "x-served-model",
        "model",
    ] {
        if let Some(v) = headers.get(hk).and_then(|v| v.to_str().ok()) {
            let s = v.trim();
            if !s.is_empty() {
                return s.to_string();
            }
        }
    }
    String::new()
}

pub fn rewrite_request_model(body: &Bytes, new_model: &str) -> Bytes {
    if body.is_empty() || new_model.is_empty() {
        return body.clone();
    }
    if let Ok(mut obj) = serde_json::from_slice::<Value>(body) {
        if let Some(map) = obj.as_object_mut() {
            if map.contains_key("contents") && !map.contains_key("model") {
                return body.clone();
            }
            map.insert("model".to_string(), Value::String(new_model.to_string()));
            if let Ok(out) = serde_json::to_vec(&obj) {
                return Bytes::from(out);
            }
        }
    }
    body.clone()
}

// Only remove the parameter introduced by the bridge. A tool schema may
// independently define a property with exactly the same name.
fn chat_without_unsupported_effort(
    mode: BridgeMode,
    status: u16,
    error: &str,
    body: &Bytes,
) -> Option<Bytes> {
    if mode != BridgeMode::Chat || status != 400 || !error.contains("reasoning_effort") {
        return None;
    }
    let error = error.replace(['"', '\'', '_'], " ");
    let error = error.split_whitespace().collect::<Vec<_>>().join(" ");
    if ![
        "unsupported parameter",
        "unknown parameter",
        "unknown field",
        "unrecognized request argument",
        "unrecognized parameter",
        "unexpected keyword argument",
        "reasoning effort is not supported",
        "does not support reasoning effort",
    ]
    .iter()
    .any(|message| error.contains(message))
    {
        return None;
    }
    let mut chat: Value = serde_json::from_slice(body).ok()?;
    chat.as_object_mut()?.remove("reasoning_effort")?;
    serde_json::to_vec(&chat).ok().map(Bytes::from)
}

#[test]
fn effort_retry_requires_a_bridged_chat_parameter_error() {
    let body = Bytes::from_static(br#"{"reasoning_effort":"high"}"#);
    let unsupported = "unsupported parameter: 'reasoning_effort'";
    assert!(chat_without_unsupported_effort(BridgeMode::None, 400, unsupported, &body).is_none());
    assert!(chat_without_unsupported_effort(BridgeMode::Chat, 429, unsupported, &body).is_none());
    for message in [
        "unknown parameter: temperature",
        "unsupported value for reasoning_effort: high",
    ] {
        assert!(chat_without_unsupported_effort(BridgeMode::Chat, 400, message, &body).is_none());
    }
    let retry = chat_without_unsupported_effort(BridgeMode::Chat, 400, unsupported, &body).unwrap();
    assert!(chat_without_unsupported_effort(BridgeMode::Chat, 400, unsupported, &retry).is_none());
}

/// Strips fields rejected by stateless /v1/responses relays (e.g. input.additional_tools,
/// top-level additional_tools, and optionally previous_response_id).
fn strip_stateless_responses_fields(body: &Bytes, strip_prev_id: bool) -> (Bytes, bool) {
    if body.is_empty() {
        return (body.clone(), false);
    }
    let Ok(mut val) = serde_json::from_slice::<Value>(body) else {
        return (body.clone(), false);
    };
    let mut changed = false;
    fn strip_rec(v: &mut Value, strip_prev_id: bool, changed: &mut bool) {
        match v {
            Value::Object(map) => {
                if map.remove("additional_tools").is_some() {
                    *changed = true;
                }
                if strip_prev_id && map.remove("previous_response_id").is_some() {
                    *changed = true;
                }
                for child in map.values_mut() {
                    strip_rec(child, strip_prev_id, changed);
                }
            }
            Value::Array(arr) => {
                let before = arr.len();
                arr.retain(|item| {
                    item.get("type")
                        .and_then(|t| t.as_str())
                        .map(|t| !t.eq_ignore_ascii_case("additional_tools"))
                        .unwrap_or(true)
                });
                if arr.len() != before {
                    *changed = true;
                }
                for item in arr.iter_mut() {
                    strip_rec(item, strip_prev_id, changed);
                }
            }
            _ => {}
        }
    }
    strip_rec(&mut val, strip_prev_id, &mut changed);
    if changed {
        if let Ok(out) = serde_json::to_vec(&val) {
            return (Bytes::from(out), true);
        }
    }
    (body.clone(), false)
}

#[derive(Default)]
struct RescueGuards {
    decrypt: bool,
    folded: bool,
    compact: bool,
    rotated: bool,
    preflight_folded: bool,
}

fn rebridge_body(bridge_mode: BridgeMode, base_body: &Bytes, sent_model: &str) -> Bytes {
    match bridge_mode {
        BridgeMode::Chat => {
            responses_to_chat_completions(base_body).unwrap_or_else(|| base_body.clone())
        }
        BridgeMode::Anthropic => {
            responses_to_anthropic_messages(base_body).unwrap_or_else(|| base_body.clone())
        }
        BridgeMode::Gemini => {
            gemini::from_responses(base_body, sent_model).unwrap_or_else(|| base_body.clone())
        }
        BridgeMode::None => base_body.clone(),
    }
}

#[derive(Default)]
struct SsePeekInspect {
    has_err: bool,
    has_err_payload: bool,
    has_real_output: bool,
    has_done: bool,
}

fn inspect_sse_peek(peek_text: &str) -> SsePeekInspect {
    let mut out = SsePeekInspect::default();
    let mut current_event = String::new();
    let mut err_data_seen = false;
    for raw_line in peek_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            if err_data_seen {
                out.has_err_payload = true;
            }
            current_event.clear();
            continue;
        }
        if let Some(ev) = line.strip_prefix("event:") {
            let ev_t = ev.trim();
            current_event = ev_t.to_string();
            if ev_t == "error" || ev_t == "response.failed" {
                out.has_err = true;
            }
            continue;
        }
        if let Some(d) = line.strip_prefix("data:") {
            let payload = d.trim();
            if payload == "[DONE]" {
                out.has_done = true;
                out.has_real_output = true;
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(payload) {
                let typ = v.get("type").and_then(Value::as_str).unwrap_or("");
                if typ == "error"
                    || typ == "response.failed"
                    || current_event == "error"
                    || current_event == "response.failed"
                {
                    out.has_err = true;
                    out.has_err_payload = true;
                    err_data_seen = true;
                } else if typ == "response.completed" || typ == "response.done" {
                    out.has_done = true;
                    out.has_real_output = true;
                } else if typ == "response.output_text.delta"
                    || typ == "response.function_call_arguments.delta"
                    || typ == "response.custom_tool_call_input.delta"
                    || typ == "response.refusal.delta"
                    || typ == "response.audio.delta"
                    || typ == "response.audio_transcript.delta"
                {
                    out.has_real_output = true;
                } else if typ == "response.output_item.added" || typ == "response.output_item.done"
                {
                    let item_type = v
                        .pointer("/item/type")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if !item_type.is_empty() && item_type != "reasoning" {
                        out.has_real_output = true;
                    }
                }
            } else if current_event == "error" || current_event == "response.failed" {
                err_data_seen = true;
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
async fn try_reactive_session_rescue(
    state: &Arc<AppState>,
    http_client: &reqwest::Client,
    cfg_snap: &ProxyConfig,
    sf_mode: crate::session_filter::FilterMode,
    sf_session_key: Option<&str>,
    cand_pid: &str,
    base_url: &str,
    clean_sub: &str,
    bridge_mode: BridgeMode,
    sent_model: &str,
    up_headers: &reqwest::header::HeaderMap,
    status_u16: u16,
    err_lower: &str,
    guards: &mut RescueGuards,
    raw_unfolded_body: &mut Bytes,
    base_body: &mut Bytes,
    req_body: &mut Bytes,
    active_session_alias: &mut Option<String>,
) -> bool {
    use crate::session_filter::{
        apply_alias_to_body_if_present, fold_body_reactive, is_decrypt_error,
        is_session_request_limit_error, is_turn_or_history_limit_error, mark_decrypt_sticky,
        mark_fold_sticky, measure_body_dual, rotate_session_alias, strip_undecryptable_content,
        try_compact_escalation, FilterMode,
    };

    if sf_mode == FilterMode::Off {
        return false;
    }

    // 1. Mid-thread encrypted content decode failure (e.g. switched provider mid-chat)
    if !guards.decrypt && is_decrypt_error(status_u16, err_lower) {
        let (repaired_raw, changed_raw) = strip_undecryptable_content(raw_unfolded_body);
        if changed_raw {
            *raw_unfolded_body = repaired_raw;
        }
        let (repaired, changed) = strip_undecryptable_content(base_body);
        if changed || changed_raw {
            guards.decrypt = true;
            mark_decrypt_sticky(sf_session_key);
            if changed {
                *base_body = repaired;
            }
            *req_body = rebridge_body(bridge_mode, base_body, sent_model);
            state.decrypt_repairs.fetch_add(1, Ordering::Relaxed);
            state.emit_usage_snapshot();
            trace_line(&format!(
                "DECRYPT_REPAIR  | pid={:<11} | stripped undecryptable encrypted_content and retrying",
                cand_pid
            ));
            return true;
        }
    }

    // 2. 100-turn limit / too-many-items / context-overflow rescue
    // Always fold/compact from `raw_unfolded_body` so we NEVER double-fold or nest archives!
    if is_turn_or_history_limit_error(status_u16, err_lower) {
        if !guards.folded {
            let base_keep = if cfg_snap.turn_limit_keep_recent > 0 {
                cfg_snap.turn_limit_keep_recent
            } else {
                20
            };
            let target_keep = if guards.preflight_folded {
                (base_keep / 2).clamp(4, 10)
            } else {
                base_keep.min(24)
            };
            let fold = fold_body_reactive(raw_unfolded_body, sf_session_key, target_keep);
            if fold.changed {
                guards.folded = true;
                mark_fold_sticky(
                    sf_session_key,
                    target_keep,
                    fold.dual_before,
                    fold.new_boundary,
                );
                *base_body = fold.body;
                *req_body = rebridge_body(bridge_mode, base_body, sent_model);
                state.turns_folded.fetch_add(1, Ordering::Relaxed);
                state.emit_usage_snapshot();
                trace_line(&format!(
                    "SILENT_COMPACT  | pid={:<11} | reactive fold {} -> {} items (dual {} -> {}, keep={})",
                    cand_pid,
                    fold.orig_items,
                    fold.new_items,
                    fold.dual_before,
                    fold.dual_after,
                    target_keep
                ));
                return true;
            }
        }
        if !guards.compact {
            guards.compact = true;
            if cfg_snap.session_compact_fallback
                && bridge_mode == BridgeMode::None
                && clean_sub
                    .trim_end_matches('/')
                    .eq_ignore_ascii_case("responses")
            {
                let dual_before = measure_body_dual(raw_unfolded_body);
                if let Some(compacted) = try_compact_escalation(
                    http_client,
                    base_url,
                    up_headers,
                    raw_unfolded_body,
                    sf_session_key,
                )
                .await
                {
                    mark_fold_sticky(sf_session_key, 12, dual_before, 0);
                    *base_body = compacted;
                    *req_body = base_body.clone();
                    state.auto_compactions.fetch_add(1, Ordering::Relaxed);
                    state.emit_usage_snapshot();
                    trace_line(&format!(
                        "AUTO_COMPACT    | pid={:<11} | compacted via /responses/compact and retrying",
                        cand_pid
                    ));
                    return true;
                }
            }
            // Fallback when provider lacks /responses/compact or escalation is off: tighter bounded fold (keep=6)
            let tight = fold_body_reactive(raw_unfolded_body, sf_session_key, 6);
            if tight.changed {
                mark_fold_sticky(sf_session_key, 6, tight.dual_before, tight.new_boundary);
                *base_body = tight.body;
                *req_body = rebridge_body(bridge_mode, base_body, sent_model);
                state.turns_folded.fetch_add(1, Ordering::Relaxed);
                state.emit_usage_snapshot();
                trace_line(&format!(
                    "SILENT_COMPACT  | pid={:<11} | tight fold {} -> {} items (dual {} -> {}, keep=6)",
                    cand_pid, tight.orig_items, tight.new_items, tight.dual_before, tight.dual_after
                ));
                return true;
            }
        }
    }

    // 3. Per-session request-limit rescue (rotate epoch alias cleanly)
    if !guards.rotated && is_session_request_limit_error(status_u16, err_lower) {
        if let Some((alias, rotated_body)) = rotate_session_alias(sf_session_key, base_body) {
            guards.rotated = true;
            *active_session_alias = Some(alias.clone());
            *raw_unfolded_body =
                apply_alias_to_body_if_present(raw_unfolded_body.clone(), &alias, true);
            *base_body = rotated_body;
            *req_body = rebridge_body(bridge_mode, base_body, sent_model);
            state.session_rotations.fetch_add(1, Ordering::Relaxed);
            state.emit_usage_snapshot();
            trace_line(&format!(
                "SESSION_ROTATE  | pid={:<11} | rotated session alias -> {} and retrying",
                cand_pid, alias
            ));
            return true;
        }
    }

    false
}

pub fn apply_provider_headers(
    headers: &mut reqwest::header::HeaderMap,
    entry: &ProviderEntry,
    base_url: &str,
) {
    let mut has_exosai_client = false;
    let mut has_exosai_free = false;
    for (k, v) in &entry.extra_headers {
        let ks = k.trim();
        let vs = v.trim();
        if ks.is_empty() || vs.is_empty() {
            continue;
        }
        if ks.eq_ignore_ascii_case("x-exosai-client") {
            has_exosai_client = true;
        } else if ks.eq_ignore_ascii_case("x-exosai-free-only") {
            has_exosai_free = true;
        }
        if let (Ok(hn), Ok(hv)) = (
            reqwest::header::HeaderName::from_bytes(ks.as_bytes()),
            reqwest::header::HeaderValue::from_str(vs),
        ) {
            headers.insert(hn, hv);
        }
    }
    if base_url.to_lowercase().contains("api.exosai.tech") {
        if !has_exosai_client {
            headers.insert(
                reqwest::header::HeaderName::from_static("x-exosai-client"),
                reqwest::header::HeaderValue::from_static("codex"),
            );
        }
        if !has_exosai_free {
            headers.insert(
                reqwest::header::HeaderName::from_static("x-exosai-free-only"),
                reqwest::header::HeaderValue::from_static("true"),
            );
        }
    }
    if !entry.user_agent.trim().is_empty() {
        if let Ok(value) = reqwest::header::HeaderValue::from_str(entry.user_agent.trim()) {
            headers.insert(reqwest::header::USER_AGENT, value);
        }
    }
}

fn needs_free_suffix(base_url: &str, entry: &ProviderEntry) -> bool {
    if !base_url.to_lowercase().contains("api.exosai.tech") {
        return false;
    }
    for (k, v) in &entry.extra_headers {
        if k.eq_ignore_ascii_case("x-exosai-free-only") {
            let low = v.trim().to_lowercase();
            return matches!(low.as_str(), "true" | "1" | "yes");
        }
    }
    true
}

fn maybe_append_free_suffix(
    base_url: &str,
    entry: &ProviderEntry,
    sent_model: &str,
    req_body: Bytes,
) -> (String, Bytes) {
    if !needs_free_suffix(base_url, entry) {
        return (sent_model.to_string(), req_body);
    }
    let m = sent_model.trim();
    if m.is_empty() || m.to_lowercase().ends_with(":free") {
        return (sent_model.to_string(), req_body);
    }
    let new_model = format!("{}:free", m);
    let new_body = rewrite_request_model(&req_body, &new_model);
    trace_line(&format!("EXOSAI_FREE_MAP | {} -> {}", m, new_model));
    (new_model, new_body)
}

fn parse_duration_hint_secs(raw: &str) -> Option<f64> {
    let s = raw.trim().to_lowercase();
    if s.is_empty() {
        return None;
    }
    if let Ok(v) = s.parse::<f64>() {
        if v.is_finite() && v > 0.0 {
            return Some(v);
        }
    }
    if let Some(ms) = s.strip_suffix("ms") {
        if let Ok(v) = ms.trim().parse::<f64>() {
            if v.is_finite() && v > 0.0 {
                return Some((v / 1000.0).max(0.5));
            }
        }
    }
    static DUR_RE: OnceLock<Regex> = OnceLock::new();
    let re = DUR_RE.get_or_init(|| {
        Regex::new(r"(?:(\d+(?:\.\d+)?)\s*m(?:in(?:ute)?s?)?)?\s*(?:(\d+(?:\.\d+)?)\s*s(?:ec(?:ond)?s?)?)?").unwrap()
    });
    if let Some(caps) = re.captures(&s) {
        let mins = caps
            .get(1)
            .and_then(|m| m.as_str().parse::<f64>().ok())
            .unwrap_or(0.0);
        let secs = caps
            .get(2)
            .and_then(|m| m.as_str().parse::<f64>().ok())
            .unwrap_or(0.0);
        let total = mins * 60.0 + secs;
        if total > 0.0 {
            return Some(total);
        }
    }
    None
}

/// With a backup provider ready, a rate limit longer than this isn't waited out.
const SHORT_WAIT_SECS: f64 = 5.0;

fn parse_429_delay_secs(
    retry_after_ms: &str,
    retry_after: &str,
    reset_req: &str,
    err_body_lower: &str,
    rate_hits: u32,
) -> f64 {
    if let Ok(ms) = retry_after_ms.trim().parse::<f64>() {
        if ms.is_finite() && ms > 0.0 {
            return (ms / 1000.0).clamp(1.0, 60.0);
        }
    }
    if let Some(s) = parse_duration_hint_secs(retry_after) {
        return s.clamp(1.0, 60.0);
    }
    if let Some(s) = parse_duration_hint_secs(reset_req) {
        return s.clamp(1.0, 60.0);
    }
    static BODY_RETRY_RE: OnceLock<Regex> = OnceLock::new();
    let re = BODY_RETRY_RE.get_or_init(|| {
        Regex::new(r"(?:retry[-_\s]*after|try again in|wait|reset in)[^0-9]{0,16}(\d+(?:\.\d+)?)\s*(ms|s|sec|seconds|m|min|minutes)?").unwrap()
    });
    if let Some(caps) = re.captures(err_body_lower) {
        if let Some(num) = caps.get(1).and_then(|m| m.as_str().parse::<f64>().ok()) {
            let unit = caps.get(2).map(|m| m.as_str()).unwrap_or("s");
            let secs = match unit {
                "ms" => num / 1000.0,
                "m" | "min" | "minutes" => num * 60.0,
                _ => num,
            };
            if secs.is_finite() && secs > 0.0 {
                return secs.clamp(1.0, 60.0);
            }
        }
    }
    let base = match rate_hits {
        0 | 1 => 0.6,
        2 => 1.3,
        3 => 3.0,
        4 => 5.0,
        _ => 8.0,
    };
    base * (0.8 + now_secs().fract().abs() * 0.4)
}

/// Answers that usually go away by themselves: timeouts, gateway errors,
/// Cloudflare's 520-527 and 530, and "overloaded" (529).
fn is_passing_error(status: u16) -> bool {
    matches!(status, 408 | 425 | 500 | 502 | 503 | 504 | 520..=530)
}

/// Half a second, then double, five seconds at most. A little random, so
/// parallel agents do not all come back at the same moment.
fn retry_delay(attempt: usize) -> Duration {
    let base = (0.5 * 2f64.powi(attempt.min(6) as i32)).min(5.0);
    safe_secs(base * (0.75 + now_secs().fract().abs() * 0.5))
}

/// Cuts a stream into lines as bytes, so a character that is split between two
/// chunks stays whole.
#[derive(Default)]
struct Lines(Vec<u8>);

impl Lines {
    fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.0.extend_from_slice(chunk);
        let Some(end) = self.0.iter().rposition(|b| *b == b'\n') else {
            return Vec::new();
        };
        let rest = self.0.split_off(end + 1);
        let whole = std::mem::replace(&mut self.0, rest);
        String::from_utf8_lossy(&whole)
            .lines()
            .map(String::from)
            .collect()
    }
    fn rest(&mut self) -> String {
        String::from_utf8_lossy(&std::mem::take(&mut self.0)).into_owned()
    }
}

fn remember_format(pid: &str, model: &str, sub: &str, mode: BridgeMode) {
    if mode != BridgeMode::None && sub.eq_ignore_ascii_case("responses") {
        if let Ok(mut s) = spoken().lock() {
            s.insert(format!("{pid} {model}"), mode);
        }
    }
}
fn forget_format(pid: &str, model: &str, status: u16) {
    if matches!(status, 400 | 404 | 405 | 415 | 422 | 501) {
        if let Ok(mut s) = spoken().lock() {
            s.remove(&format!("{pid} {model}"));
        }
    }
}

/// Which format a provider turned out to speak for a model, so that the wrong
/// one is not tried first on every request.
fn spoken() -> &'static Mutex<HashMap<String, BridgeMode>> {
    static S: OnceLock<Mutex<HashMap<String, BridgeMode>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

fn build_upstream_headers(req_headers: &HeaderMap, api_key: &str) -> reqwest::header::HeaderMap {
    let mut out = reqwest::header::HeaderMap::with_capacity(req_headers.len() + 4);
    let mut has_ua = false;
    let mut client_had_auth = false;
    let mut client_had_x_api_key = false;
    for (k, v) in req_headers.iter() {
        let kl = k.as_str().to_lowercase();
        if kl == "authorization" {
            client_had_auth = true;
            continue;
        }
        if kl == "x-api-key" {
            client_had_x_api_key = true;
            continue; // Preserve the auth scheme, never the client's credential.
        }
        if matches!(
            kl.as_str(),
            "x-goog-api-key"
                | "cookie"
                | "chatgpt-account-id"
                | "x-exo-session"
                | "x-exo-editor"
                | "x-exo-export"
        ) || REQ_STRIP_HEADERS.contains(&kl.as_str())
        {
            continue;
        }
        if kl == "user-agent" {
            has_ua = true;
            if let Ok(ua_s) = v.to_str() {
                record_observed_ua(ua_s);
            }
        }
        if let (Ok(hn), Ok(hv)) = (
            reqwest::header::HeaderName::from_bytes(k.as_str().as_bytes()),
            reqwest::header::HeaderValue::from_bytes(v.as_bytes()),
        ) {
            out.append(hn, hv);
        }
    }
    if client_had_x_api_key && !client_had_auth {
        if !api_key.is_empty() {
            if let Ok(hv) = reqwest::header::HeaderValue::from_str(api_key) {
                out.insert("x-api-key", hv);
            }
        }
    } else if !api_key.is_empty() {
        if let Ok(auth) = reqwest::header::HeaderValue::from_str(&format!("Bearer {}", api_key)) {
            out.insert(reqwest::header::AUTHORIZATION, auth);
        }
    }
    if !has_ua {
        if let Ok(hv) = reqwest::header::HeaderValue::from_str(&last_codex_ua()) {
            out.insert(reqwest::header::USER_AGENT, hv);
        }
    }
    out
}

fn copy_response_headers(src: &reqwest::header::HeaderMap) -> HeaderMap {
    let mut out = HeaderMap::with_capacity(src.len());
    for (k, v) in src.iter() {
        let kl = k.as_str().to_lowercase();
        if RESP_STRIP_HEADERS.contains(&kl.as_str()) {
            continue;
        }
        if let (Ok(hn), Ok(hv)) = (
            HeaderName::from_bytes(k.as_str().as_bytes()),
            HeaderValue::from_bytes(v.as_bytes()),
        ) {
            out.append(hn, hv);
        }
    }
    out
}

#[derive(Debug)]
struct ReasoningLoopTrigger {
    count: usize,
    dominant_len: usize,
    dominant_count: usize,
}

#[derive(Default)]
struct ReasoningLoopGuard {
    carry: String,
    window: VecDeque<(Instant, usize)>,
}

impl ReasoningLoopGuard {
    const WINDOW_SECS: u64 = 30;
    const MIN_CONSECUTIVE: usize = 96;
    const MIN_SAME_LEN: usize = 84;

    fn reset(&mut self) {
        self.window.clear();
    }

    fn feed(&mut self, chunk: &str, now: Instant) -> Option<ReasoningLoopTrigger> {
        self.carry.push_str(chunk);
        while let Some(pos) = self.carry.find('\n') {
            let line = self.carry[..pos].trim_end_matches('\r').to_string();
            self.carry.drain(..=pos);
            if let Some(trig) = self.process_line(&line, now) {
                return Some(trig);
            }
        }
        if self.carry.len() > 512 * 1024 {
            self.carry.clear();
        }
        None
    }

    fn process_line(&mut self, line: &str, now: Instant) -> Option<ReasoningLoopTrigger> {
        let data = line.strip_prefix("data:")?.trim();
        if data.is_empty() || data == "[DONE]" || !data.starts_with('{') {
            return None;
        }
        let interesting = data.contains("output_item.done")
            || data.contains("output_text")
            || data.contains("reasoning_summary")
            || data.contains("function_call")
            || data.contains("custom_tool_call");
        if !interesting {
            return None;
        }
        let Ok(val) = serde_json::from_str::<Value>(data) else {
            return None;
        };
        let ev_type = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
        match ev_type {
            "response.output_text.delta" | "response.reasoning_summary_text.delta" => {
                // Only reset when the delta actually carries non-empty text; empty
                // keepalive deltas must not defeat runaway reasoning loop detection.
                if val
                    .get("delta")
                    .and_then(|v| v.as_str())
                    .is_some_and(|d| !d.is_empty())
                {
                    self.reset();
                }
                return None;
            }
            "response.output_text.done"
            | "response.reasoning_summary_text.done"
            | "response.reasoning_summary_part.done"
            | "response.function_call_arguments.delta"
            | "response.function_call_arguments.done"
            | "response.custom_tool_call_input.delta"
            | "response.custom_tool_call_input.done" => {
                self.reset();
                return None;
            }
            "response.output_item.done" => {
                let Some(item) = val.get("item") else {
                    return None;
                };
                let item_type = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if item_type != "reasoning" {
                    self.reset();
                    return None;
                }
                let has_summary = item
                    .get("summary")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter().any(|s| {
                            s.get("text")
                                .and_then(|t| t.as_str())
                                .map(|t| !t.trim().is_empty())
                                .unwrap_or(false)
                        })
                    })
                    .unwrap_or(false);
                let has_content = item
                    .get("content")
                    .and_then(|v| v.as_array())
                    .map(|arr| !arr.is_empty())
                    .unwrap_or(false);
                if has_summary || has_content {
                    self.reset();
                    return None;
                }
                let enc_len = item
                    .get("encrypted_content")
                    .and_then(|v| v.as_str())
                    .map(|s| s.len())
                    .unwrap_or(0);
                if enc_len == 0 {
                    return None;
                }

                let cutoff = Duration::from_secs(Self::WINDOW_SECS);
                while let Some(&(ts, _)) = self.window.front() {
                    if now.saturating_duration_since(ts) > cutoff {
                        self.window.pop_front();
                    } else {
                        break;
                    }
                }
                self.window.push_back((now, enc_len));

                if self.window.len() >= Self::MIN_CONSECUTIVE {
                    let mut counts: HashMap<usize, usize> = HashMap::new();
                    let mut best_len = 0usize;
                    let mut best_cnt = 0usize;
                    for &(_, l) in &self.window {
                        let c = counts.entry(l).or_insert(0);
                        *c += 1;
                        if *c > best_cnt {
                            best_cnt = *c;
                            best_len = l;
                        }
                    }
                    if best_cnt >= Self::MIN_SAME_LEN {
                        return Some(ReasoningLoopTrigger {
                            count: self.window.len(),
                            dominant_len: best_len,
                            dominant_count: best_cnt,
                        });
                    }
                }
            }
            _ => {}
        }
        None
    }
}

impl ReasoningLoopGuard {
    // Keep the upstream error type for existing clients, including when the
    // entire loop arrived in the initial peek or the server forced SSE.
    fn end_event(&mut self, bytes: &[u8]) -> Option<Bytes> {
        let trigger = self.feed(&String::from_utf8_lossy(bytes), Instant::now())?;
        trace_line(&format!(
            "REASONING_LOOP  | count={} | same_len={} ({}x)",
            trigger.count, trigger.dominant_len, trigger.dominant_count
        ));
        let error = json!({"type":"error","error":{"type":"reasoning_loop_detected","message":
            format!("Stopped runaway upstream reasoning loop ({} empty items in 30 seconds). Retry manually.", trigger.count)}});
        Some(Bytes::from(format!("\n\nevent: error\ndata: {error}\n\n")))
    }
}

fn feed_sse_token_buffer(buf: &mut String, chunk_txt: &str, acc: &mut TokenUsage) {
    buf.push_str(chunk_txt);
    while let Some(pos) = buf.find('\n') {
        {
            let line = &buf[..pos];
            extract_tokens_from_sse_line(line, acc);
        }
        buf.drain(..=pos);
    }
    // Guard against unbounded growth on malformed streams with no newlines
    if buf.len() > 512 * 1024 {
        extract_tokens_from_sse_line(buf, acc);
        buf.clear();
    }
}

fn flush_sse_token_buffer(buf: &mut String, acc: &mut TokenUsage) {
    if !buf.trim().is_empty() {
        extract_tokens_from_sse_line(buf, acc);
    }
    buf.clear();
}

/// How long a tool waits before it hears something, and how often after that.
const FIRST_SIGN: Duration = Duration::from_secs(3);
const NEXT_SIGN: Duration = Duration::from_secs(5);

/// An error, in the way a stream of this format reports one.
fn stream_error(sub: &str, status: u16, body: &[u8]) -> String {
    let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let err = v.get("error").unwrap_or(&v);
    let message = err
        .get("message")
        .and_then(Value::as_str)
        .or(err.as_str())
        .map(String::from)
        .unwrap_or_else(|| {
            let t: String = String::from_utf8_lossy(body).chars().take(300).collect();
            if t.trim().is_empty() || t.trim_start().starts_with('<') {
                "The provider sent no details.".into()
            } else {
                t
            }
        });
    let message = format!("HTTP {status}: {message}");
    let code = err
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or(match status {
            429 => "rate_limit_exceeded",
            503 | 529 => "server_is_overloaded",
            400..=499 => "invalid_request_error",
            _ => "server_error",
        });
    if is_gemini_path(sub) {
        format!(
            "data: {}\n\n",
            json!({"error":{"code":status,"message":message}})
        )
    } else if sub.starts_with("messages") {
        let ev = json!({ "type": "error", "error": { "type": if status == 429 { "rate_limit_error" } else { "api_error" }, "message": message } });
        format!("event: error\ndata: {ev}\n\n")
    } else if sub.starts_with("responses") {
        let ev = json!({ "type": "response.failed", "response": { "id": format!("resp_{}", uuid::Uuid::new_v4().simple()), "object": "response", "status": "failed", "error": { "code": code, "message": message }, "output": [] } });
        format!("event: response.failed\ndata: {ev}\n\n")
    } else {
        format!(
            "data: {}\n\ndata: [DONE]\n\n",
            json!({ "error": { "message": message, "type": code, "code": code } })
        )
    }
}

/// Answers a tool. When a provider stays silent for a few seconds, the stream is
/// opened anyway and kept alive with comment lines, so the tool does not give up
/// while Exo waits or retries.
pub async fn proxy_forward(
    state: Arc<AppState>,
    explicit_pid: Option<String>,
    subpath: String,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body_bytes: Bytes,
) -> Response {
    let sub = subpath.trim_start_matches('/').to_ascii_lowercase();
    if method != Method::POST
        || !is_inference_path(&sub)
        || !extract_request_meta(&body_bytes, uri.query(), &sub).1
    {
        return forward(
            state,
            explicit_pid,
            subpath,
            method,
            uri,
            headers,
            body_bytes,
        )
        .await;
    }
    let mut work = Box::pin(forward(
        state,
        explicit_pid,
        subpath,
        method,
        uri,
        headers,
        body_bytes,
    ));
    if let Ok(res) = tokio::time::timeout(FIRST_SIGN, &mut work).await {
        let streams = res.status() == StatusCode::OK
            && res
                .headers()
                .get(axum::http::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|c| c.contains("event-stream"));
        if !streams {
            return res;
        }
        let (parts, body) = res.into_parts();
        let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);
        tokio::spawn(async move { keep_alive(body, &tx).await });
        return Response::from_parts(parts, Body::from_stream(ReceiverStream::new(rx)));
    }
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);
    tokio::spawn(async move {
        let sign = || Ok(Bytes::from_static(b": exo is waiting for the provider\n\n"));
        if tx.send(sign()).await.is_err() {
            return;
        }
        let res = loop {
            tokio::select! {
                r = &mut work => break r,
                _ = tx.closed() => return,
                _ = tokio::time::sleep(NEXT_SIGN) => {
                    if tx.send(sign()).await.is_err() {
                        return;
                    }
                }
            }
        };
        let status = res.status().as_u16();
        if status == 200 {
            keep_alive(res.into_body(), &tx).await;
        } else {
            let body = axum::body::to_bytes(res.into_body(), 1 << 20)
                .await
                .unwrap_or_default();
            let _ = tx
                .send(Ok(Bytes::from(stream_error(&sub, status, &body))))
                .await;
        }
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(
            axum::http::header::CONTENT_TYPE,
            HeaderValue::from_static("text/event-stream"),
        )
        .header(
            axum::http::header::CACHE_CONTROL,
            HeaderValue::from_static("no-cache"),
        )
        .body(Body::from_stream(ReceiverStream::new(rx)))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// Passes a stream on unchanged, with a comment line whenever it goes quiet
/// between two events.
async fn keep_alive(body: Body, tx: &mpsc::Sender<Result<Bytes, std::io::Error>>) {
    let mut stream = body.into_data_stream();
    let mut between = true;
    loop {
        match tokio::time::timeout(NEXT_SIGN, stream.next()).await {
            Ok(None) => return,
            Ok(Some(Ok(chunk))) => {
                if !chunk.is_empty() {
                    between = chunk.ends_with(b"\n\n") || chunk.ends_with(b"\r\n\r\n");
                }
                if tx.send(Ok(chunk)).await.is_err() {
                    return;
                }
            }
            Ok(Some(Err(e))) => {
                let _ = tx.send(Err(std::io::Error::other(e.to_string()))).await;
                return;
            }
            Err(_) if between => {
                if tx
                    .send(Ok(Bytes::from_static(b": still working\n\n")))
                    .await
                    .is_err()
                {
                    return;
                }
            }
            Err(_) => {}
        }
    }
}

async fn forward(
    state: Arc<AppState>,
    explicit_pid: Option<String>,
    subpath: String,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body_bytes: Bytes,
) -> Response {
    let mut pending = None;
    let response = forward_routed(
        state.clone(),
        explicit_pid,
        subpath,
        method,
        uri,
        headers,
        body_bytes,
        &mut pending,
    )
    .await;
    match pending {
        Some(key) => crate::external_cache::capture(state, key, response).await,
        None => response,
    }
}

#[allow(clippy::too_many_arguments)]
async fn forward_routed(
    state: Arc<AppState>,
    explicit_pid: Option<String>,
    subpath: String,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    mut body_bytes: Bytes,
    pending: &mut Option<(String, String)>,
) -> Response {
    if !state.enabled.load(Ordering::Relaxed) {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "error": {
                    "message": "Exo Switch proxy is paused. Click Resume Proxy in the dashboard.",
                    "type": "proxy_paused"
                }
            })),
        )
            .into_response();
    }

    // O(1) atomic Arc clone â€” zero HashMap/String allocations on hot path
    let cfg_snap = state.config_snapshot();

    let clean_sub = subpath.trim_start_matches('/');
    let is_post = method == Method::POST;
    let track_inference = is_post && is_inference_path(clean_sub);
    let (mut req_model_any, is_stream) =
        if is_post && (!body_bytes.is_empty() || uri.query().is_some()) {
            extract_request_meta(&body_bytes, uri.query(), clean_sub)
        } else {
            (String::new(), false)
        };
    if method == Method::GET
        && explicit_pid.is_none()
        && clean_sub.trim_end_matches('/') == "models"
        && !cfg_snap.aggregated_models.is_empty()
    {
        return Json(crate::aggregation::model_list(&cfg_snap)).into_response();
    }
    // The same destination rules apply to compaction: it contains the conversation too.
    let qualified =
        is_post && (req_model_any.starts_with("exo/") || req_model_any.starts_with("exo-claude/"));
    // Picked in Exo with the model, so it counts more than what the app asks for.
    let thinking =
        crate::aggregation::thinking(&req_model_any).filter(|_| qualified && track_inference);
    let synced_pid = if qualified {
        if let Some((pid, model)) = crate::aggregation::resolve(&cfg_snap, &req_model_any) {
            let pid = pid.to_owned();
            if !is_gemini_path(clean_sub) {
                body_bytes = rewrite_request_model(&body_bytes, model);
            }
            if let Some(level) = thinking {
                body_bytes = crate::thinking::set(&body_bytes, clean_sub, model, level);
            }
            req_model_any = model.to_owned();
            Some(pid)
        } else {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error":{"message":crate::aggregation::unavailable(&req_model_any)}})),
            )
                .into_response();
        }
    } else if explicit_pid.is_some() {
        // A caller cannot change the saved default, or override a named URL by
        // sending a Codex user agent while a different client is being rewired.
        if !cfg_snap
            .providers
            .contains_key(explicit_pid.as_deref().unwrap_or_default())
        {
            return crate::wire::unknown_provider();
        }
        explicit_pid
    } else if crate::wiring::is_codex_request(&headers) {
        state
            .codex_watcher
            .lock()
            .unwrap()
            .read_codex_provider(&cfg_snap)
            .0
    } else {
        None
    };

    let plugin_route = if track_inference && !qualified {
        crate::plugins::route(&state, &cfg_snap, &req_model_any, clean_sub)
    } else {
        None
    };
    if let Some(decision) = plugin_route.as_ref() {
        if !cfg_snap.providers.contains_key(&decision.provider) {
            return crate::wire::unknown_provider();
        }
        if let Some(model) = decision.model.as_ref() {
            if !is_gemini_path(clean_sub) {
                body_bytes = rewrite_request_model(&body_bytes, model);
            }
            req_model_any = model.clone();
        }
    }
    let routed_pid = plugin_route
        .as_ref()
        .map(|decision| decision.provider.as_str())
        .or(synced_pid.as_deref());
    // An installed routing rule is a pin, not a hint for model substitution or failover.
    let pinned = qualified || plugin_route.is_some();
    let Some((primary_pid, primary_entry, primary_name)) =
        resolve_active_provider(&cfg_snap, routed_pid)
    else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "error": {
                    "message": "No provider configured in Exo Switch. Add a provider in the dashboard.",
                    "type": "proxy_config_error"
                }
            })),
        )
            .into_response();
    };

    let primary_base = normalize_base_url(&primary_entry.base_url);
    let session = cfg_snap.sessions.slots(&primary_pid, primary_entry);
    let client = if session.is_some() {
        &state.session_client
    } else {
        &state.client
    };
    if session.is_some()
        && (!is_post
            || !match (primary_pid.as_str(), clean_sub.trim_end_matches('/')) {
                (crate::auth_import::CODEX, path) => is_stream && path == "responses",
                (crate::auth_import::ANTHROPIC, "messages" | "messages/count_tokens") => true,
                (_, "responses" | "chat/completions") => true,
                _ => false,
            })
    {
        return (StatusCode::BAD_REQUEST, Json(json!({"error":{"message":"Session imports are for inference only. Codex OAuth requires streaming Responses."}}))).into_response();
    }
    if primary_base.is_empty() || (session.is_none() && primary_entry.relay_key().is_none()) {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "error": {
                    "message": format!("Provider '{}' has no API key or base URL configured.", primary_name),
                    "type": "proxy_config_error"
                }
            })),
        )
            .into_response();
    }

    let mut selected_model = if track_inference {
        req_model_any.clone()
    } else {
        String::new()
    };
    if track_inference {
        crate::live::note_route(&primary_pid, &selected_model);
    }

    if blocked(&req_model_any, &cfg_snap.blocked_models) {
        if !crate::anti_luna::is_luna_model(&req_model_any) {
            // An operator's explicit deny list is not a request to silently
            // substitute a different (possibly more expensive) model.
            state.luna_blocks.fetch_add(1, Ordering::Relaxed);
            state.usage_dirty.store(true, Ordering::Relaxed);
            state.emit_usage_snapshot();
            return luna_block_response(
                &req_model_any,
                &primary_pid,
                "outbound",
                StatusCode::BAD_REQUEST,
            );
        }
        let Some(upgrade_target) = [
            primary_entry.default_model.trim().to_string(),
            crate::wiring::read_codex_root_value("model", ""),
            primary_entry.fallback_model.trim().to_string(),
            "gpt-6.3-astra".into(),
        ]
        .into_iter()
        .find(|m| !m.is_empty() && !blocked(m, &cfg_snap.blocked_models)) else {
            return luna_block_response(
                &req_model_any,
                &primary_pid,
                "outbound",
                StatusCode::BAD_REQUEST,
            );
        };

        if !is_gemini_path(clean_sub) {
            body_bytes = rewrite_request_model(&body_bytes, &upgrade_target);
        }
        if track_inference {
            selected_model = upgrade_target.clone();
        }
        state.luna_blocks.fetch_add(1, Ordering::Relaxed);
        state.usage_dirty.store(true, Ordering::Relaxed);
        state.emit_usage_snapshot();
        trace_line(&format!(
            "LUNA_UPGRADED   | pid={:<11} | dir=outbound       | {} -> {}",
            primary_pid, req_model_any, upgrade_target
        ));
    } else if !pinned
        && cfg_snap.model_upgrader_enabled
        && !req_model_any.is_empty()
        && (track_inference || clean_sub.ends_with("count_tokens"))
    {
        let probe_snap = state
            .probe_states
            .lock()
            .ok()
            .and_then(|m| m.get(&primary_pid).cloned());
        if let Some(dec) = crate::upgrader::evaluate_upgrade(
            &cfg_snap,
            &primary_pid,
            &primary_entry,
            probe_snap.as_ref(),
            &req_model_any,
        )
        .filter(|d| !blocked(&d.target, &cfg_snap.blocked_models))
        {
            if !is_gemini_path(clean_sub) {
                body_bytes = rewrite_request_model(&body_bytes, &dec.target);
            }
            if track_inference {
                selected_model = dec.target.clone();
            }
            state.model_upgrades.fetch_add(1, Ordering::Relaxed);
            crate::upgrader::record_hit(&dec.rule_id);
            state.emit_usage_snapshot();
            trace_line(&format!(
                "MODEL_UPGRADED  | pid={:<11} | rule={:<16} | {} -> {} ({})",
                primary_pid, dec.rule_name, dec.from, dec.target, dec.strategy
            ));
        }
    }

    // A replay must pass the same provider selection, aggregation, credential
    // and model policy checks as a live request. Never cache a fallback under
    // the primary route. Check before allocating an upstream activity record.
    if track_inference {
        crate::live::note_route(&primary_pid, &selected_model);
        if let Some(key) = crate::external_cache::cache_key(
            &cfg_snap,
            &primary_pid,
            &selected_model,
            clean_sub,
            &uri,
            &headers,
            &body_bytes,
        ) {
            if let Some(hit) = crate::external_cache::lookup(&state, &cfg_snap, &key).await {
                return hit;
            }
            *pending = Some((key, cfg_snap.external_cache_dir.clone()));
        }
    }

    // Keep the pre-decache body for Silent Compaction's stable session key.
    // Decacher itself is applied per candidate below so a provider override can
    // select a different strategy (or opt out) without changing the key.
    let pre_decacher_body = if cfg_snap.decacher_enabled {
        Some(body_bytes.clone())
    } else {
        None
    };

    let req_started = Instant::now();
    let rec_id = if track_inference {
        Some(state.begin_request(&primary_pid, &primary_name, &selected_model))
    } else {
        None
    };

    // Build strict model-aware failover candidates
    let candidates: Vec<String> = if track_inference && !pinned && session.is_none() {
        let probes_snap = state
            .probe_states
            .lock()
            .map(|m| m.clone())
            .unwrap_or_default();
        pick_failover_candidates(
            &primary_pid,
            &selected_model,
            &cfg_snap,
            &probes_snap,
            &state.circuit_breaker,
        )
    } else {
        vec![primary_pid.clone()]
    };

    let cooldown_sec = cfg_snap.cooldown_seconds as f64;
    let base_max_retries = if track_inference {
        cfg_snap.max_retries.clamp(1, 50)
    } else {
        2
    };
    let shaped_raw = body_bytes;
    let req_method =
        reqwest::Method::from_bytes(method.as_str().as_bytes()).unwrap_or(reqwest::Method::POST);

    let mut last_status = StatusCode::BAD_GATEWAY;
    let mut last_body =
        Bytes::from_static(br#"{"error":{"message":"Upstream unavailable","type":"proxy_error"}}"#);
    let mut last_ct = "application/json".to_string();

    for (cand_idx, cand_pid) in candidates.iter().enumerate() {
        let Some(entry) = cfg_snap.providers.get(cand_pid) else {
            continue;
        };
        if track_inference
            && (is_gemini_path(clean_sub) || matches!(clean_sub, "messages" | "chat/completions"))
            && !crate::wire::passthrough_path(clean_sub, entry)
        {
            continue;
        }
        let base_url = normalize_base_url(&entry.base_url);
        let local = [String::new()];
        let keys = match session.as_deref() {
            Some(slots) if cand_pid == &primary_pid => slots,
            Some(_) => continue,
            None => match entry.relay_key() {
                None => continue,
                Some("") => &local[..],
                Some(_) => &entry.keys,
            },
        };
        let provider_name = resolve_provider_display_name(cand_pid, Some(entry));
        let is_failover = cand_idx > 0 || cand_pid != &primary_pid;
        if is_failover {
            trace_line(&format!(
                "FAILOVER_ROUTE  | from={:<10} -> to={:<10} | model={}",
                primary_pid, cand_pid, selected_model
            ));
            state.mark_route_flags(rec_id, cand_pid, &provider_name, true, false);
        }

        let mut fallback_model = entry.fallback_model.trim().to_string();
        if pinned || blocked(&fallback_model, &cfg_snap.blocked_models) {
            fallback_model.clear();
        }

        let (mut sent_model, mut req_body) = if pinned {
            (req_model_any.clone(), shaped_raw.clone())
        } else if track_inference && is_gemini_path(clean_sub) {
            (selected_model.clone(), shaped_raw.clone())
        } else if track_inference {
            let (m0, b0) = resolve_claude_model_alias(&selected_model, shaped_raw.clone());
            maybe_append_free_suffix(&base_url, entry, &m0, b0)
        } else if is_post
            && clean_sub.to_ascii_lowercase().starts_with("messages/")
            && !req_model_any.is_empty()
        {
            resolve_claude_model_alias(&req_model_any, shaped_raw.clone())
        } else {
            (selected_model.clone(), shaped_raw.clone())
        };
        let note_format = crate::agents_md::WireFormat::from_subpath(clean_sub);
        let decache_mode = crate::decache::effective_mode(&cfg_snap, entry);
        let decache = (decache_mode != crate::decache::Mode::Off).then(crate::decache::Fresh::new);
        if let Some(fresh) = decache.as_ref() {
            let decache_format = if clean_sub
                .trim_end_matches('/')
                .to_ascii_lowercase()
                .starts_with("responses")
            {
                crate::agents_md::WireFormat::Responses
            } else {
                note_format
            };
            req_body = crate::decache::apply_body(req_body, decache_format, decache_mode, fresh);
        }
        let note_for = |requested: &str, sent: &str| -> Option<String> {
            if !track_inference {
                return None;
            }
            crate::agents_md::compose(entry, requested, sent)
                .map(|notes| crate::privacy::Guard::from_config(&cfg_snap).protect_note(notes.text))
        };
        let mut current_notes = note_for(&selected_model, &sent_model);
        if let Some(text) = current_notes.as_deref() {
            if let Some(updated) = crate::agents_md::inject(&req_body, note_format, text) {
                req_body = updated;
            } else {
                current_notes = None;
            }
        }
        let mut base_body = req_body.clone();
        let mut raw_unfolded_body = base_body.clone();
        let sf_mode = crate::session_filter::FilterMode::resolve(
            &cfg_snap.session_filter_mode,
            &entry.session_filter_mode,
        );
        let sf_session_key = if track_inference && sf_mode != crate::session_filter::FilterMode::Off
        {
            crate::session_filter::extract_session_key(
                &headers,
                pre_decacher_body.as_ref().unwrap_or(&base_body),
                cand_pid,
            )
        } else {
            None
        };
        let mut rescue_guards = RescueGuards::default();
        let mut active_session_alias: Option<String> = None;
        if track_inference && sf_mode != crate::session_filter::FilterMode::Off {
            let pf = crate::session_filter::preflight(
                base_body,
                sf_session_key.as_deref(),
                sf_mode,
                cfg_snap.turn_limit_max,
                cfg_snap.turn_limit_keep_recent,
                cfg_snap.session_rotate_after,
                decache_mode.rotates_prompt_key(),
            );
            base_body = pf.body;
            req_body = base_body.clone();
            active_session_alias = pf.session_alias;
            if pf.decrypt_repaired {
                let (rep, ch) =
                    crate::session_filter::strip_undecryptable_content(&raw_unfolded_body);
                if ch {
                    raw_unfolded_body = rep;
                }
            }
            if let Some(ref alias) = active_session_alias {
                raw_unfolded_body = crate::session_filter::apply_alias_to_body_if_present(
                    raw_unfolded_body,
                    alias,
                    !decache_mode.rotates_prompt_key(),
                );
            }
            if pf.folded {
                rescue_guards.preflight_folded = true;
                state.turns_folded.fetch_add(1, Ordering::Relaxed);
                state.emit_usage_snapshot();
                trace_line(&format!(
                    "SILENT_COMPACT  | pid={:<11} | folded {} -> {} items (dual {} -> {}, mode={})",
                    cand_pid,
                    pf.folded_from_items,
                    pf.folded_to_items,
                    pf.dual_before,
                    pf.dual_after,
                    sf_mode.as_str()
                ));
            }
            if pf.decrypt_repaired {
                rescue_guards.decrypt = true;
                state.decrypt_repairs.fetch_add(1, Ordering::Relaxed);
                state.emit_usage_snapshot();
                trace_line(&format!(
                    "DECRYPT_REPAIR  | pid={:<11} | sticky pre-flight encrypted_content strip",
                    cand_pid
                ));
            }
            if pf.rotated_epoch {
                state.session_rotations.fetch_add(1, Ordering::Relaxed);
                state.emit_usage_snapshot();
                trace_line(&format!(
                    "SESSION_ROTATE  | pid={:<11} | proactive epoch alias -> {}",
                    cand_pid,
                    active_session_alias.as_deref().unwrap_or("-")
                ));
            }
        }

        let is_gemini_provider = crate::wire::native_path("models", entry);
        let mut bridge_mode = if track_inference
            && clean_sub
                .trim_end_matches('/')
                .eq_ignore_ascii_case("responses")
        {
            let base_l = base_url.to_ascii_lowercase();
            match entry.protocol.as_str() {
                "gemini" => BridgeMode::Gemini,
                "anthropic" => BridgeMode::Anthropic,
                "chat_completions" => BridgeMode::Chat,
                "responses" => BridgeMode::None,
                // Preserve v2.0.2 auto-bridging for known native non-Responses endpoints
                // even when Stealth Mode is ON; only speculative probing/bridging stays disabled.
                _ if is_gemini_provider => BridgeMode::Gemini,
                _ if crate::wire::native_path("messages", entry)
                    || base_l.contains("anthropic.com")
                    || base_l.contains("routixai") =>
                {
                    BridgeMode::Anthropic
                }
                _ if base_l.contains("deepseek.com") => BridgeMode::Chat,
                _ if entry.stealth_mode => BridgeMode::None,
                _ => spoken()
                    .lock()
                    .ok()
                    .and_then(|s| s.get(&format!("{cand_pid} {sent_model}")).copied())
                    .unwrap_or(BridgeMode::None),
            }
        } else {
            BridgeMode::None
        };

        match bridge_mode {
            BridgeMode::Anthropic => {
                if let Some(bridged) = responses_to_anthropic_messages(&base_body) {
                    req_body = bridged;
                    state.mark_route_flags(rec_id, cand_pid, &provider_name, is_failover, true);
                } else {
                    bridge_mode = BridgeMode::None;
                }
            }
            BridgeMode::Chat => {
                if let Some(bridged) = responses_to_chat_completions(&base_body) {
                    req_body = bridged;
                    state.mark_route_flags(rec_id, cand_pid, &provider_name, is_failover, true);
                } else {
                    bridge_mode = BridgeMode::None;
                }
            }
            BridgeMode::Gemini => {
                let Some(body) = gemini::from_responses(&base_body, &sent_model) else {
                    state.finish_request(rec_id, 400, &sent_model);
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"error":{"message":"Cannot translate request to Gemini."}})),
                    )
                        .into_response();
                };
                req_body = body;
                state.mark_route_flags(rec_id, cand_pid, &provider_name, is_failover, true);
            }
            BridgeMode::None => {}
        }
        if thinking.is_some() || bridge_mode == BridgeMode::Chat {
            req_body = crate::thinking::fit(cand_pid, &sent_model, req_body);
            base_body = crate::thinking::fit(cand_pid, &sent_model, base_body);
        }

        // Session consent changes credential selection, not protocol negotiation,
        // probes, request shaping or any other strict-mode behavior.
        let pin_key = if session.is_some() {
            !cfg_snap.sessions.rotates(cand_pid)
        } else {
            entry.stealth_mode && entry.stealth_pin_key
        };
        let max_retries = if is_failover {
            0
        } else if !pin_key && (session.is_some() || entry.stealth_mode) {
            base_max_retries.min(keys.len().saturating_sub(1).max(1))
        } else if entry.stealth_mode {
            1
        } else if candidates.len() > 1 && cand_idx + 1 < candidates.len() {
            base_max_retries.min(8)
        } else {
            base_max_retries
        };

        let mut used_fallback = false;
        let mut stripped_compat = false;
        let mut retried_effort = false;
        let mut bad_keys: HashSet<String> = HashSet::new();
        let mut provider_failed = false;
        let max_429_hits: u32 = if is_failover {
            0
        } else if !pin_key && (session.is_some() || entry.stealth_mode) {
            max_retries as u32
        } else if entry.stealth_mode {
            1
        } else {
            (max_retries.max(30)) as u32
        };
        let mut attempt: usize = 0;
        let mut rate_429_hits: u32 = 0;
        let backup_waiting = cand_idx + 1 < candidates.len();

        while attempt <= max_retries {
            let active_keys: &[String] = if pin_key && keys.len() > 1 {
                if let Some(first_idx) = keys.iter().position(|k| !k.trim().is_empty()) {
                    &keys[first_idx..=first_idx]
                } else {
                    &[]
                }
            } else {
                keys
            };
            let Some(slot) = state.pick_best_slot(cand_pid, active_keys, &bad_keys) else {
                provider_failed = true;
                break;
            };

            let wait_cd = slot
                .meta
                .lock()
                .map(|m| m.cooldown_until - now_secs())
                .unwrap_or(0.0);
            if backup_waiting && wait_cd > SHORT_WAIT_SECS {
                provider_failed = true;
                last_status = StatusCode::TOO_MANY_REQUESTS;
                break;
            }
            if wait_cd > 0.0 {
                tokio::time::sleep(safe_secs(wait_cd.min(65.0))).await;
            }

            let eff_sub = match bridge_mode {
                BridgeMode::Chat => "chat/completions",
                BridgeMode::Anthropic => "messages",
                BridgeMode::Gemini => "generateContent",
                BridgeMode::None => clean_sub,
            };
            let mut target_url = if bridge_mode == BridgeMode::Gemini {
                gemini::generate_url(&base_url, &sent_model, is_stream)
            } else if gemini::is_count_tokens(eff_sub) {
                gemini::count_url(&base_url, &sent_model)
            } else if let Some(call) = gemini::parse_call(eff_sub) {
                let mut url = gemini::generate_url(&base_url, &sent_model, call.stream);
                if call.stream {
                    url.truncate(url.find('?').unwrap_or(url.len()));
                }
                url
            } else {
                format!("{}/{}", base_url.trim_end_matches('/'), eff_sub)
            };

            if let Some(q) = uri.query() {
                if !q.is_empty() && bridge_mode != BridgeMode::Gemini {
                    // A Gemini SDK may put its local proxy credential in ?key=.
                    if is_gemini_provider
                        || is_gemini_path(eff_sub)
                        || uri.path().contains("/v1beta/")
                    {
                        if let Ok(mut url) = reqwest::Url::parse(&target_url) {
                            let mut input = url.clone();
                            input.set_query(Some(q));
                            for (k, v) in input.query_pairs() {
                                if matches!(k.as_ref(), "alt" | "pageToken" | "pageSize") {
                                    url.query_pairs_mut().append_pair(&k, &v);
                                }
                            }
                            target_url = url.to_string();
                        }
                    } else {
                        if let Ok(mut url) = reqwest::Url::parse(&target_url) {
                            let mut input = url.clone();
                            input.set_query(Some(q));
                            for (key, value) in input.query_pairs() {
                                if !matches!(
                                    key.to_ascii_lowercase().as_str(),
                                    "key" | "api_key" | "access_token"
                                ) {
                                    url.query_pairs_mut().append_pair(&key, &value);
                                }
                            }
                            target_url = url.to_string();
                        }
                    }
                }
            }

            let mut up_headers = build_upstream_headers(&headers, &slot.key);
            if session.is_some() {
                if !cfg_snap
                    .sessions
                    .authorize(cand_pid, &slot.key, &mut up_headers)
                {
                    break;
                }
            } else {
                apply_anthropic_compat_headers(
                    &mut up_headers,
                    &slot.key,
                    eff_sub,
                    &base_url,
                    &sent_model,
                );
                if is_gemini_provider || is_gemini_path(eff_sub) || uri.path().contains("/v1beta/")
                {
                    up_headers.remove("x-api-key");
                    up_headers.remove(reqwest::header::AUTHORIZATION);
                    if !slot.key.is_empty() {
                        if let Ok(value) = HeaderValue::from_str(&slot.key) {
                            up_headers.insert("x-goog-api-key", value);
                        }
                    }
                }
                apply_provider_headers(&mut up_headers, entry, &base_url);
            }
            if let Some(fresh) = decache.as_ref() {
                crate::decache::apply_headers(&mut up_headers, decache_mode, fresh);
            }
            if let Some(ref alias) = active_session_alias {
                crate::session_filter::apply_session_alias_to_headers(&mut up_headers, alias);
            }
            if rescue_guards.preflight_folded
                || rescue_guards.folded
                || rescue_guards.decrypt
                || rescue_guards.compact
                || rescue_guards.rotated
                || bridge_mode != BridgeMode::None
            {
                up_headers.remove(reqwest::header::CONTENT_ENCODING);
                up_headers.remove(reqwest::header::CONTENT_LENGTH);
            }

            if is_failover || used_fallback {
                *pending = None;
            }
            if let Some(id) = rec_id {
                crate::live::note_route(cand_pid, &sent_model);
                state.record_attempt(id, &sent_model);
            }

            if is_stream && track_inference {
                {
                    let _turn = slot.lock.lock().await;
                    state.pacer_wait(cand_pid).await;
                    if let Ok(mut m) = slot.meta.lock() {
                        m.last_used = now_secs();
                    }
                }

                let resp_res = client
                    .request(req_method.clone(), &target_url)
                    .headers(up_headers.clone())
                    .body(req_body.clone())
                    .send()
                    .await;

                match resp_res {
                    Ok(upstream_resp) => {
                        let status_u16 = upstream_resp.status().as_u16();
                        if status_u16 != 200 {
                            let ct = upstream_resp
                                .headers()
                                .get("content-type")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("application/json")
                                .to_string();
                            let retry_after = upstream_resp
                                .headers()
                                .get("retry-after")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("")
                                .to_string();
                            let retry_after_ms = upstream_resp
                                .headers()
                                .get("retry-after-ms")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("")
                                .to_string();
                            let reset_req = upstream_resp
                                .headers()
                                .get("x-ratelimit-reset-requests")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("")
                                .to_string();
                            let err_bytes = upstream_resp.bytes().await.unwrap_or_default();

                            forget_format(cand_pid, &sent_model, status_u16);
                            last_status =
                                StatusCode::from_u16(status_u16).unwrap_or(StatusCode::BAD_GATEWAY);
                            last_body = err_bytes.clone();
                            last_ct = ct.clone();
                            state.total_errors.fetch_add(1, Ordering::Relaxed);

                            let err_lower = String::from_utf8_lossy(&err_bytes).to_lowercase();
                            if !retried_effort {
                                let retry = chat_without_unsupported_effort(
                                    bridge_mode,
                                    status_u16,
                                    &err_lower,
                                    &req_body,
                                )
                                .or_else(|| {
                                    if thinking.is_some() || bridge_mode == BridgeMode::Chat {
                                        crate::thinking::retry(
                                            cand_pid,
                                            &sent_model,
                                            status_u16,
                                            &err_lower,
                                            &req_body,
                                        )
                                    } else {
                                        None
                                    }
                                });
                                if let Some(less) = retry {
                                    retried_effort = true;
                                    req_body = less;
                                    continue;
                                }
                            }

                            if !entry.stealth_mode
                                && clean_sub.eq_ignore_ascii_case("responses")
                                && !entry.protocol.eq_ignore_ascii_case("responses")
                                && should_bridge_responses_error(status_u16, &err_lower)
                            {
                                let is_claude = sent_model.to_ascii_lowercase().contains("claude");
                                if bridge_mode == BridgeMode::None {
                                    if is_claude && err_lower.contains("/messages") {
                                        if let Some(bridged) =
                                            responses_to_anthropic_messages(&base_body)
                                        {
                                            bridge_mode = BridgeMode::Anthropic;
                                            req_body = bridged;
                                            state.mark_route_flags(
                                                rec_id,
                                                cand_pid,
                                                &provider_name,
                                                is_failover,
                                                true,
                                            );
                                            trace_line(&format!(
                                                "PROTO_BRIDGE    | pid={:<11} | /responses returned {} -> bridging to /messages (Anthropic)",
                                                cand_pid, status_u16
                                            ));
                                            continue;
                                        }
                                    }
                                    if let Some(bridged) = responses_to_chat_completions(&base_body)
                                    {
                                        bridge_mode = BridgeMode::Chat;
                                        req_body = bridged;
                                        state.mark_route_flags(
                                            rec_id,
                                            cand_pid,
                                            &provider_name,
                                            is_failover,
                                            true,
                                        );
                                        trace_line(&format!(
                                            "PROTO_BRIDGE    | pid={:<11} | /responses returned {} -> bridging to /chat/completions",
                                            cand_pid, status_u16
                                        ));
                                        continue;
                                    }
                                } else if bridge_mode == BridgeMode::Chat && is_claude {
                                    if let Some(bridged) =
                                        responses_to_anthropic_messages(&base_body)
                                    {
                                        bridge_mode = BridgeMode::Anthropic;
                                        req_body = bridged;
                                        state.mark_route_flags(
                                            rec_id,
                                            cand_pid,
                                            &provider_name,
                                            is_failover,
                                            true,
                                        );
                                        trace_line(&format!(
                                            "PROTO_BRIDGE    | pid={:<11} | /chat/completions returned {} -> bridging to /messages (Anthropic)",
                                            cand_pid, status_u16
                                        ));
                                        continue;
                                    }
                                }
                            }

                            if status_u16 == 400
                                && !stripped_compat
                                && (err_lower.contains("additional_tools")
                                    || err_lower.contains("previous_response_id")
                                    || err_lower.contains("stateless responses"))
                            {
                                let strip_prev = err_lower.contains("previous_response_id");
                                let (cleaned, changed) =
                                    strip_stateless_responses_fields(&req_body, strip_prev);
                                if changed {
                                    stripped_compat = true;
                                    req_body = cleaned.clone();
                                    base_body = cleaned;
                                    trace_line(&format!(
                                        "COMPAT_STRIP    | pid={:<11} | stripped stateless-unsupported fields and retrying",
                                        cand_pid
                                    ));
                                    continue;
                                }
                            }
                            if try_reactive_session_rescue(
                                &state,
                                if session.is_some() {
                                    &state.session_client
                                } else {
                                    &state.client
                                },
                                &cfg_snap,
                                sf_mode,
                                sf_session_key.as_deref(),
                                cand_pid,
                                &base_url,
                                clean_sub,
                                bridge_mode,
                                &sent_model,
                                &up_headers,
                                status_u16,
                                &err_lower,
                                &mut rescue_guards,
                                &mut raw_unfolded_body,
                                &mut base_body,
                                &mut req_body,
                                &mut active_session_alias,
                            )
                            .await
                            {
                                continue;
                            }
                            if !fallback_model.is_empty()
                                && !used_fallback
                                && !(cfg_snap.strict_model_failover
                                    && cand_idx + 1 < candidates.len())
                                && fallback_model != sent_model
                                && matches!(status_u16, 400 | 404)
                                && (err_lower.contains("model")
                                    || err_lower.contains("not_found")
                                    || err_lower.contains("paused"))
                            {
                                used_fallback = true;
                                let previous_notes = current_notes.take();
                                let rewritten = rewrite_request_model(&base_body, &fallback_model);
                                let (mapped_m, mapped_b) = maybe_append_free_suffix(
                                    &base_url,
                                    entry,
                                    &fallback_model,
                                    rewritten,
                                );
                                let next_notes = note_for(&fallback_model, &mapped_m);
                                let (mapped_b, base_notes_ok) = match crate::agents_md::replace(
                                    &mapped_b,
                                    note_format,
                                    previous_notes.as_deref(),
                                    next_notes.as_deref(),
                                ) {
                                    Some(body) => (body, true),
                                    None => (mapped_b, false),
                                };
                                let raw_rewritten =
                                    rewrite_request_model(&raw_unfolded_body, &fallback_model);
                                let (_, raw_mapped) = maybe_append_free_suffix(
                                    &base_url,
                                    entry,
                                    &fallback_model,
                                    raw_rewritten,
                                );
                                let (raw_mapped, raw_notes_ok) = match crate::agents_md::replace(
                                    &raw_mapped,
                                    note_format,
                                    previous_notes.as_deref(),
                                    next_notes.as_deref(),
                                ) {
                                    Some(body) => (body, true),
                                    None => (raw_mapped, false),
                                };
                                current_notes = if base_notes_ok && raw_notes_ok {
                                    next_notes
                                } else {
                                    previous_notes
                                };
                                base_body = mapped_b;
                                raw_unfolded_body = raw_mapped;
                                sent_model = mapped_m;
                                req_body = rebridge_body(bridge_mode, &base_body, &sent_model);
                                continue;
                            }
                            if matches!(status_u16, 401 | 403) {
                                bad_keys.insert(slot.key.clone());
                                provider_failed = true;
                                attempt += 1;
                                continue;
                            }
                            if status_u16 == 429 {
                                provider_failed = true;
                                // Some providers allow one request per key at a time. With
                                // another answer still running, wait for it instead of giving up.
                                let key_busy = slot.streams.load(Ordering::Relaxed) > 0;
                                if !key_busy || entry.stealth_mode {
                                    rate_429_hits = rate_429_hits.saturating_add(1);
                                }
                                let delay = parse_429_delay_secs(
                                    &retry_after_ms,
                                    &retry_after,
                                    &reset_req,
                                    &err_lower,
                                    rate_429_hits.max(1),
                                );
                                let active_keys_count = active_keys
                                    .iter()
                                    .map(|k| k.trim())
                                    .filter(|k| !k.is_empty() && !bad_keys.contains(*k))
                                    .count();
                                if is_failover
                                    || rate_429_hits > max_429_hits
                                    || (!key_busy && req_started.elapsed().as_secs() >= 180)
                                {
                                    break;
                                }
                                if active_keys_count > 1 {
                                    let key_cd = delay.clamp(5.0, cooldown_sec.max(15.0).min(60.0));
                                    if let Ok(mut m) = slot.meta.lock() {
                                        m.cooldown_until = now_secs() + key_cd;
                                    }
                                    trace_line(&format!(
                                        "RATE_LIMIT_429  | pid={:<11} | hit=#{} | rotating key (cd={:.1}s)",
                                        cand_pid, rate_429_hits, key_cd
                                    ));
                                } else {
                                    if let Ok(mut m) = slot.meta.lock() {
                                        m.cooldown_until = now_secs() + delay;
                                    }
                                    state.pacer_backoff(cand_pid, delay).await;
                                    trace_line(&format!(
                                        "RATE_LIMIT_429  | pid={:<11} | hit=#{} | waiting {:.1}s before retry",
                                        cand_pid, rate_429_hits, delay
                                    ));
                                    tokio::time::sleep(safe_secs(delay)).await;
                                }
                                continue;
                            }
                            if is_passing_error(status_u16) {
                                provider_failed = true;
                                if attempt < max_retries {
                                    tokio::time::sleep(retry_delay(attempt)).await;
                                }
                                attempt += 1;
                                continue;
                            }

                            if is_failover {
                                provider_failed = true;
                                break;
                            }
                            state.finish_request(rec_id, status_u16, "");
                            return (
                                last_status,
                                [(axum::http::header::CONTENT_TYPE, safe_ct_header(&ct))],
                                err_bytes,
                            )
                                .into_response();
                        }

                        // 200 OK streaming
                        remember_format(cand_pid, &sent_model, clean_sub, bridge_mode);
                        let seat = StreamSeat::take(&slot);
                        state.circuit_breaker.record_success(cand_pid);
                        state.mark_ttft(rec_id, req_started.elapsed().as_millis() as u64);

                        let hdr_model = extract_model_from_reqwest_headers(upstream_resp.headers());
                        if blocked(&hdr_model, &cfg_snap.blocked_models) {
                            state.luna_blocks.fetch_add(1, Ordering::Relaxed);
                            state.finish_request(rec_id, 502, &hdr_model);
                            return luna_block_response(
                                &hdr_model,
                                cand_pid,
                                "inbound_header",
                                StatusCode::BAD_GATEWAY,
                            );
                        }

                        state.record_live_model_health(
                            cand_pid,
                            &sent_model,
                            true,
                            200,
                            req_started.elapsed().as_millis() as u64,
                            &hdr_model,
                            "",
                            false,
                        );
                        let out_headers = copy_response_headers(upstream_resp.headers());
                        let mut stream = upstream_resp.bytes_stream();

                        if bridge_mode == BridgeMode::Anthropic {
                            let mut shapes = CallShapes::of(&base_body);
                            // Streaming translation: Anthropic /v1/messages SSE -> Responses API SSE
                            let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);
                            let state_bg = state.clone();
                            let sent_m_bg = sent_model.clone();
                            let pid_bg = cand_pid.clone();
                            let cfg_snap = cfg_snap.clone();
                            tokio::spawn(async move {
                                let _seat = seat;
                                let mut conv = AnthropicToResponsesSse::new(&sent_m_bg);
                                let mut lines = Lines::default();
                                let mut cut = false;
                                'abridge: while let Some(chunk_res) = stream.next().await {
                                    match chunk_res {
                                        Ok(chunk) => {
                                            for line in lines.push(&chunk) {
                                                let out_bytes = conv.push_line(&line);
                                                if blocked(&conv.model, &cfg_snap.blocked_models) {
                                                    state_bg
                                                        .luna_blocks
                                                        .fetch_add(1, Ordering::Relaxed);
                                                    trace_line(&format!(
                                                        "LUNA_BLOCKED    | pid={:<11} | dir=anth_stream    | model={}",
                                                        pid_bg, conv.model
                                                    ));
                                                    let ev = json!({
                                                        "type": "error",
                                                        "error": {
                                                            "message": format!("Blocked model '{}' by policy", conv.model),
                                                            "type": "luna_blocked"
                                                        }
                                                    });
                                                    let _ = tx
                                                        .send(Ok(Bytes::from(format!(
                                                            "event: error\ndata: {}\n\n",
                                                            ev
                                                        ))))
                                                        .await;
                                                    state_bg.finish_request(
                                                        rec_id,
                                                        502,
                                                        &conv.model,
                                                    );
                                                    return;
                                                }
                                                if !out_bytes.is_empty()
                                                    && tx
                                                        .send(Ok(Bytes::from(out_bytes)))
                                                        .await
                                                        .is_err()
                                                {
                                                    state_bg.finish_request_usage(
                                                        rec_id,
                                                        200,
                                                        &conv.model,
                                                        TokenUsage {
                                                            input: conv.input_tokens,
                                                            output: conv.output_tokens,
                                                            cached: conv.cached_tokens,
                                                            written: conv.written_tokens,
                                                        },
                                                    );
                                                    return;
                                                }
                                            }
                                        }
                                        Err(_) => {
                                            cut = true;
                                            break 'abridge;
                                        }
                                    }
                                }
                                let last = conv.push_line(&lines.rest());
                                if !cut
                                    && !last.is_empty()
                                    && tx.send(Ok(last.into())).await.is_err()
                                {
                                    state_bg.finish_request_usage(
                                        rec_id,
                                        200,
                                        &conv.model,
                                        TokenUsage {
                                            input: conv.input_tokens,
                                            output: conv.output_tokens,
                                            cached: conv.cached_tokens,
                                            written: conv.written_tokens,
                                        },
                                    );
                                    return;
                                }
                                let tail = if cut {
                                    conv.fail(
                                        "Upstream stream interrupted or blocked by model policy",
                                    )
                                } else {
                                    conv.finish()
                                };
                                if !tail.is_empty() {
                                    let _ = tx.send(Ok(Bytes::from(tail))).await;
                                }
                                state_bg.finish_request_usage(
                                    rec_id,
                                    if cut { 502 } else { 200 },
                                    &conv.model,
                                    TokenUsage {
                                        input: conv.input_tokens,
                                        output: conv.output_tokens,
                                        cached: conv.cached_tokens,
                                        written: conv.written_tokens,
                                    },
                                );
                            });

                            return Response::builder()
                                .status(StatusCode::OK)
                                .header(
                                    axum::http::header::CONTENT_TYPE,
                                    HeaderValue::from_static("text/event-stream"),
                                )
                                .header(
                                    axum::http::header::CACHE_CONTROL,
                                    HeaderValue::from_static("no-cache"),
                                )
                                .body(Body::from_stream(ReceiverStream::new(rx).map(
                                    move |part| part.map(|events| shapes.restore_events(events)),
                                )))
                                .unwrap_or_else(|_| {
                                    StatusCode::INTERNAL_SERVER_ERROR.into_response()
                                });
                        }

                        if bridge_mode == BridgeMode::Chat {
                            let mut shapes = CallShapes::of(&base_body);
                            // Streaming translation: Chat Completions SSE -> Responses API SSE
                            let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);
                            let state_bg = state.clone();
                            let sent_m_bg = sent_model.clone();
                            let pid_bg = cand_pid.clone();
                            let cfg_snap = cfg_snap.clone();
                            tokio::spawn(async move {
                                let _seat = seat;
                                let mut conv = ChatToResponsesSse::new(&sent_m_bg);
                                let mut lines = Lines::default();
                                let mut cut = false;
                                'bridge: while let Some(chunk_res) = stream.next().await {
                                    match chunk_res {
                                        Ok(chunk) => {
                                            for line in lines.push(&chunk) {
                                                let out_bytes = conv.push_line(&line);
                                                if blocked(&conv.model, &cfg_snap.blocked_models) {
                                                    state_bg
                                                        .luna_blocks
                                                        .fetch_add(1, Ordering::Relaxed);
                                                    trace_line(&format!(
                                                        "LUNA_BLOCKED    | pid={:<11} | dir=bridge_stream  | model={}",
                                                        pid_bg, conv.model
                                                    ));
                                                    let ev = json!({
                                                        "type": "error",
                                                        "error": {
                                                            "message": format!("Blocked model '{}' by policy", conv.model),
                                                            "type": "luna_blocked"
                                                        }
                                                    });
                                                    let _ = tx
                                                        .send(Ok(Bytes::from(format!(
                                                            "event: error\ndata: {}\n\n",
                                                            ev
                                                        ))))
                                                        .await;
                                                    state_bg.finish_request(
                                                        rec_id,
                                                        502,
                                                        &conv.model,
                                                    );
                                                    return;
                                                }
                                                if !out_bytes.is_empty()
                                                    && tx
                                                        .send(Ok(Bytes::from(out_bytes)))
                                                        .await
                                                        .is_err()
                                                {
                                                    state_bg.finish_request_with_tokens(
                                                        rec_id,
                                                        200,
                                                        &conv.model,
                                                        conv.input_tokens,
                                                        conv.output_tokens,
                                                    );
                                                    return;
                                                }
                                            }
                                        }
                                        Err(_) => {
                                            cut = true;
                                            break 'bridge;
                                        }
                                    }
                                }
                                let last = conv.push_line(&lines.rest());
                                if !cut
                                    && !last.is_empty()
                                    && tx.send(Ok(last.into())).await.is_err()
                                {
                                    state_bg.finish_request_with_tokens(
                                        rec_id,
                                        200,
                                        &conv.model,
                                        conv.input_tokens,
                                        conv.output_tokens,
                                    );
                                    return;
                                }
                                let tail = if cut {
                                    conv.fail(
                                        "Upstream stream interrupted or blocked by model policy",
                                    )
                                } else {
                                    conv.finish()
                                };
                                if !tail.is_empty() {
                                    let _ = tx.send(Ok(Bytes::from(tail))).await;
                                }
                                state_bg.finish_request_with_tokens(
                                    rec_id,
                                    if cut { 502 } else { 200 },
                                    &conv.model,
                                    conv.input_tokens,
                                    conv.output_tokens,
                                );
                            });

                            return Response::builder()
                                .status(StatusCode::OK)
                                .header(
                                    axum::http::header::CONTENT_TYPE,
                                    HeaderValue::from_static("text/event-stream"),
                                )
                                .header(
                                    axum::http::header::CACHE_CONTROL,
                                    HeaderValue::from_static("no-cache"),
                                )
                                .body(Body::from_stream(ReceiverStream::new(rx).map(
                                    move |part| part.map(|events| shapes.restore_events(events)),
                                )))
                                .unwrap_or_else(|_| {
                                    StatusCode::INTERNAL_SERVER_ERROR.into_response()
                                });
                        }

                        if bridge_mode == BridgeMode::Gemini {
                            let mut shapes = CallShapes::of(&base_body);
                            let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);
                            let state_bg = state.clone();
                            let sent_m_bg = sent_model.clone();
                            let pid_bg = cand_pid.clone();
                            let cfg_snap = cfg_snap.clone();
                            tokio::spawn(async move {
                                let _seat = seat;
                                let mut conv = gemini::FromGemini::new(&sent_m_bg);
                                let mut lines = Lines::default();
                                let mut cut = false;
                                while let Some(chunk_res) = stream.next().await {
                                    match chunk_res {
                                        Ok(chunk) => {
                                            for line in lines.push(&chunk) {
                                                let out_bytes = conv.push_line(&line);
                                                if blocked(&conv.model, &cfg_snap.blocked_models) {
                                                    state_bg
                                                        .luna_blocks
                                                        .fetch_add(1, Ordering::Relaxed);
                                                    trace_line(&format!("LUNA_BLOCKED    | pid={pid_bg} | dir=gemini_stream | model={}", conv.model));
                                                    cut = true;
                                                    break;
                                                }
                                                if !out_bytes.is_empty()
                                                    && tx
                                                        .send(Ok(Bytes::from(out_bytes)))
                                                        .await
                                                        .is_err()
                                                {
                                                    state_bg.finish_request_usage(
                                                        rec_id,
                                                        200,
                                                        &conv.model,
                                                        TokenUsage {
                                                            input: conv.usage.0,
                                                            output: conv.usage.1,
                                                            cached: conv.usage.2,
                                                            ..Default::default()
                                                        },
                                                    );
                                                    return;
                                                }
                                            }
                                        }
                                        Err(_) => {
                                            cut = true;
                                            break;
                                        }
                                    }
                                    if cut {
                                        break;
                                    }
                                }
                                let last = conv.push_line(&lines.rest());
                                if !cut
                                    && !last.is_empty()
                                    && tx.send(Ok(last.into())).await.is_err()
                                {
                                    state_bg.finish_request_usage(
                                        rec_id,
                                        200,
                                        &conv.model,
                                        TokenUsage {
                                            input: conv.usage.0,
                                            output: conv.usage.1,
                                            cached: conv.usage.2,
                                            ..Default::default()
                                        },
                                    );
                                    return;
                                }
                                let tail = if cut {
                                    conv.fail(
                                        "Upstream stream interrupted or blocked by model policy",
                                    )
                                } else {
                                    conv.finish()
                                };
                                if !tail.is_empty() {
                                    let _ = tx.send(Ok(Bytes::from(tail))).await;
                                }
                                state_bg.finish_request_usage(
                                    rec_id,
                                    if cut { 502 } else { 200 },
                                    &conv.model,
                                    TokenUsage {
                                        input: conv.usage.0,
                                        output: conv.usage.1,
                                        cached: conv.usage.2,
                                        ..Default::default()
                                    },
                                );
                            });
                            return Response::builder()
                                .status(StatusCode::OK)
                                .header(
                                    axum::http::header::CONTENT_TYPE,
                                    HeaderValue::from_static("text/event-stream"),
                                )
                                .header(
                                    axum::http::header::CACHE_CONTROL,
                                    HeaderValue::from_static("no-cache"),
                                )
                                .body(Body::from_stream(ReceiverStream::new(rx).map(
                                    move |part| part.map(|events| shapes.restore_events(events)),
                                )))
                                .unwrap_or_else(|_| {
                                    StatusCode::INTERNAL_SERVER_ERROR.into_response()
                                });
                        }

                        // Native Responses SSE streaming path
                        let mut runaway = (clean_sub
                            .trim_end_matches('/')
                            .eq_ignore_ascii_case("responses"))
                        .then(ReasoningLoopGuard::default);
                        let mut buffered: Vec<Bytes> = Vec::with_capacity(12);
                        let mut carry = String::new();
                        let mut tok_buf = String::new();
                        let mut total_peek = 0usize;
                        let mut detected_model = hdr_model;
                        let mut stream_tok = TokenUsage::default();
                        let mut broke_early = false;
                        let mut peek_err: Option<String> = None;
                        let mut saw_visible_delta = false;
                        let mut peek_accum = String::new();
                        let mut peek_runaway: Option<Bytes> = None;
                        let mut peek_deadline: Option<tokio::time::Instant> = None;

                        loop {
                            let next_chunk = if let Some(dl) = peek_deadline {
                                match tokio::time::timeout_at(dl, stream.next()).await {
                                    Ok(item) => item,
                                    Err(_) => {
                                        // Upstream is actively thinking (e.g. silent reasoning phase);
                                        // flush buffered events immediately so TTFT & headers stay live.
                                        broke_early = true;
                                        break;
                                    }
                                }
                            } else {
                                stream.next().await
                            };
                            let Some(chunk_res) = next_chunk else {
                                break;
                            };
                            match chunk_res {
                                Ok(chunk) => {
                                    // Once chunk 1 arrives, wait at most 2s for fast SSE errors / EOF
                                    // so long silent reasoning models never stall waiting for output!
                                    peek_deadline.get_or_insert_with(|| {
                                        tokio::time::Instant::now()
                                            + std::time::Duration::from_secs(2)
                                    });
                                    total_peek += chunk.len();
                                    let txt = String::from_utf8_lossy(&chunk);
                                    peek_accum.push_str(&txt);
                                    feed_sse_token_buffer(&mut tok_buf, &txt, &mut stream_tok);
                                    let scan = if carry.is_empty() {
                                        scan_sse_lines(&txt, &cfg_snap.blocked_models)
                                    } else {
                                        carry.push_str(&txt);
                                        scan_sse_lines(&carry, &cfg_snap.blocked_models)
                                    };
                                    carry = scan.carry;
                                    if let Some(bad) = scan.bad_luna {
                                        state.luna_blocks.fetch_add(1, Ordering::Relaxed);
                                        state.finish_request(rec_id, 502, &bad);
                                        return luna_block_response(
                                            &bad,
                                            cand_pid,
                                            "inbound_stream",
                                            StatusCode::BAD_GATEWAY,
                                        );
                                    }
                                    if detected_model.is_empty() {
                                        if let Some(dm) = scan.detected_model {
                                            detected_model = dm;
                                        }
                                    }
                                    if scan.saw_delta {
                                        saw_visible_delta = true;
                                    }
                                    // Check before the short/empty-stream retry decision. A
                                    // whole stuck stream can fit in a single HTTP body chunk.
                                    if let Some(end) =
                                        runaway.as_mut().and_then(|g| g.end_event(&chunk))
                                    {
                                        peek_runaway = Some(end);
                                        break;
                                    }
                                    buffered.push(chunk);
                                    let insp = inspect_sse_peek(&peek_accum);
                                    if insp.has_err {
                                        // Only break once the error's JSON `data:` payload has arrived
                                        // (so split `event: error\n` + `data: {...}` frames are never missed).
                                        if insp.has_err_payload || total_peek >= 65_536 {
                                            break;
                                        }
                                        continue;
                                    }
                                    if insp.has_real_output
                                        || scan.saw_delta
                                        || buffered.len() >= 20
                                        || total_peek >= 65_536
                                    {
                                        broke_early = true;
                                        break;
                                    }
                                }
                                Err(e) => {
                                    peek_err = Some(e.to_string());
                                    break;
                                }
                            }
                        }

                        if let Some(end) = peek_runaway {
                            if sf_mode != crate::session_filter::FilterMode::Off
                                && !rescue_guards.folded
                            {
                                let fold = crate::session_filter::fold_body_reactive(
                                    &raw_unfolded_body,
                                    sf_session_key.as_deref(),
                                    12,
                                );
                                if fold.changed {
                                    rescue_guards.folded = true;
                                    crate::session_filter::mark_fold_sticky(
                                        sf_session_key.as_deref(),
                                        12,
                                        fold.dual_before,
                                        fold.new_boundary,
                                    );
                                    base_body = fold.body;
                                    req_body = rebridge_body(bridge_mode, &base_body, &sent_model);
                                    state.turns_folded.fetch_add(1, Ordering::Relaxed);
                                    state.emit_usage_snapshot();
                                    trace_line(&format!(
                                        "SILENT_COMPACT  | pid={:<11} | reasoning-loop rescue {} -> {} items (dual {} -> {})",
                                        cand_pid,
                                        fold.orig_items,
                                        fold.new_items,
                                        fold.dual_before,
                                        fold.dual_after
                                    ));
                                    drop(seat);
                                    continue;
                                }
                            }
                            if sf_mode != crate::session_filter::FilterMode::Off {
                                crate::session_filter::mark_fold_sticky(
                                    sf_session_key.as_deref(),
                                    16,
                                    crate::session_filter::measure_body_dual(&raw_unfolded_body),
                                    0,
                                );
                            }
                            state.finish_request_usage(rec_id, 502, &detected_model, stream_tok);
                            return (
                                StatusCode::OK,
                                [
                                    (axum::http::header::CONTENT_TYPE, "text/event-stream"),
                                    (axum::http::header::CACHE_CONTROL, "no-cache"),
                                ],
                                end,
                            )
                                .into_response();
                        }

                        let peek_insp = inspect_sse_peek(&peek_accum);
                        if peek_insp.has_err && !saw_visible_delta {
                            let err_lower = peek_accum.to_lowercase();
                            if try_reactive_session_rescue(
                                &state,
                                if session.is_some() {
                                    &state.session_client
                                } else {
                                    &state.client
                                },
                                &cfg_snap,
                                sf_mode,
                                sf_session_key.as_deref(),
                                cand_pid,
                                &base_url,
                                clean_sub,
                                bridge_mode,
                                &sent_model,
                                &up_headers,
                                200,
                                &err_lower,
                                &mut rescue_guards,
                                &mut raw_unfolded_body,
                                &mut base_body,
                                &mut req_body,
                                &mut active_session_alias,
                            )
                            .await
                            {
                                drop(seat);
                                continue;
                            }
                        }

                        if clean_sub
                            .trim_end_matches('/')
                            .eq_ignore_ascii_case("responses")
                            && (peek_err.is_some()
                                || (!broke_early && !peek_insp.has_done && !peek_insp.has_err))
                        {
                            if sf_mode != crate::session_filter::FilterMode::Off
                                && !rescue_guards.folded
                                && crate::session_filter::measure_body_dual(&raw_unfolded_body)
                                    >= 35
                            {
                                let keep = if cfg_snap.turn_limit_keep_recent > 0 {
                                    cfg_snap.turn_limit_keep_recent.min(16)
                                } else {
                                    16
                                };
                                let fold = crate::session_filter::fold_body_reactive(
                                    &raw_unfolded_body,
                                    sf_session_key.as_deref(),
                                    keep,
                                );
                                if fold.changed {
                                    rescue_guards.folded = true;
                                    crate::session_filter::mark_fold_sticky(
                                        sf_session_key.as_deref(),
                                        keep,
                                        fold.dual_before,
                                        fold.new_boundary,
                                    );
                                    base_body = fold.body;
                                    req_body = rebridge_body(bridge_mode, &base_body, &sent_model);
                                    state.turns_folded.fetch_add(1, Ordering::Relaxed);
                                    state.emit_usage_snapshot();
                                    trace_line(&format!(
                                        "SILENT_COMPACT  | pid={:<11} | premature-EOF rescue {} -> {} items (dual {} -> {}, bytes={})",
                                        cand_pid,
                                        fold.orig_items,
                                        fold.new_items,
                                        fold.dual_before,
                                        fold.dual_after,
                                        total_peek
                                    ));
                                    drop(seat);
                                    continue;
                                }
                            }
                            if attempt < max_retries {
                                drop(seat);
                                provider_failed = true;
                                state.total_errors.fetch_add(1, Ordering::Relaxed);
                                last_status = StatusCode::BAD_GATEWAY;
                                last_body = Bytes::from_static(
                                    br#"{"error":{"message":"Upstream closed SSE stream before completion","type":"proxy_error"}}"#,
                                );
                                last_ct = "application/json".to_string();
                                trace_line(&format!(
                                    "EMPTY_SSE_RETRY | pid={:<11} | bytes={} | retrying upstream",
                                    cand_pid, total_peek
                                ));
                                tokio::time::sleep(retry_delay(attempt)).await;
                                attempt += 1;
                                continue;
                            }
                        }

                        let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);
                        let state_bg = state.clone();
                        let pid_bg = cand_pid.clone();
                        let sf_key_bg = sf_session_key.clone();
                        let pre_dual_bg = if sf_mode != crate::session_filter::FilterMode::Off
                            && sf_key_bg.is_some()
                        {
                            crate::session_filter::measure_body_dual(&raw_unfolded_body)
                        } else {
                            0
                        };

                        let cfg_snap = cfg_snap.clone();
                        tokio::spawn(async move {
                            let _seat = seat;
                            let mut late_carry = carry;
                            let mut tok_carry = tok_buf;
                            let mut final_model = detected_model;
                            let mut final_status: u16 = 200;
                            let mut tok_acc = stream_tok;

                            // Peeked chunks have already passed the same guard.
                            for b in buffered {
                                if tx.send(Ok(b)).await.is_err() {
                                    flush_sse_token_buffer(&mut tok_carry, &mut tok_acc);
                                    state_bg.finish_request_usage(
                                        rec_id,
                                        200,
                                        &final_model,
                                        tok_acc,
                                    );
                                    return;
                                }
                            }

                            let mre = model_bytes_regex();
                            // The read error ended the peek, and reqwest reports it only once:
                            // pass it on, or a cut answer would end like a finished one.
                            let cut = futures_util::stream::iter(
                                peek_err.map(|e| Err(std::io::Error::other(e))),
                            );
                            let mut stream =
                                cut.chain(stream.map(|c| c.map_err(std::io::Error::other)));

                            while let Some(chunk_res) = stream.next().await {
                                match chunk_res {
                                    Ok(chunk) => {
                                        let txt = String::from_utf8_lossy(&chunk);
                                        if let Some(end) = runaway
                                            .as_mut()
                                            .and_then(|guard| guard.end_event(&chunk))
                                        {
                                            if sf_mode != crate::session_filter::FilterMode::Off {
                                                crate::session_filter::mark_fold_sticky(
                                                    sf_key_bg.as_deref(),
                                                    16,
                                                    pre_dual_bg,
                                                    0,
                                                );
                                            }
                                            final_status = 502;
                                            let _ = tx.send(Ok(end)).await;
                                            break;
                                        }
                                        feed_sse_token_buffer(&mut tok_carry, &txt, &mut tok_acc);
                                        if final_model.is_empty() && txt.contains("\"model\"") {
                                            if let Some(c) = mre.captures(&txt) {
                                                if let Some(m) = c.get(1) {
                                                    final_model = m.as_str().to_string();
                                                }
                                            }
                                        }
                                        let scan = if late_carry.is_empty() {
                                            scan_sse_lines(&txt, &cfg_snap.blocked_models)
                                        } else {
                                            late_carry.push_str(&txt);
                                            scan_sse_lines(&late_carry, &cfg_snap.blocked_models)
                                        };
                                        late_carry = scan.carry;
                                        if late_carry.len() > 65_536 {
                                            late_carry.clear();
                                        }
                                        if let Some(bad) = scan.bad_luna {
                                            state_bg.luna_blocks.fetch_add(1, Ordering::Relaxed);
                                            final_status = 502;
                                            final_model = bad.clone();
                                            trace_line(&format!(
                                                "LUNA_BLOCKED    | pid={:<11} | dir=stream_late    | model={}",
                                                pid_bg, bad,
                                            ));
                                            let ev = json!({
                                                "type": "error",
                                                "error": {
                                                "message": format!("Blocked model '{}' by policy", bad),
                                                    "type": "luna_blocked"
                                                }
                                            });
                                            let _ = tx
                                                .send(Ok(Bytes::from(format!(
                                                    "event: error\ndata: {}\n\n",
                                                    ev
                                                ))))
                                                .await;
                                            break;
                                        }
                                        if tx.send(Ok(chunk)).await.is_err() {
                                            break;
                                        }
                                    }
                                    Err(e) => {
                                        final_status = 502;
                                        let _ = tx
                                            .send(Err(std::io::Error::other(e.to_string())))
                                            .await;
                                        break;
                                    }
                                }
                            }

                            flush_sse_token_buffer(&mut tok_carry, &mut tok_acc);
                            if !late_carry.trim().is_empty() {
                                late_carry.push('\n');
                                let scan = scan_sse_lines(&late_carry, &cfg_snap.blocked_models);
                                if final_model.is_empty() {
                                    if let Some(dm) = scan.detected_model {
                                        final_model = dm;
                                    }
                                }
                            }

                            state_bg.finish_request_usage(
                                rec_id,
                                final_status,
                                &final_model,
                                tok_acc,
                            );
                        });

                        let mut resp_builder = Response::builder().status(StatusCode::OK);
                        for (k, v) in out_headers.iter() {
                            resp_builder = resp_builder.header(k, v);
                        }
                        return resp_builder
                            .body(Body::from_stream(ReceiverStream::new(rx)))
                            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
                    }
                    Err(exc) => {
                        provider_failed = true;
                        state.total_errors.fetch_add(1, Ordering::Relaxed);
                        last_status = StatusCode::BAD_GATEWAY;
                        last_body = Bytes::from(
                            json!({"error": {"message": format!("Upstream transport error: {}", exc), "type": "proxy_error"}})
                                .to_string(),
                        );
                        last_ct = "application/json".to_string();
                        if attempt < max_retries {
                            tokio::time::sleep(retry_delay(attempt)).await;
                        }
                        attempt += 1;
                        continue;
                    }
                }
            }

            // Non-streaming path (also handles live SSE pass-through if upstream forces text/event-stream)
            let resp_res = if track_inference {
                {
                    let _turn = slot.lock.lock().await;
                    state.pacer_wait(cand_pid).await;
                    if let Ok(mut m) = slot.meta.lock() {
                        m.last_used = now_secs();
                    }
                }
                client
                    .request(req_method.clone(), &target_url)
                    .headers(up_headers.clone())
                    .body(req_body.clone())
                    .send()
                    .await
            } else {
                state
                    .client
                    .request(req_method.clone(), &target_url)
                    .headers(up_headers.clone())
                    .body(req_body.clone())
                    .send()
                    .await
            };

            match resp_res {
                Ok(upstream_resp) => {
                    let status_u16 = upstream_resp.status().as_u16();
                    let ct = upstream_resp
                        .headers()
                        .get("content-type")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("application/json")
                        .to_string();
                    let retry_after = upstream_resp
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    let retry_after_ms = upstream_resp
                        .headers()
                        .get("retry-after-ms")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    let reset_req = upstream_resp
                        .headers()
                        .get("x-ratelimit-reset-requests")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    let hdr_model = extract_model_from_reqwest_headers(upstream_resp.headers());
                    let out_headers = copy_response_headers(upstream_resp.headers());

                    if status_u16 == 200
                        && ct.to_lowercase().contains("text/event-stream")
                        && track_inference
                    {
                        state.circuit_breaker.record_success(cand_pid);
                        state.mark_ttft(rec_id, req_started.elapsed().as_millis() as u64);
                        if blocked(&hdr_model, &cfg_snap.blocked_models) {
                            state.luna_blocks.fetch_add(1, Ordering::Relaxed);
                            state.finish_request(rec_id, 502, &hdr_model);
                            return luna_block_response(
                                &hdr_model,
                                cand_pid,
                                "inbound_header",
                                StatusCode::BAD_GATEWAY,
                            );
                        }
                        state.record_live_model_health(
                            cand_pid,
                            &sent_model,
                            true,
                            200,
                            req_started.elapsed().as_millis() as u64,
                            &hdr_model,
                            "",
                            false,
                        );
                        let mut stream = upstream_resp.bytes_stream();
                        let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);
                        let state_bg = state.clone();
                        let pid_bg = cand_pid.clone();
                        let mut runaway = (clean_sub
                            .trim_end_matches('/')
                            .eq_ignore_ascii_case("responses")
                            && matches!(bridge_mode, BridgeMode::None))
                        .then(ReasoningLoopGuard::default);
                        let sf_key_bg = sf_session_key.clone();
                        let pre_dual_bg = if sf_mode != crate::session_filter::FilterMode::Off
                            && sf_key_bg.is_some()
                        {
                            crate::session_filter::measure_body_dual(&raw_unfolded_body)
                        } else {
                            0
                        };
                        let cfg_snap = cfg_snap.clone();
                        tokio::spawn(async move {
                            let mut late_carry = String::new();
                            let mut tok_carry = String::new();
                            let mut final_model = hdr_model;
                            let mut final_status: u16 = 200;
                            let mut tok_acc = TokenUsage::default();
                            while let Some(chunk_res) = stream.next().await {
                                match chunk_res {
                                    Ok(chunk) => {
                                        let txt = String::from_utf8_lossy(&chunk);
                                        if let Some(end) = runaway
                                            .as_mut()
                                            .and_then(|guard| guard.end_event(&chunk))
                                        {
                                            if sf_mode != crate::session_filter::FilterMode::Off {
                                                crate::session_filter::mark_fold_sticky(
                                                    sf_key_bg.as_deref(),
                                                    16,
                                                    pre_dual_bg,
                                                    0,
                                                );
                                            }
                                            final_status = 502;
                                            let _ = tx.send(Ok(end)).await;
                                            break;
                                        }
                                        feed_sse_token_buffer(&mut tok_carry, &txt, &mut tok_acc);
                                        let scan = if late_carry.is_empty() {
                                            scan_sse_lines(&txt, &cfg_snap.blocked_models)
                                        } else {
                                            late_carry.push_str(&txt);
                                            scan_sse_lines(&late_carry, &cfg_snap.blocked_models)
                                        };
                                        late_carry = scan.carry;
                                        if late_carry.len() > 65_536 {
                                            late_carry.clear();
                                        }
                                        if final_model.is_empty() {
                                            if let Some(dm) = scan.detected_model {
                                                final_model = dm;
                                            }
                                        }
                                        if let Some(bad) = scan.bad_luna {
                                            state_bg.luna_blocks.fetch_add(1, Ordering::Relaxed);
                                            final_status = 502;
                                            final_model = bad.clone();
                                            trace_line(&format!(
                                                "LUNA_BLOCKED    | pid={:<11} | dir=stream_auto    | model={}",
                                                pid_bg, bad,
                                            ));
                                            let ev = json!({
                                                "type": "error",
                                                "error": {
                                                    "message": format!("Blocked model '{}' by policy", bad),
                                                    "type": "luna_blocked"
                                                }
                                            });
                                            let _ = tx
                                                .send(Ok(Bytes::from(format!(
                                                    "event: error\ndata: {}\n\n",
                                                    ev
                                                ))))
                                                .await;
                                            break;
                                        }
                                        if tx.send(Ok(chunk)).await.is_err() {
                                            break;
                                        }
                                    }
                                    Err(e) => {
                                        final_status = 502;
                                        let _ = tx
                                            .send(Err(std::io::Error::other(e.to_string())))
                                            .await;
                                        break;
                                    }
                                }
                            }
                            flush_sse_token_buffer(&mut tok_carry, &mut tok_acc);
                            state_bg.finish_request_usage(
                                rec_id,
                                final_status,
                                &final_model,
                                tok_acc,
                            );
                        });
                        let mut resp_builder = Response::builder().status(StatusCode::OK);
                        for (k, v) in out_headers.iter() {
                            resp_builder = resp_builder.header(k, v);
                        }
                        return resp_builder
                            .body(Body::from_stream(ReceiverStream::new(rx)))
                            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
                    }

                    let resp_bytes = match upstream_resp.bytes().await {
                        Ok(b) => b,
                        Err(_) => {
                            // Cut off halfway: an empty "OK" would look like a finished answer.
                            provider_failed = true;
                            state.total_errors.fetch_add(1, Ordering::Relaxed);
                            last_status = StatusCode::BAD_GATEWAY;
                            last_body = Bytes::from_static(br#"{"error":{"message":"The provider's connection was cut during the answer","type":"proxy_error"}}"#);
                            last_ct = "application/json".to_string();
                            if attempt < max_retries {
                                tokio::time::sleep(retry_delay(attempt)).await;
                            }
                            attempt += 1;
                            continue;
                        }
                    };

                    if status_u16 == 200 {
                        state.circuit_breaker.record_success(cand_pid);
                        state.mark_ttft(rec_id, req_started.elapsed().as_millis() as u64);

                        if blocked(&hdr_model, &cfg_snap.blocked_models) {
                            state.luna_blocks.fetch_add(1, Ordering::Relaxed);
                            state.finish_request(rec_id, 502, &hdr_model);
                            return luna_block_response(
                                &hdr_model,
                                cand_pid,
                                "inbound_header",
                                StatusCode::BAD_GATEWAY,
                            );
                        }

                        if clean_sub.trim_end_matches('/').ends_with("models") {
                            let filtered =
                                strip_blocked_models(&resp_bytes, &cfg_snap.blocked_models)
                                    .map(Bytes::from)
                                    .unwrap_or_else(|| resp_bytes.clone());
                            let filtered = normalize_claude_models_json(&filtered);
                            let mut resp_builder = Response::builder().status(StatusCode::OK);
                            for (k, v) in out_headers.iter() {
                                resp_builder = resp_builder.header(k, v);
                            }
                            return resp_builder.body(Body::from(filtered)).unwrap_or_else(|_| {
                                StatusCode::INTERNAL_SERVER_ERROR.into_response()
                            });
                        }

                        let mut actual_model = hdr_model;
                        let mut tok_acc = TokenUsage::default();
                        let mut final_bytes = resp_bytes.clone();

                        if let Ok(val) = serde_json::from_slice::<Value>(&resp_bytes) {
                            tok_acc = extract_usage_tokens_full(&val);
                            if let Some(m) = extract_model_from_value(&val) {
                                if !m.is_empty() {
                                    actual_model = m;
                                }
                            }
                            if let Some(bad) = val
                                .as_array()
                                .into_iter()
                                .flatten()
                                .chain(std::iter::once(&val))
                                .find_map(|item| {
                                    blocked_protocol_model(item, &cfg_snap.blocked_models)
                                })
                            {
                                state.luna_blocks.fetch_add(1, Ordering::Relaxed);
                                state.finish_request(rec_id, 502, &bad);
                                return luna_block_response(
                                    &bad,
                                    cand_pid,
                                    "inbound_json",
                                    StatusCode::BAD_GATEWAY,
                                );
                            }
                            match bridge_mode {
                                BridgeMode::Chat => {
                                    let mut wrapped =
                                        chat_json_to_responses_json(&val, &sent_model);
                                    CallShapes::of(&base_body).restore_answer(&mut wrapped);
                                    if let Ok(vec) = serde_json::to_vec(&wrapped) {
                                        final_bytes = Bytes::from(vec);
                                    }
                                }
                                BridgeMode::Anthropic => {
                                    let mut wrapped =
                                        anthropic_json_to_responses_json(&val, &sent_model);
                                    CallShapes::of(&base_body).restore_answer(&mut wrapped);
                                    if let Ok(vec) = serde_json::to_vec(&wrapped) {
                                        final_bytes = Bytes::from(vec);
                                    }
                                }
                                BridgeMode::Gemini => {
                                    let mut wrapped =
                                        gemini::answer_to_responses(&val, &sent_model);
                                    CallShapes::of(&base_body).restore_answer(&mut wrapped);
                                    if let Ok(vec) = serde_json::to_vec(&wrapped) {
                                        final_bytes = Bytes::from(vec);
                                    }
                                }
                                BridgeMode::None => {}
                            }
                        }

                        if track_inference {
                            state.record_live_model_health(
                                cand_pid,
                                &sent_model,
                                true,
                                200,
                                req_started.elapsed().as_millis() as u64,
                                &actual_model,
                                "",
                                false,
                            );
                        }
                        state.finish_request_usage(rec_id, 200, &actual_model, tok_acc);
                        let mut resp_builder = Response::builder().status(StatusCode::OK);
                        for (k, v) in out_headers.iter() {
                            resp_builder = resp_builder.header(k, v);
                        }
                        return resp_builder
                            .body(Body::from(final_bytes))
                            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
                    }

                    last_status =
                        StatusCode::from_u16(status_u16).unwrap_or(StatusCode::BAD_GATEWAY);
                    last_body = resp_bytes.clone();
                    last_ct = ct.clone();
                    state.total_errors.fetch_add(1, Ordering::Relaxed);

                    let err_lower = String::from_utf8_lossy(&resp_bytes).to_lowercase();
                    if !retried_effort {
                        let retry = chat_without_unsupported_effort(
                            bridge_mode,
                            status_u16,
                            &err_lower,
                            &req_body,
                        )
                        .or_else(|| {
                            if thinking.is_some() || bridge_mode == BridgeMode::Chat {
                                crate::thinking::retry(
                                    cand_pid,
                                    &sent_model,
                                    status_u16,
                                    &err_lower,
                                    &req_body,
                                )
                            } else {
                                None
                            }
                        });
                        if let Some(less) = retry {
                            retried_effort = true;
                            req_body = less;
                            continue;
                        }
                    }

                    if !entry.stealth_mode
                        && track_inference
                        && clean_sub.eq_ignore_ascii_case("responses")
                        && !entry.protocol.eq_ignore_ascii_case("responses")
                        && should_bridge_responses_error(status_u16, &err_lower)
                    {
                        let is_claude = sent_model.to_ascii_lowercase().contains("claude");
                        if bridge_mode == BridgeMode::None {
                            if is_claude && err_lower.contains("/messages") {
                                if let Some(bridged) = responses_to_anthropic_messages(&base_body) {
                                    bridge_mode = BridgeMode::Anthropic;
                                    req_body = bridged;
                                    state.mark_route_flags(
                                        rec_id,
                                        cand_pid,
                                        &provider_name,
                                        is_failover,
                                        true,
                                    );
                                    continue;
                                }
                            }
                            if let Some(bridged) = responses_to_chat_completions(&base_body) {
                                bridge_mode = BridgeMode::Chat;
                                req_body = bridged;
                                state.mark_route_flags(
                                    rec_id,
                                    cand_pid,
                                    &provider_name,
                                    is_failover,
                                    true,
                                );
                                continue;
                            }
                        } else if bridge_mode == BridgeMode::Chat && is_claude {
                            if let Some(bridged) = responses_to_anthropic_messages(&base_body) {
                                bridge_mode = BridgeMode::Anthropic;
                                req_body = bridged;
                                state.mark_route_flags(
                                    rec_id,
                                    cand_pid,
                                    &provider_name,
                                    is_failover,
                                    true,
                                );
                                continue;
                            }
                        }
                    }

                    if track_inference
                        && status_u16 == 400
                        && !stripped_compat
                        && (err_lower.contains("additional_tools")
                            || err_lower.contains("previous_response_id")
                            || err_lower.contains("stateless responses"))
                    {
                        let strip_prev = err_lower.contains("previous_response_id");
                        let (cleaned, changed) =
                            strip_stateless_responses_fields(&req_body, strip_prev);
                        if changed {
                            stripped_compat = true;
                            req_body = cleaned.clone();
                            base_body = cleaned;
                            continue;
                        }
                    }
                    if track_inference
                        && try_reactive_session_rescue(
                            &state,
                            if session.is_some() {
                                &state.session_client
                            } else {
                                &state.client
                            },
                            &cfg_snap,
                            sf_mode,
                            sf_session_key.as_deref(),
                            cand_pid,
                            &base_url,
                            clean_sub,
                            bridge_mode,
                            &sent_model,
                            &up_headers,
                            status_u16,
                            &err_lower,
                            &mut rescue_guards,
                            &mut raw_unfolded_body,
                            &mut base_body,
                            &mut req_body,
                            &mut active_session_alias,
                        )
                        .await
                    {
                        continue;
                    }
                    if track_inference
                        && !fallback_model.is_empty()
                        && !used_fallback
                        && !(cfg_snap.strict_model_failover && cand_idx + 1 < candidates.len())
                        && fallback_model != sent_model
                        && matches!(status_u16, 400 | 404)
                        && (err_lower.contains("model")
                            || err_lower.contains("not_found")
                            || err_lower.contains("paused"))
                    {
                        used_fallback = true;
                        let previous_notes = current_notes.take();
                        let rewritten = rewrite_request_model(&base_body, &fallback_model);
                        let (mapped_m, mapped_b) =
                            maybe_append_free_suffix(&base_url, entry, &fallback_model, rewritten);
                        let next_notes = note_for(&fallback_model, &mapped_m);
                        let (mapped_b, base_notes_ok) = match crate::agents_md::replace(
                            &mapped_b,
                            note_format,
                            previous_notes.as_deref(),
                            next_notes.as_deref(),
                        ) {
                            Some(body) => (body, true),
                            None => (mapped_b, false),
                        };
                        let raw_rewritten =
                            rewrite_request_model(&raw_unfolded_body, &fallback_model);
                        let (_, raw_mapped) = maybe_append_free_suffix(
                            &base_url,
                            entry,
                            &fallback_model,
                            raw_rewritten,
                        );
                        let (raw_mapped, raw_notes_ok) = match crate::agents_md::replace(
                            &raw_mapped,
                            note_format,
                            previous_notes.as_deref(),
                            next_notes.as_deref(),
                        ) {
                            Some(body) => (body, true),
                            None => (raw_mapped, false),
                        };
                        current_notes = if base_notes_ok && raw_notes_ok {
                            next_notes
                        } else {
                            previous_notes
                        };
                        base_body = mapped_b;
                        raw_unfolded_body = raw_mapped;
                        sent_model = mapped_m;
                        req_body = rebridge_body(bridge_mode, &base_body, &sent_model);
                        continue;
                    }

                    if matches!(status_u16, 401 | 403) {
                        bad_keys.insert(slot.key.clone());
                        provider_failed = true;
                        attempt += 1;
                        continue;
                    }
                    if status_u16 == 429 {
                        provider_failed = true;
                        // Some providers allow one request per key at a time. With
                        // another answer still running, wait for it instead of giving up.
                        let key_busy = slot.streams.load(Ordering::Relaxed) > 0;
                        if !key_busy {
                            rate_429_hits = rate_429_hits.saturating_add(1);
                        }
                        let delay = parse_429_delay_secs(
                            &retry_after_ms,
                            &retry_after,
                            &reset_req,
                            &err_lower,
                            rate_429_hits.max(1),
                        );
                        let active_keys = active_keys
                            .iter()
                            .map(|k| k.trim())
                            .filter(|k| !k.is_empty() && !bad_keys.contains(*k))
                            .count();
                        // Every key had its turn, or the only one needs a long pause.
                        let tried_all = if active_keys > 1 {
                            rate_429_hits as usize >= active_keys
                        } else {
                            rate_429_hits > 1 || delay > SHORT_WAIT_SECS
                        };
                        let hand_over = backup_waiting && !key_busy && tried_all;
                        if hand_over {
                            if let Ok(mut m) = slot.meta.lock() {
                                m.cooldown_until = now_secs() + delay;
                            }
                        }
                        if is_failover
                            || hand_over
                            || rate_429_hits > max_429_hits
                            || req_started.elapsed().as_secs() >= 180
                        {
                            break;
                        }
                        if active_keys > 1 {
                            let key_cd = delay.clamp(5.0, cooldown_sec.max(15.0).min(60.0));
                            if let Ok(mut m) = slot.meta.lock() {
                                m.cooldown_until = now_secs() + key_cd;
                            }
                            trace_line(&format!(
                                "RATE_LIMIT_429  | pid={:<11} | hit=#{} | rotating key (cd={:.1}s)",
                                cand_pid, rate_429_hits, key_cd
                            ));
                        } else {
                            if let Ok(mut m) = slot.meta.lock() {
                                m.cooldown_until = now_secs() + delay;
                            }
                            state.pacer_backoff(cand_pid, delay).await;
                            trace_line(&format!(
                                "RATE_LIMIT_429  | pid={:<11} | hit=#{} | waiting {:.1}s before retry",
                                cand_pid, rate_429_hits, delay
                            ));
                            tokio::time::sleep(safe_secs(delay)).await;
                        }
                        continue;
                    }
                    if is_passing_error(status_u16) {
                        provider_failed = true;
                        if attempt < max_retries {
                            tokio::time::sleep(retry_delay(attempt)).await;
                        }
                        attempt += 1;
                        continue;
                    }

                    if is_failover {
                        provider_failed = true;
                        break;
                    }
                    state.finish_request(rec_id, status_u16, "");
                    return (
                        last_status,
                        [(axum::http::header::CONTENT_TYPE, safe_ct_header(&ct))],
                        resp_bytes,
                    )
                        .into_response();
                }
                Err(exc) => {
                    provider_failed = true;
                    state.total_errors.fetch_add(1, Ordering::Relaxed);
                    last_status = StatusCode::BAD_GATEWAY;
                    last_body = Bytes::from(
                        json!({"error": {"message": format!("Upstream transport error: {}", exc), "type": "proxy_error"}})
                            .to_string(),
                    );
                    last_ct = "application/json".to_string();
                    if attempt < max_retries {
                        tokio::time::sleep(retry_delay(attempt)).await;
                    }
                    attempt += 1;
                }
            }
        }

        if provider_failed && track_inference {
            let err_code = last_status.as_u16();
            let threshold = if is_failover {
                1
            } else {
                cfg_snap.circuit_failure_threshold
            };
            if is_failover || err_code != 429 || candidates.len() > 1 {
                state.circuit_breaker.record_failure(
                    cand_pid,
                    threshold,
                    cfg_snap.circuit_cooldown_seconds,
                    &format!("HTTP {}", err_code),
                );
            }
            if is_failover || matches!(err_code, 401 | 403) {
                state.record_live_model_health(
                    cand_pid,
                    &sent_model,
                    false,
                    err_code,
                    req_started.elapsed().as_millis() as u64,
                    "",
                    &format!("Live proxy failure (HTTP {})", err_code),
                    is_failover,
                );
            }
        }
    }

    state.finish_request(rec_id, last_status.as_u16(), "");
    (
        last_status,
        [(axum::http::header::CONTENT_TYPE, safe_ct_header(&last_ct))],
        last_body,
    )
        .into_response()
}

#[cfg(test)]
mod reasoning_loop_guard_tests {
    use super::*;

    fn empty_reasoning_event(id: usize, enc_len: usize) -> String {
        let blob = "A".repeat(enc_len);
        let payload = json!({
            "type": "response.output_item.done",
            "item": {
                "id": format!("rs_{}", id),
                "type": "reasoning",
                "summary": [],
                "encrypted_content": blob,
            }
        });
        format!("event: response.output_item.done\ndata: {}\n\n", payload)
    }

    #[test]
    fn catches_runaway_empty_reasoning_loop() {
        let mut g = ReasoningLoopGuard::default();
        let t0 = Instant::now();
        let mut triggered = None;
        for i in 0..100 {
            let ev = empty_reasoning_event(i, 4108);
            if let Some(trig) = g.feed(&ev, t0 + Duration::from_millis((i as u64) * 25)) {
                triggered = Some((i, trig));
                break;
            }
        }
        let (idx, trig) = triggered.expect("should trigger on 96th identical empty reasoning item");
        assert_eq!(idx, 95);
        assert_eq!(trig.count, 96);
        assert_eq!(trig.dominant_len, 4108);
        assert_eq!(trig.dominant_count, 96);
    }

    #[test]
    fn resets_on_visible_output_or_summary() {
        let mut g = ReasoningLoopGuard::default();
        let t0 = Instant::now();
        for i in 0..80 {
            assert!(g.feed(&empty_reasoning_event(i, 4108), t0).is_none());
        }
        let text_ev = format!(
            "event: response.output_text.delta\ndata: {}\n\n",
            json!({"type": "response.output_text.delta", "delta": "Hello"})
        );
        assert!(g.feed(&text_ev, t0).is_none());
        for i in 80..150 {
            assert!(g.feed(&empty_reasoning_event(i, 4108), t0).is_none());
        }
    }
}

#[cfg(test)]
mod forwarding_policy_tests {
    use super::*;

    #[test]
    fn only_the_top_level_transport_option_can_open_sse() {
        let nested = br#"{"input":{"stream":true},"messages":[{"type":"tool_use","input":{"stream":true}}]}"#;
        for path in ["responses", "messages", "chat/completions"] {
            assert!(!extract_request_meta(nested, None, path).1);
            assert!(
                !extract_request_meta(br#"{"stream":false,"other":{"stream":true}}"#, None, path).1
            );
            assert!(!extract_request_meta(br#"{"stream":"true"}"#, None, path).1);
            assert!(extract_request_meta(br#"{"stream" : true}"#, None, path).1);
        }
        let gemini = "models/test:streamGenerateContent";
        assert!(!extract_request_meta(nested, None, gemini).1);
        assert!(extract_request_meta(nested, Some("key=test&alt=sse"), gemini).1);
        assert!(
            !extract_request_meta(
                br#"{"stream":true}"#,
                Some("alt=sse"),
                "models/test:generateContent"
            )
            .1
        );
    }

    #[test]
    fn rebuilds_auth_using_only_the_selected_provider() {
        let mut input = HeaderMap::new();
        for name in [
            "authorization",
            "x-api-key",
            "x-goog-api-key",
            "cookie",
            "proxy-authorization",
            "x-exo-session",
            "chatgpt-account-id",
        ] {
            input.insert(name, HeaderValue::from_static("local-client-only"));
        }
        input.insert("user-agent", HeaderValue::from_static("fixture-desktop/1"));
        let out = build_upstream_headers(&input, "upstream-only");
        assert_eq!(out["authorization"], "Bearer upstream-only");
        assert_eq!(out["user-agent"], "fixture-desktop/1");
        assert!(!out.values().any(|v| v == "local-client-only"));
        input.remove("authorization");
        assert_eq!(
            build_upstream_headers(&input, "chosen")["x-api-key"],
            "chosen"
        );
    }

    #[test]
    fn explicit_ua_wins_over_compat_and_legacy_headers_for_this_provider_only() {
        let mut entry: ProviderEntry =
            serde_json::from_value(json!({"name":"test","base_url":"https://relay.example/v1",
            "user_agent":"fixture-harness/2", "extra_headers":{"user-agent":"legacy/1"}}))
            .unwrap();
        let mut h = HeaderMap::new();
        h.insert("user-agent", HeaderValue::from_static("fixture-desktop/1"));
        apply_anthropic_compat_headers(&mut h, "test", "messages", &entry.base_url, "test");
        apply_provider_headers(&mut h, &entry, &entry.base_url);
        assert_eq!(h["user-agent"], "fixture-harness/2");
        assert_eq!(
            crate::probe::relay_headers(&entry, "https://relay.example/v1/messages", "test", false)
                ["user-agent"],
            "fixture-harness/2"
        );
        entry.user_agent.clear();
        apply_provider_headers(&mut h, &entry, &entry.base_url);
        assert_eq!(h["user-agent"], "legacy/1");
    }
}
