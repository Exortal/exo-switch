use crate::anti_luna::{
    extract_model_from_value, extract_protocol_luna, is_luna_model, luna_block_response,
    scan_sse_lines, strip_luna_from_models_json,
};
use crate::config::{
    credential_is_oauth, credential_token, resolve_active_provider,
    resolve_provider_display_name, trace_line, ProviderEntry, ProxyConfig,
};
use crate::features::{
    anthropic_json_to_responses_json, chat_json_to_responses_json, extract_tokens_from_sse_line,
    extract_usage_tokens_full, load_usage_stats, pick_failover_candidates, redact_outbound_secrets,
    responses_to_anthropic_messages, responses_to_chat_completions, save_usage_stats,
    AnthropicToResponsesSse, ChatToResponsesSse, CircuitBreaker, DailyTokenBucket,
    PersistedUsageStats, TokenUsage,
};

/// How a Responses request reaches a provider that speaks something else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BridgeMode {
    None,
    Chat,
    Anthropic,
    Gemini,
}

/// Gemini takes its key in a header of its own, and would read the usual
/// `Authorization` header as a sign-in instead: the two cannot both go.
fn apply_gemini_headers(headers: &mut reqwest::header::HeaderMap, credential: &str) {
    // An OAuth access token can only ever be a bearer, so that is what stays.
    if credential_is_oauth(credential) {
        headers.remove("x-goog-api-key");
        return;
    }
    headers.remove(reqwest::header::AUTHORIZATION);
    if let Ok(value) = reqwest::header::HeaderValue::from_str(credential_token(credential)) {
        headers.insert("x-goog-api-key", value);
    }
}

static CLAUDE_ALIAS_MAP: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
static CLAUDE_DOT_RE: OnceLock<Regex> = OnceLock::new();

fn claude_alias_map() -> &'static Mutex<HashMap<String, String>> {
    CLAUDE_ALIAS_MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn normalize_claude_model_id(raw_id: &str) -> String {
    let re = CLAUDE_DOT_RE.get_or_init(|| {
        Regex::new(r"(?i)(claude-[a-z0-9-]+?-\d+)\.(\d+)").unwrap()
    });
    let clean = re.replace_all(raw_id, "$1-$2").to_string();
    if clean != raw_id {
        if let Ok(mut map) = claude_alias_map().lock() {
            if map.len() >= 256 && !map.contains_key(&clean) {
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
            if let Some(id_str) = item.get("id").and_then(|v| v.as_str()).map(|s| s.to_string()) {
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
        serde_json::to_vec(&val).map(Bytes::from).unwrap_or_else(|_| raw.clone())
    } else {
        raw.clone()
    }
}

fn resolve_claude_model_alias(model: &str, body: Bytes) -> (String, Bytes) {
    let mapped = claude_alias_map()
        .lock()
        .ok()
        .and_then(|m| m.get(model).cloned());
    if let Some(upstream_id) = mapped {
        if upstream_id != model {
            let rewritten = rewrite_request_model(&body, &upstream_id);
            return (upstream_id, rewritten);
        }
    }
    (model.to_string(), body)
}

const CHROME_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

fn apply_anthropic_compat_headers(
    headers: &mut reqwest::header::HeaderMap,
    api_key: &str,
    eff_sub: &str,
    base_url: &str,
    model: &str,
) {
    let bl = base_url.to_ascii_lowercase();
    let ml = model.to_ascii_lowercase();
    let is_anth = eff_sub.eq_ignore_ascii_case("messages")
        || bl.contains("anthropic.com")
        || bl.contains("routixai")
        || ml.starts_with("claude");
    if !is_anth {
        return;
    }
    if !api_key.is_empty() {
        if credential_is_oauth(api_key) {
            headers.remove("x-api-key");
            if let Ok(hv) = reqwest::header::HeaderValue::from_str(&format!("Bearer {}", credential_token(api_key))) {
                headers.insert(reqwest::header::AUTHORIZATION, hv);
            }
        } else if let Ok(hv) = reqwest::header::HeaderValue::from_str(credential_token(api_key)) {
            headers.insert("x-api-key", hv);
        }
    }
    if !headers.contains_key("anthropic-version") {
        headers.insert(
            "anthropic-version",
            reqwest::header::HeaderValue::from_static("2023-06-01"),
        );
    }
    headers.insert(
        reqwest::header::USER_AGENT,
        reqwest::header::HeaderValue::from_static(CHROME_UA),
    );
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

const HOP_BY_HOP_HEADERS: &[&str] = &[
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
    pub circuit_breaker: CircuitBreaker,
    pub slots: Mutex<HashMap<String, Vec<Arc<KeySlot>>>>,
    pub pacers: Mutex<HashMap<String, Arc<tokio::sync::Mutex<f64>>>>,
    pub activity: Mutex<VecDeque<ActivityRecord>>,
    pub model_usage: Mutex<HashMap<(String, String), ModelUsageRecord>>,
    pub probe_states: Mutex<HashMap<String, ProviderProbeState>>,
    pub codex_watcher: Mutex<CodexSyncWatcher>,
    pub events_tx: broadcast::Sender<String>,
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
    pub secrets_redacted: AtomicU64,
    pub total_input_tokens: AtomicU64,
    pub total_output_tokens: AtomicU64,
    pub total_cached_tokens: AtomicU64,
    pub daily_buckets: Mutex<BTreeMap<String, DailyTokenBucket>>,
    pub usage_dirty: AtomicBool,
    pub usage_sync: UsageSyncStore,
}

impl AppState {
    pub fn new(cfg: ProxyConfig) -> Arc<Self> {
        let client = reqwest::Client::builder()
            .http1_only()
            .tcp_nodelay(true)
            .tcp_keepalive(Duration::from_secs(30))
            .pool_max_idle_per_host(4)
            .pool_idle_timeout(Duration::from_secs(45))
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(300))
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
            cfg: RwLock::new(Arc::new(cfg)),
            client,
            circuit_breaker: CircuitBreaker::default(),
            slots: Mutex::new(HashMap::new()),
            pacers: Mutex::new(HashMap::new()),
            activity: Mutex::new(VecDeque::with_capacity(100)),
            model_usage: Mutex::new(usage_map),
            probe_states: Mutex::new(probe_states),
            codex_watcher: Mutex::new(CodexSyncWatcher::default()),
            events_tx,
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
            secrets_redacted: AtomicU64::new(persisted.secrets_redacted),
            total_input_tokens: AtomicU64::new(persisted.total_input_tokens),
            total_output_tokens: AtomicU64::new(persisted.total_output_tokens),
            total_cached_tokens: AtomicU64::new(persisted.total_cached_tokens),
            daily_buckets: Mutex::new(daily_map),
            usage_dirty: AtomicBool::new(false),
            usage_sync: UsageSyncStore::new(),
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

    pub fn emit_event(&self, kind: &str, payload: Value) {
        if self.events_tx.receiver_count() == 0 {
            return;
        }
        let msg = json!({ "kind": kind, "data": payload }).to_string();
        let _ = self.events_tx.send(msg);
    }

    /// Zero-allocation steady-state key slot picker (only resyncs when keys change).
    pub fn pick_best_slot(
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
                if k.is_empty() {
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

    pub async fn pacer_wait(&self, pid: &str) {
        let pacer = {
            let mut map = self.pacers.lock().unwrap();
            map.entry(pid.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(0.0)))
                .clone()
        };
        let mut next_ts = pacer.lock().await;
        let now = now_secs();
        if *next_ts > now {
            let wait = (*next_ts - now).min(60.0);
            tokio::time::sleep(safe_secs(wait)).await;
            *next_ts = now_secs() + 1.5;
        } else {
            *next_ts = now_secs() + 0.15;
        }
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
        let updated_probe: Option<ProviderProbeState> = if let Ok(mut map) = self.probe_states.lock()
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
        let prev_in = self.in_progress.load(Ordering::Relaxed);
        if prev_in > 0 {
            let _ = self.in_progress.compare_exchange(
                prev_in,
                prev_in - 1,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }
        if status != 200 {
            self.failed_requests.fetch_add(1, Ordering::Relaxed);
        }
        if in_tok > 0 {
            self.total_input_tokens.fetch_add(in_tok, Ordering::Relaxed);
        }
        if out_tok > 0 {
            self.total_output_tokens.fetch_add(out_tok, Ordering::Relaxed);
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
            append_proxy_event(
                &snap.provider,
                &credited_model,
                in_tok,
                cached_tok,
                out_tok,
                snap.ttft_ms,
                status,
            );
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

pub fn is_inference_path(clean_sub: &str) -> bool {
    matches!(
        clean_sub.trim_matches('/').to_lowercase().as_str(),
        "responses" | "chat/completions" | "completions" | "messages"
    )
}

#[derive(Deserialize, Default)]
struct RequestMeta {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    stream: Option<bool>,
}

/// Zero-DOM-allocation extraction of (model, is_stream) from large JSON payloads.
fn extract_request_meta(body: &[u8], query: Option<&str>) -> (String, bool) {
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

fn rewrite_request_model(body: &Bytes, new_model: &str) -> Bytes {
    if body.is_empty() || new_model.is_empty() {
        return body.clone();
    }
    if let Ok(mut obj) = serde_json::from_slice::<Value>(body) {
        if let Some(map) = obj.as_object_mut() {
            map.insert("model".to_string(), Value::String(new_model.to_string()));
            if let Ok(out) = serde_json::to_vec(&obj) {
                return Bytes::from(out);
            }
        }
    }
    body.clone()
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

fn is_orphan_tool_output(item: &Value) -> bool {
    let t = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let r = item.get("role").and_then(|v| v.as_str()).unwrap_or("");
    matches!(t, "function_call_output" | "custom_tool_call_output") || r == "tool"
}

fn turbo_shape_body(body: Bytes, turn_limit_max: usize, keep_recent: usize) -> Bytes {
    // Disabled by default (0): Codex handles native auto-compaction without losing task context or breaking prompt cache.
    if turn_limit_max == 0 || keep_recent == 0 || body.len() < 64_000 {
        return body;
    }
    let Ok(mut obj) = serde_json::from_slice::<Value>(&body) else {
        return body;
    };
    let Some(map) = obj.as_object_mut() else {
        return body;
    };
    let mut changed = false;
    for key in ["input", "messages"] {
        if let Some(arr) = map.get_mut(key).and_then(|v| v.as_array_mut()) {
            if arr.len() > turn_limit_max {
                let orig_len = arr.len();
                // Keep leading system/developer items + first user prompt so the model never forgets the task
                let mut head_end = 0usize;
                for (i, item) in arr.iter().enumerate() {
                    head_end = i + 1;
                    let role = item.get("role").and_then(|v| v.as_str()).unwrap_or("");
                    if role == "user" {
                        break;
                    }
                    if head_end >= 4 {
                        break;
                    }
                }
                let mut skip = orig_len.saturating_sub(keep_recent).max(head_end);
                // Never start the tail on an orphaned tool output (keeps tool_call/output pairs intact)
                while skip < orig_len && is_orphan_tool_output(&arr[skip]) {
                    skip += 1;
                }
                if skip > head_end && skip < orig_len {
                    let mut trimmed = Vec::with_capacity(head_end + (orig_len - skip));
                    trimmed.extend(arr.iter().take(head_end).cloned());
                    trimmed.extend(arr.iter().skip(skip).cloned());
                    *arr = trimmed;
                    changed = true;
                    trace_line(&format!(
                        "TURBO_SHAPE     | trimmed {}: {} -> {}",
                        key,
                        orig_len,
                        arr.len()
                    ));
                }
            }
        }
    }
    if changed {
        serde_json::to_vec(&obj).map(Bytes::from).unwrap_or(body)
    } else {
        body
    }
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
        0 | 1 => 1.5,
        2 => 3.0,
        3 => 5.0,
        4 => 7.0,
        _ => 10.0,
    };
    let jitter = now_secs().fract().abs() * 0.8;
    base + jitter
}

fn build_upstream_headers(req_headers: &HeaderMap, api_key: &str) -> reqwest::header::HeaderMap {
    let mut out = reqwest::header::HeaderMap::with_capacity(req_headers.len() + 4);
    let mut has_ua = false;
    for (k, v) in req_headers.iter() {
        let kl = k.as_str().to_lowercase();
        if HOP_BY_HOP_HEADERS.contains(&kl.as_str()) || kl == "authorization" {
            continue;
        }
        if kl == "x-api-key" && v.to_str().map(|s| s.trim() == crate::config::local_proxy_token() || s.trim() == "exo-local-key").unwrap_or(false) {
            continue;
        }
        if kl == "user-agent" {
            has_ua = true;
        }
        if let (Ok(hn), Ok(hv)) = (
            reqwest::header::HeaderName::from_bytes(k.as_str().as_bytes()),
            reqwest::header::HeaderValue::from_bytes(v.as_bytes()),
        ) {
            out.append(hn, hv);
        }
    }
    if let Ok(auth) = reqwest::header::HeaderValue::from_str(&format!("Bearer {}", credential_token(api_key))) {
        out.insert(reqwest::header::AUTHORIZATION, auth);
    }
    if !has_ua {
        out.insert(
            reqwest::header::USER_AGENT,
            reqwest::header::HeaderValue::from_static("codex_cli_rs/0.26.0"),
        );
    }
    out
}

fn copy_response_headers(src: &reqwest::header::HeaderMap) -> HeaderMap {
    let mut out = HeaderMap::with_capacity(src.len());
    for (k, v) in src.iter() {
        let kl = k.as_str().to_lowercase();
        if HOP_BY_HOP_HEADERS.contains(&kl.as_str()) {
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

pub async fn proxy_forward(
    state: Arc<AppState>,
    explicit_pid: Option<String>,
    subpath: String,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    mut body_bytes: Bytes,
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

    let (synced_pid, sync_target) = {
        let mut watcher = state.codex_watcher.lock().unwrap();
        watcher.sync_codex_provider(&headers, &cfg_snap, explicit_pid.as_deref())
    };
    if let Some(target) = sync_target {
        if cfg_snap.default_provider != target {
            state.update_config(|c| c.default_provider = target);
        }
    }

    let Some((primary_pid, primary_entry, primary_name)) =
        resolve_active_provider(&cfg_snap, synced_pid.as_deref())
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

    let primary_base = primary_entry.resolved_base_url();
    if primary_base.is_empty() || !primary_entry.keys.iter().any(|k| !k.trim().is_empty()) {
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

    let clean_sub = subpath.trim_start_matches('/');
    let is_post = method == Method::POST;
    let track_inference = is_post && is_inference_path(clean_sub);
    let (req_model_any, is_stream) = if is_post && (!body_bytes.is_empty() || uri.query().is_some()) {
        extract_request_meta(&body_bytes, uri.query())
    } else {
        (String::new(), false)
    };
    let mut selected_model = if track_inference {
        req_model_any.clone()
    } else {
        String::new()
    };

    if is_luna_model(&req_model_any) {
        let upgrade_target = [
            primary_entry.default_model.trim().to_string(),
            crate::wiring::read_codex_root_value("model", ""),
            primary_entry.fallback_model.trim().to_string(),
        ]
        .into_iter()
        .find(|m| !m.is_empty() && !is_luna_model(m))
        .unwrap_or_else(|| "gpt-6.3-astra".to_string());

        body_bytes = rewrite_request_model(&body_bytes, &upgrade_target);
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
    }

    // Optional Outbound Secret Redaction Filter (with O(n) raw-byte fast path)
    if cfg_snap.privacy_filter_enabled && track_inference && !body_bytes.is_empty() {
        let (redacted, count) = redact_outbound_secrets(body_bytes);
        body_bytes = redacted;
        if count > 0 {
            state
                .secrets_redacted
                .fetch_add(count as u64, Ordering::Relaxed);
            state.usage_dirty.store(true, Ordering::Relaxed);
            trace_line(&format!(
                "PRIVACY_REDACT  | pid={:<11} | masked={} secret(s) before upstream send",
                primary_pid, count
            ));
        }
    }

    let req_started = Instant::now();
    let rec_id = if track_inference {
        Some(state.begin_request(&primary_pid, &primary_name, &selected_model))
    } else {
        None
    };

    // Build strict model-aware failover candidates
    let candidates: Vec<String> = if track_inference {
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
    let shaped_raw = turbo_shape_body(
        body_bytes,
        cfg_snap.turn_limit_max,
        cfg_snap.turn_limit_keep_recent,
    );
    let req_method = reqwest::Method::from_bytes(method.as_str().as_bytes())
        .unwrap_or(reqwest::Method::POST);

    let mut last_status = StatusCode::BAD_GATEWAY;
    let mut last_body =
        Bytes::from_static(br#"{"error":{"message":"Upstream unavailable","type":"proxy_error"}}"#);
    let mut last_ct = "application/json".to_string();

    for (cand_idx, cand_pid) in candidates.iter().enumerate() {
        let Some(entry) = cfg_snap.providers.get(cand_pid) else {
            continue;
        };
        let base_url = entry.resolved_base_url();
        if base_url.is_empty() || !entry.keys.iter().any(|k| !k.trim().is_empty()) {
            continue;
        }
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
        if is_luna_model(&fallback_model) {
            fallback_model.clear();
        }

        let (mut sent_model, mut req_body) = if track_inference {
            let (m0, b0) = resolve_claude_model_alias(&selected_model, shaped_raw.clone());
            maybe_append_free_suffix(&base_url, entry, &m0, b0)
        } else {
            (selected_model.clone(), shaped_raw.clone())
        };
        let mut base_body = req_body.clone();

        // Operator notes about this provider or model go in front of everything
        // the harness sends. They are added here, before any bridging, so that
        // every protocol carries them in its own prompt slot.
        if track_inference {
            if let Some(notes) = crate::agents_md::compose(entry, &selected_model, &sent_model) {
                let format = crate::agents_md::WireFormat::from_subpath(clean_sub);
                if let Some(with_notes) =
                    crate::agents_md::inject(&base_body, format, &notes.text)
                {
                    base_body = with_notes;
                    req_body = base_body.clone();
                    let scope = match (&notes.model, notes.provider) {
                        (Some(model), true) => format!("provider + model {model}"),
                        (Some(model), false) => format!("model {model}"),
                        (None, _) => "provider".to_string(),
                    };
                    trace_line(&format!(
                        "AGENTS_MD       | pid={:<11} | shipped {} notes ahead of the harness prompt",
                        cand_pid, scope
                    ));
                }
            }
        }

        let base_l = base_url.to_ascii_lowercase();
        let mut bridge_mode = if track_inference && clean_sub.eq_ignore_ascii_case("responses") {
            if entry.protocol.eq_ignore_ascii_case("anthropic")
                || base_l.contains("anthropic.com")
                || base_l.contains("routixai")
            {
                BridgeMode::Anthropic
            } else if entry.protocol.eq_ignore_ascii_case("chat_completions")
                || base_l.contains("deepseek.com")
            {
                BridgeMode::Chat
            } else if entry.protocol.eq_ignore_ascii_case("gemini")
                || crate::wire::gemini::is_gemini_endpoint(&base_url)
            {
                BridgeMode::Gemini
            } else {
                BridgeMode::None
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
                if let Some(bridged) = crate::wire::gemini::from_responses(&base_body, &sent_model) {
                    req_body = bridged;
                    state.mark_route_flags(rec_id, cand_pid, &provider_name, is_failover, true);
                } else {
                    bridge_mode = BridgeMode::None;
                }
            }
            BridgeMode::None => {}
        }

        let max_retries = if is_failover {
            0
        } else if candidates.len() > 1 && cand_idx + 1 < candidates.len() {
            base_max_retries.min(8)
        } else {
            base_max_retries
        };

        let mut used_fallback = false;
        let mut stripped_compat = false;
        let mut bad_keys: HashSet<String> = HashSet::new();
        let mut provider_failed = false;
        let max_429_hits: u32 = if is_failover {
            0
        } else {
            (max_retries.max(30)) as u32
        };
        let mut attempt: usize = 0;
        let mut rate_429_hits: u32 = 0;

        while attempt <= max_retries {
            let Some(slot) = state.pick_best_slot(cand_pid, &entry.keys, &bad_keys) else {
                provider_failed = true;
                break;
            };

            let wait_cd = slot
                .meta
                .lock()
                .map(|m| m.cooldown_until - now_secs())
                .unwrap_or(0.0);
            if wait_cd > 0.0 {
                tokio::time::sleep(safe_secs(wait_cd.min(65.0))).await;
            }

            let eff_sub = match bridge_mode {
                BridgeMode::Chat => "chat/completions",
                BridgeMode::Anthropic => "messages",
                BridgeMode::Gemini => "models",
                BridgeMode::None => clean_sub,
            };
            // A Gemini call names its model, and whether it streams, in the path.
            let mut target_url = if bridge_mode == BridgeMode::Gemini {
                crate::wire::gemini::generate_url(&base_url, &sent_model, is_stream)
            } else {
                format!("{}/{}", base_url.trim_end_matches('/'), eff_sub)
            };
            if let Some(q) = uri.query() {
                if !q.is_empty() && bridge_mode != BridgeMode::Gemini {
                    target_url.push('?');
                    target_url.push_str(q);
                }
            }

            let mut up_headers = build_upstream_headers(&headers, &slot.key);
            apply_provider_headers(&mut up_headers, entry, &base_url);
            apply_anthropic_compat_headers(&mut up_headers, &slot.key, eff_sub, &base_url, &sent_model);
            if bridge_mode == BridgeMode::Gemini {
                apply_gemini_headers(&mut up_headers, &slot.key);
            }

            if let Some(id) = rec_id {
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

                let resp_res = state
                    .client
                    .request(req_method.clone(), &target_url)
                    .headers(up_headers)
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

                            last_status = StatusCode::from_u16(status_u16)
                                .unwrap_or(StatusCode::BAD_GATEWAY);
                            last_body = err_bytes.clone();
                            last_ct = ct.clone();
                            state.total_errors.fetch_add(1, Ordering::Relaxed);

                            let err_lower = String::from_utf8_lossy(&err_bytes).to_lowercase();

                            // Auto-bridge /responses -> /chat/completions or /messages (Claude/DeepSeek)
                            if clean_sub.eq_ignore_ascii_case("responses")
                                && !entry.protocol.eq_ignore_ascii_case("responses")
                                && should_bridge_responses_error(status_u16, &err_lower)
                            {
                                let is_claude = sent_model.to_ascii_lowercase().contains("claude");
                                if bridge_mode == BridgeMode::None {
                                    if is_claude && err_lower.contains("/messages") {
                                        if let Some(bridged) = responses_to_anthropic_messages(&base_body) {
                                            bridge_mode = BridgeMode::Anthropic;
                                            req_body = bridged;
                                            state.mark_route_flags(rec_id, cand_pid, &provider_name, is_failover, true);
                                            trace_line(&format!(
                                                "PROTO_BRIDGE    | pid={:<11} | /responses returned {} -> bridging to /messages (Anthropic)",
                                                cand_pid, status_u16
                                            ));
                                            continue;
                                        }
                                    }
                                    if crate::wire::gemini::is_gemini_endpoint(&base_url) {
                                        if let Some(bridged) = crate::wire::gemini::from_responses(&base_body, &sent_model) {
                                            bridge_mode = BridgeMode::Gemini;
                                            req_body = bridged;
                                            state.mark_route_flags(rec_id, cand_pid, &provider_name, is_failover, true);
                                            trace_line(&format!(
                                                "PROTO_BRIDGE    | pid={:<11} | /responses returned {} -> bridging to generateContent (Gemini)",
                                                cand_pid, status_u16
                                            ));
                                            continue;
                                        }
                                    }
                                    if let Some(bridged) = responses_to_chat_completions(&base_body) {
                                        bridge_mode = BridgeMode::Chat;
                                        req_body = bridged;
                                        state.mark_route_flags(rec_id, cand_pid, &provider_name, is_failover, true);
                                        trace_line(&format!(
                                            "PROTO_BRIDGE    | pid={:<11} | /responses returned {} -> bridging to /chat/completions",
                                            cand_pid, status_u16
                                        ));
                                        continue;
                                    }
                                } else if bridge_mode == BridgeMode::Chat && is_claude {
                                    if let Some(bridged) = responses_to_anthropic_messages(&base_body) {
                                        bridge_mode = BridgeMode::Anthropic;
                                        req_body = bridged;
                                        state.mark_route_flags(rec_id, cand_pid, &provider_name, is_failover, true);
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
                            if !fallback_model.is_empty()
                                && !used_fallback
                                && !(cfg_snap.strict_model_failover && cand_idx + 1 < candidates.len())
                                && fallback_model != sent_model
                                && matches!(status_u16, 400 | 404)
                                && (err_lower.contains("model")
                                    || err_lower.contains("not_found")
                                    || err_lower.contains("paused"))
                            {
                                used_fallback = true;
                                let rewritten = rewrite_request_model(&base_body, &fallback_model);
                                let (mapped_m, mapped_b) = maybe_append_free_suffix(
                                    &base_url,
                                    entry,
                                    &fallback_model,
                                    rewritten,
                                );
                                sent_model = mapped_m;
                                req_body = match bridge_mode {
                                    BridgeMode::Chat => responses_to_chat_completions(&mapped_b).unwrap_or(mapped_b),
                                    BridgeMode::Anthropic => responses_to_anthropic_messages(&mapped_b).unwrap_or(mapped_b),
                                    BridgeMode::Gemini => crate::wire::gemini::from_responses(&mapped_b, &sent_model).unwrap_or(mapped_b),
                                    BridgeMode::None => mapped_b,
                                };
                                continue;
                            }
                            if matches!(status_u16, 401 | 403) {
                                let active_keys = entry
                                    .keys
                                    .iter()
                                    .map(|k| k.trim())
                                    .filter(|k| !k.is_empty() && !bad_keys.contains(*k))
                                    .count();
                                if cfg_snap.key_rotation_enabled && active_keys > 1 {
                                    bad_keys.insert(slot.key.clone());
                                    if let Ok(mut m) = slot.meta.lock() {
                                        m.cooldown_until = now_secs()
                                            + cfg_snap.key_failure_cooldown_seconds as f64;
                                    }
                                    provider_failed = true;
                                    attempt += 1;
                                    trace_line(&format!(
                                        "CREDENTIAL_FAIL  | pid={:<11} | HTTP {} | rotating credential",
                                        cand_pid, status_u16
                                    ));
                                    continue;
                                }
                                provider_failed = true;
                                break;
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
                                let active_keys = entry
                                    .keys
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
                                if cfg_snap.key_rotation_enabled && active_keys > 1 {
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
                            if matches!(status_u16, 500 | 502 | 503 | 504 | 520 | 522 | 524) {
                                provider_failed = true;
                                if attempt < max_retries {
                                    let d = (0.8 * (attempt as f64 + 1.0)).min(6.0);
                                    tokio::time::sleep(safe_secs(d)).await;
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
                        let seat = StreamSeat::take(&slot);
                        state.circuit_breaker.record_success(cand_pid);
                        state.mark_ttft(rec_id, req_started.elapsed().as_millis() as u64);

                        let hdr_model = extract_model_from_reqwest_headers(upstream_resp.headers());
                        if is_luna_model(&hdr_model) {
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
                            // Streaming translation: Anthropic /v1/messages SSE -> Responses API SSE
                            let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);
                            let state_bg = state.clone();
                            let sent_m_bg = sent_model.clone();
                            let pid_bg = cand_pid.clone();
                            tokio::spawn(async move {
                                let _seat = seat;
                                let mut conv = AnthropicToResponsesSse::new(&sent_m_bg);
                                let mut carry = String::new();
                                'abridge: while let Some(chunk_res) = stream.next().await {
                                    match chunk_res {
                                        Ok(chunk) => {
                                            carry.push_str(&String::from_utf8_lossy(&chunk));
                                            while let Some(pos) = carry.find('\n') {
                                                let line = carry[..pos].to_string();
                                                carry.drain(..=pos);
                                                let out_bytes = conv.push_line(&line);
                                                if is_luna_model(&conv.model) {
                                                    state_bg.luna_blocks.fetch_add(1, Ordering::Relaxed);
                                                    trace_line(&format!(
                                                        "LUNA_BLOCKED    | pid={:<11} | dir=anth_stream    | model={}",
                                                        pid_bg, conv.model
                                                    ));
                                                    let ev = json!({
                                                        "type": "error",
                                                        "error": {
                                                            "message": format!("Blocked banned Luna model '{}'", conv.model),
                                                            "type": "luna_blocked"
                                                        }
                                                    });
                                                    let _ = tx.send(Ok(Bytes::from(format!("event: error\ndata: {}\n\n", ev)))).await;
                                                    state_bg.finish_request(rec_id, 502, &conv.model);
                                                    return;
                                                }
                                                if !out_bytes.is_empty()
                                                    && tx.send(Ok(Bytes::from(out_bytes))).await.is_err()
                                                {
                                                    state_bg.finish_request_usage(
                                                        rec_id,
                                                        200,
                                                        &conv.model,
                                                        TokenUsage {
                                                            input: conv.input_tokens,
                                                            output: conv.output_tokens,
                                                            cached: conv.cached_tokens,
                                                        },
                                                    );
                                                    return;
                                                }
                                            }
                                        }
                                        Err(_) => break 'abridge,
                                    }
                                }
                                if !carry.trim().is_empty() {
                                    let rem = conv.push_line(&carry);
                                    if !rem.is_empty() {
                                        let _ = tx.send(Ok(Bytes::from(rem))).await;
                                    }
                                }
                                let tail = conv.finish();
                                if !tail.is_empty() {
                                    let _ = tx.send(Ok(Bytes::from(tail))).await;
                                }
                                state_bg.finish_request_usage(
                                    rec_id,
                                    200,
                                    &conv.model,
                                    TokenUsage {
                                        input: conv.input_tokens,
                                        output: conv.output_tokens,
                                        cached: conv.cached_tokens,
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
                                .body(Body::from_stream(ReceiverStream::new(rx)))
                                .unwrap_or_else(|_| {
                                    StatusCode::INTERNAL_SERVER_ERROR.into_response()
                                });
                        }

                        if bridge_mode == BridgeMode::Chat {
                            // Streaming translation: Chat Completions SSE -> Responses API SSE
                            let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);
                            let state_bg = state.clone();
                            let sent_m_bg = sent_model.clone();
                            let pid_bg = cand_pid.clone();
                            tokio::spawn(async move {
                                let _seat = seat;
                                let mut conv = ChatToResponsesSse::new(&sent_m_bg);
                                let mut carry = String::new();
                                'bridge: while let Some(chunk_res) = stream.next().await {
                                    match chunk_res {
                                        Ok(chunk) => {
                                            carry.push_str(&String::from_utf8_lossy(&chunk));
                                            while let Some(pos) = carry.find('\n') {
                                                let line = carry[..pos].to_string();
                                                carry.drain(..=pos);
                                                let out_bytes = conv.push_line(&line);
                                                if is_luna_model(&conv.model) {
                                                    state_bg.luna_blocks.fetch_add(1, Ordering::Relaxed);
                                                    trace_line(&format!(
                                                        "LUNA_BLOCKED    | pid={:<11} | dir=bridge_stream  | model={}",
                                                        pid_bg, conv.model
                                                    ));
                                                    let ev = json!({
                                                        "type": "error",
                                                        "error": {
                                                            "message": format!("Blocked banned Luna model '{}'", conv.model),
                                                            "type": "luna_blocked"
                                                        }
                                                    });
                                                    let _ = tx.send(Ok(Bytes::from(format!("event: error\ndata: {}\n\n", ev)))).await;
                                                    state_bg.finish_request(rec_id, 502, &conv.model);
                                                    return;
                                                }
                                                if !out_bytes.is_empty()
                                                    && tx.send(Ok(Bytes::from(out_bytes))).await.is_err()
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
                                        Err(_) => break 'bridge,
                                    }
                                }
                                if !carry.trim().is_empty() {
                                    let rem = conv.push_line(&carry);
                                    if !rem.is_empty() {
                                        let _ = tx.send(Ok(Bytes::from(rem))).await;
                                    }
                                }
                                let tail = conv.finish();
                                if !tail.is_empty() {
                                    let _ = tx.send(Ok(Bytes::from(tail))).await;
                                }
                                state_bg.finish_request_with_tokens(
                                    rec_id,
                                    200,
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
                                .body(Body::from_stream(ReceiverStream::new(rx)))
                                .unwrap_or_else(|_| {
                                    StatusCode::INTERNAL_SERVER_ERROR.into_response()
                                });
                        }

                        if bridge_mode == BridgeMode::Gemini {
                            // Streaming translation: Gemini SSE -> Responses API SSE
                            let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);
                            let state_bg = state.clone();
                            let sent_m_bg = sent_model.clone();
                            let pid_bg = cand_pid.clone();
                            tokio::spawn(async move {
                                let _seat = seat;
                                let mut conv = crate::wire::gemini::FromGemini::new(&sent_m_bg);
                                let usage = |conv: &crate::wire::gemini::FromGemini| TokenUsage {
                                    input: conv.usage.0,
                                    output: conv.usage.1,
                                    cached: conv.usage.2,
                                };
                                let mut carry = String::new();
                                'gbridge: while let Some(chunk_res) = stream.next().await {
                                    match chunk_res {
                                        Ok(chunk) => {
                                            carry.push_str(&String::from_utf8_lossy(&chunk));
                                            while let Some(pos) = carry.find('\n') {
                                                let line = carry[..pos].to_string();
                                                carry.drain(..=pos);
                                                let out_bytes = conv.push_line(&line);
                                                if is_luna_model(&conv.model) {
                                                    state_bg.luna_blocks.fetch_add(1, Ordering::Relaxed);
                                                    trace_line(&format!(
                                                        "LUNA_BLOCKED    | pid={:<11} | dir=gemini_stream   | model={}",
                                                        pid_bg, conv.model
                                                    ));
                                                    let ev = json!({
                                                        "type": "error",
                                                        "error": {
                                                            "message": format!("Blocked banned Luna model '{}'", conv.model),
                                                            "type": "luna_blocked"
                                                        }
                                                    });
                                                    let _ = tx.send(Ok(Bytes::from(format!("event: error\ndata: {}\n\n", ev)))).await;
                                                    state_bg.finish_request(rec_id, 502, &conv.model);
                                                    return;
                                                }
                                                if !out_bytes.is_empty()
                                                    && tx.send(Ok(Bytes::from(out_bytes))).await.is_err()
                                                {
                                                    state_bg.finish_request_usage(rec_id, 200, &conv.model, usage(&conv));
                                                    return;
                                                }
                                            }
                                        }
                                        Err(_) => break 'gbridge,
                                    }
                                }
                                if !carry.trim().is_empty() {
                                    let rem = conv.push_line(&carry);
                                    if !rem.is_empty() {
                                        let _ = tx.send(Ok(Bytes::from(rem))).await;
                                    }
                                }
                                let tail = conv.finish();
                                if !tail.is_empty() {
                                    let _ = tx.send(Ok(Bytes::from(tail))).await;
                                }
                                state_bg.finish_request_usage(rec_id, 200, &conv.model, usage(&conv));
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
                                .body(Body::from_stream(ReceiverStream::new(rx)))
                                .unwrap_or_else(|_| {
                                    StatusCode::INTERNAL_SERVER_ERROR.into_response()
                                });
                        }

                        // Native Responses SSE streaming path
                        let mut buffered: Vec<Bytes> = Vec::with_capacity(12);
                        let mut carry = String::new();
                        let mut tok_buf = String::new();
                        let mut total_peek = 0usize;
                        let mut detected_model = hdr_model;
                        let mut stream_tok = TokenUsage::default();
                        let mut broke_early = false;
                        let mut peek_err = false;

                        while let Some(chunk_res) = stream.next().await {
                            match chunk_res {
                                Ok(chunk) => {
                                    total_peek += chunk.len();
                                    let txt = String::from_utf8_lossy(&chunk);
                                    feed_sse_token_buffer(&mut tok_buf, &txt, &mut stream_tok);
                                    let scan = if carry.is_empty() {
                                        scan_sse_lines(&txt)
                                    } else {
                                        carry.push_str(&txt);
                                        scan_sse_lines(&carry)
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
                                    buffered.push(chunk);
                                    if scan.saw_model
                                        || scan.saw_delta
                                        || buffered.len() >= 12
                                        || total_peek >= 32768
                                    {
                                        broke_early = true;
                                        break;
                                    }
                                }
                                Err(_) => {
                                    peek_err = true;
                                    break;
                                }
                            }
                        }

                        let peek_text: String = buffered.iter().map(|b| String::from_utf8_lossy(b)).collect();
                        let has_done = peek_text.contains("response.completed")
                            || peek_text.contains("response.done")
                            || peek_text.contains("data: [DONE]");
                        if (peek_err || (!broke_early && !has_done)) && attempt < max_retries {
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
                            tokio::time::sleep(safe_secs((1.0 + attempt as f64).min(5.0))).await;
                            attempt += 1;
                            continue;
                        }

                        let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);
                        let state_bg = state.clone();
                        let pid_bg = cand_pid.clone();

                        tokio::spawn(async move {
                            let _seat = seat;
                            let mut late_carry = carry;
                            let mut tok_carry = tok_buf;
                            let mut final_model = detected_model;
                            let mut final_status: u16 = 200;
                            let mut tok_acc = stream_tok;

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

                            static MODEL_BYTES_RE: OnceLock<Regex> = OnceLock::new();
                            let mre = MODEL_BYTES_RE.get_or_init(|| {
                                Regex::new(r#""model"\s*:\s*"([^"]{1,160})""#).unwrap()
                            });

                            while let Some(chunk_res) = stream.next().await {
                                match chunk_res {
                                    Ok(chunk) => {
                                        let txt = String::from_utf8_lossy(&chunk);
                                        feed_sse_token_buffer(&mut tok_carry, &txt, &mut tok_acc);
                                        if final_model.is_empty() && txt.contains("\"model\"") {
                                            if let Some(c) = mre.captures(&txt) {
                                                if let Some(m) = c.get(1) {
                                                    final_model = m.as_str().to_string();
                                                }
                                            }
                                        }
                                        let scan = if late_carry.is_empty() {
                                            scan_sse_lines(&txt)
                                        } else {
                                            late_carry.push_str(&txt);
                                            scan_sse_lines(&late_carry)
                                        };
                                        late_carry = scan.carry;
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
                                                    "message": format!("Blocked banned Luna model '{}'", bad),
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
                                        let _ = tx
                                            .send(Err(std::io::Error::new(
                                                std::io::ErrorKind::Other,
                                                e.to_string(),
                                            )))
                                            .await;
                                        break;
                                    }
                                }
                            }

                            flush_sse_token_buffer(&mut tok_carry, &mut tok_acc);
                            if !late_carry.trim().is_empty() {
                                late_carry.push('\n');
                                let scan = scan_sse_lines(&late_carry);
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
                            .unwrap_or_else(|_| {
                                StatusCode::INTERNAL_SERVER_ERROR.into_response()
                            });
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
                            tokio::time::sleep(safe_secs((attempt as f64 + 1.0).min(5.0))).await;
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
                state
                    .client
                    .request(req_method.clone(), &target_url)
                    .headers(up_headers)
                    .body(req_body.clone())
                    .send()
                    .await
            } else {
                state
                    .client
                    .request(req_method.clone(), &target_url)
                    .headers(up_headers)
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
                        if is_luna_model(&hdr_model) {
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
                                        feed_sse_token_buffer(&mut tok_carry, &txt, &mut tok_acc);
                                        let scan = if late_carry.is_empty() {
                                            scan_sse_lines(&txt)
                                        } else {
                                            late_carry.push_str(&txt);
                                            scan_sse_lines(&late_carry)
                                        };
                                        late_carry = scan.carry;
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
                                            break;
                                        }
                                        if tx.send(Ok(chunk)).await.is_err() {
                                            break;
                                        }
                                    }
                                    Err(e) => {
                                        let _ = tx
                                            .send(Err(std::io::Error::new(
                                                std::io::ErrorKind::Other,
                                                e.to_string(),
                                            )))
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
                            .unwrap_or_else(|_| {
                                StatusCode::INTERNAL_SERVER_ERROR.into_response()
                            });
                    }

                    let resp_bytes = upstream_resp.bytes().await.unwrap_or_default();

                    if status_u16 == 200 {
                        state.circuit_breaker.record_success(cand_pid);
                        state.mark_ttft(rec_id, req_started.elapsed().as_millis() as u64);

                        if is_luna_model(&hdr_model) {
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
                            let filtered = strip_luna_from_models_json(&resp_bytes).map(Bytes::from).unwrap_or_else(|| resp_bytes.clone());
                            let filtered = normalize_claude_models_json(&filtered);
                            let mut resp_builder = Response::builder().status(StatusCode::OK);
                            for (k, v) in out_headers.iter() {
                                resp_builder = resp_builder.header(k, v);
                            }
                            return resp_builder
                                .body(Body::from(filtered))
                                .unwrap_or_else(|_| {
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
                            if let Some(bad) = extract_protocol_luna(&val) {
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
                                    let wrapped = chat_json_to_responses_json(&val, &sent_model);
                                    if let Ok(vec) = serde_json::to_vec(&wrapped) {
                                        final_bytes = Bytes::from(vec);
                                    }
                                }
                                BridgeMode::Anthropic => {
                                    let wrapped = anthropic_json_to_responses_json(&val, &sent_model);
                                    if let Ok(vec) = serde_json::to_vec(&wrapped) {
                                        final_bytes = Bytes::from(vec);
                                    }
                                }
                                BridgeMode::Gemini => {
                                    let wrapped = crate::wire::gemini::answer_to_responses(&val, &sent_model);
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
                            .unwrap_or_else(|_| {
                                StatusCode::INTERNAL_SERVER_ERROR.into_response()
                            });
                    }

                    last_status =
                        StatusCode::from_u16(status_u16).unwrap_or(StatusCode::BAD_GATEWAY);
                    last_body = resp_bytes.clone();
                    last_ct = ct.clone();
                    state.total_errors.fetch_add(1, Ordering::Relaxed);

                    let err_lower = String::from_utf8_lossy(&resp_bytes).to_lowercase();

                    if track_inference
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
                                    state.mark_route_flags(rec_id, cand_pid, &provider_name, is_failover, true);
                                    continue;
                                }
                            }
                            if crate::wire::gemini::is_gemini_endpoint(&base_url) {
                                if let Some(bridged) = crate::wire::gemini::from_responses(&base_body, &sent_model) {
                                    bridge_mode = BridgeMode::Gemini;
                                    req_body = bridged;
                                    state.mark_route_flags(rec_id, cand_pid, &provider_name, is_failover, true);
                                    trace_line(&format!(
                                        "PROTO_BRIDGE    | pid={:<11} | /responses returned {} -> bridging to generateContent (Gemini)",
                                        cand_pid, status_u16
                                    ));
                                    continue;
                                }
                            }
                            if let Some(bridged) = responses_to_chat_completions(&base_body) {
                                bridge_mode = BridgeMode::Chat;
                                req_body = bridged;
                                state.mark_route_flags(rec_id, cand_pid, &provider_name, is_failover, true);
                                continue;
                            }
                        } else if bridge_mode == BridgeMode::Chat && is_claude {
                            if let Some(bridged) = responses_to_anthropic_messages(&base_body) {
                                bridge_mode = BridgeMode::Anthropic;
                                req_body = bridged;
                                state.mark_route_flags(rec_id, cand_pid, &provider_name, is_failover, true);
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
                        let rewritten = rewrite_request_model(&base_body, &fallback_model);
                        let (mapped_m, mapped_b) = maybe_append_free_suffix(
                            &base_url,
                            entry,
                            &fallback_model,
                            rewritten,
                        );
                        sent_model = mapped_m;
                        req_body = match bridge_mode {
                            BridgeMode::Chat => responses_to_chat_completions(&mapped_b).unwrap_or(mapped_b),
                            BridgeMode::Anthropic => responses_to_anthropic_messages(&mapped_b).unwrap_or(mapped_b),
                            BridgeMode::Gemini => crate::wire::gemini::from_responses(&mapped_b, &sent_model).unwrap_or(mapped_b),
                            BridgeMode::None => mapped_b,
                        };
                        continue;
                    }

                    if matches!(status_u16, 401 | 403) {
                        let active_keys = entry
                            .keys
                            .iter()
                            .map(|k| k.trim())
                            .filter(|k| !k.is_empty() && !bad_keys.contains(*k))
                            .count();
                        if cfg_snap.key_rotation_enabled && active_keys > 1 {
                            bad_keys.insert(slot.key.clone());
                            if let Ok(mut m) = slot.meta.lock() {
                                m.cooldown_until = now_secs()
                                    + cfg_snap.key_failure_cooldown_seconds as f64;
                            }
                            provider_failed = true;
                            attempt += 1;
                            trace_line(&format!(
                                "CREDENTIAL_FAIL  | pid={:<11} | HTTP {} | rotating credential",
                                cand_pid, status_u16
                            ));
                            continue;
                        }
                        provider_failed = true;
                        break;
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
                        let active_keys = entry
                            .keys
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
                        if cfg_snap.key_rotation_enabled && active_keys > 1 {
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
                    if matches!(status_u16, 500 | 502 | 503 | 504 | 520 | 522 | 524) {
                        provider_failed = true;
                        if attempt < max_retries {
                            tokio::time::sleep(safe_secs((0.8 * (attempt as f64 + 1.0)).min(5.0)))
                                .await;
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
                        tokio::time::sleep(safe_secs((attempt as f64 + 1.0).min(5.0))).await;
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
mod tests {
    use super::*;

    fn bearer(headers: &HeaderMap) -> Option<String> {
        headers
            .get(reqwest::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    }

    #[test]
    fn an_oauth_credential_is_sent_as_a_bearer_on_every_protocol() {
        // Responses and Chat Completions.
        let oauth = build_upstream_headers(&HeaderMap::new(), "oauth:access-token");
        assert_eq!(bearer(&oauth).as_deref(), Some("Bearer access-token"));

        // Gemini keeps the bearer and drops its own key header; an API key does the opposite.
        let mut gemini = oauth.clone();
        apply_gemini_headers(&mut gemini, "oauth:access-token");
        assert_eq!(bearer(&gemini).as_deref(), Some("Bearer access-token"));
        assert!(gemini.get("x-goog-api-key").is_none());

        // Anthropic's `x-api-key` is for API keys only.
        let mut anthropic = HeaderMap::new();
        apply_anthropic_compat_headers(&mut anthropic, "Bearer:access-token", "messages", "https://relay.example.com", "m");
        assert_eq!(bearer(&anthropic).as_deref(), Some("Bearer access-token"));
        assert!(anthropic.get("x-api-key").is_none());
    }

    #[test]
    fn an_api_key_goes_in_each_protocols_own_header() {
        let mut gemini = build_upstream_headers(&HeaderMap::new(), "api-key");
        apply_gemini_headers(&mut gemini, "api-key");
        assert_eq!(gemini.get("x-goog-api-key").and_then(|v| v.to_str().ok()), Some("api-key"));
        assert!(gemini.get(reqwest::header::AUTHORIZATION).is_none());

        let mut anthropic = HeaderMap::new();
        apply_anthropic_compat_headers(&mut anthropic, "api-key", "messages", "https://relay.example.com", "m");
        assert_eq!(anthropic.get("x-api-key").and_then(|v| v.to_str().ok()), Some("api-key"));
        assert!(anthropic.get(reqwest::header::AUTHORIZATION).is_none());
    }
}
