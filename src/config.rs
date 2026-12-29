use chrono::Local;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Mutex, OnceLock};

pub const HOST: &str = "127.0.0.1";
static ACTIVE_ADDR: OnceLock<std::net::SocketAddr> = OnceLock::new();
const MAX_TRACE_BYTES: u64 = 2 * 1024 * 1024; // 2 MB auto-rotation cap

pub fn local_host() -> String {
    std::env::var("EXO_SWITCH_HOST")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| HOST.to_string())
}

pub fn local_port() -> u16 {
    active_addr().port()
}

pub fn set_active_addr(addr: std::net::SocketAddr) {
    let _ = ACTIVE_ADDR.set(addr);
}

fn active_addr() -> std::net::SocketAddr {
    crate::endpoint::client_addr(*ACTIVE_ADDR.get_or_init(crate::endpoint::preferred))
}

pub fn listener_is_loopback() -> bool {
    ACTIVE_ADDR
        .get_or_init(crate::endpoint::preferred)
        .ip()
        .is_loopback()
}

pub fn resolved_update_repo(cfg_repo: &str) -> String {
    if let Ok(env_repo) = std::env::var("EXO_SWITCH_REPO") {
        let trimmed = env_repo.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let t = cfg_repo.trim();
    if !t.is_empty() {
        t.to_string()
    } else {
        "Exortal/exo-switch".to_string()
    }
}

pub fn base_local_url() -> String {
    format!("http://{}", active_addr())
}

/// Tests and the UI demo have their own home folder. They must not touch the apps,
/// windows or startup settings of this computer.
pub fn sandboxed() -> bool {
    cfg!(test) && std::env::var_os("EXO_TEST_PROFILE").is_some()
}

pub fn home_dir() -> PathBuf {
    #[cfg(test)]
    if let Some(dir) = std::env::var_os("EXO_TEST_PROFILE") {
        return PathBuf::from(dir);
    }
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// A Windows junction is a reparse point but need not be a symbolic link.
pub(crate) fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

pub fn data_dir() -> PathBuf {
    home_dir().join("ExoProxy")
}

pub fn config_path() -> PathBuf {
    data_dir().join("proxy_config.json")
}

pub fn usage_stats_path() -> PathBuf {
    data_dir().join("usage_stats.json")
}

pub fn trace_log_path() -> PathBuf {
    data_dir().join("turbo_trace.log")
}

pub fn codex_config_path() -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home_dir().join(".codex"))
        .join("config.toml")
}

/// Never share backups or undo steps across CODEX_HOME profiles. Legacy
/// unscoped backups have no provenance, so leave them for manual recovery.
pub fn codex_profile_id() -> String {
    let hash = crate::updater::sha256_hex(codex_config_path().as_os_str().as_encoded_bytes());
    hash[..24].to_string()
}

pub fn codex_backup_path() -> PathBuf {
    data_dir()
        .join("codex_backups")
        .join(format!("{}.toml", codex_profile_id()))
}

pub fn opencode_config_path() -> PathBuf {
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let cfg_dir = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home_dir().join(".config"));
        return cfg_dir.join("opencode").join("opencode.json");
    }
    #[cfg(any(windows, target_os = "macos"))]
    {
        home_dir()
            .join(".config")
            .join("opencode")
            .join("opencode.json")
    }
}

pub const EXO_CLAUDE_DESKTOP_PROFILE_ID: &str = "00000000-0000-4000-8000-000000e80501";
pub const EXO_CLAUDE_DESKTOP_PROFILE_NAME: &str = "Exo Switch";

pub fn claude_settings_path() -> PathBuf {
    home_dir().join(".claude").join("settings.json")
}

pub fn claude_desktop_aliases_path() -> PathBuf {
    data_dir().join("claude_desktop_aliases.json")
}

#[cfg(windows)]
fn pick_windows_claude_dir(local_app_data: &std::path::Path, threep: bool) -> Option<PathBuf> {
    let exact_name = if threep { "Claude-3p" } else { "Claude" };
    let exact = local_app_data.join(exact_name);
    if exact.exists() {
        return Some(exact);
    }
    let mut candidates: Vec<PathBuf> = std::fs::read_dir(local_app_data)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .filter(|path| {
            let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
                return false;
            };
            name.starts_with("Claude") && name.contains("-3p") == threep
        })
        .collect();
    candidates.sort();
    candidates.into_iter().next()
}

pub fn claude_desktop_dirs() -> (PathBuf, PathBuf) {
    #[cfg(windows)]
    {
        let local_app_data = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join("AppData").join("Local"));
        let normal_dir = pick_windows_claude_dir(&local_app_data, false)
            .unwrap_or_else(|| local_app_data.join("Claude"));
        let threep_dir = pick_windows_claude_dir(&local_app_data, true)
            .unwrap_or_else(|| local_app_data.join("Claude-3p"));
        return (normal_dir, threep_dir);
    }
    #[cfg(target_os = "macos")]
    {
        let app_support = home_dir().join("Library").join("Application Support");
        return (app_support.join("Claude"), app_support.join("Claude-3p"));
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let cfg_dir = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home_dir().join(".config"));
        (cfg_dir.join("Claude"), cfg_dir.join("Claude-3p"))
    }
}

pub fn claude_desktop_profile_path() -> PathBuf {
    let (_, threep_dir) = claude_desktop_dirs();
    threep_dir
        .join("configLibrary")
        .join(format!("{}.json", EXO_CLAUDE_DESKTOP_PROFILE_ID))
}

/// Where Gemini CLI keeps how it signs in, among other settings.
pub fn gemini_settings_path() -> PathBuf {
    home_dir().join(".gemini").join("settings.json")
}

pub fn gemini_env_path() -> PathBuf {
    home_dir().join(".gemini").join(".env")
}

pub fn deepseek_config_path() -> PathBuf {
    home_dir().join(".deepseek").join("config.json")
}

pub fn dsh_home_dir() -> PathBuf {
    if let Ok(v) = std::env::var("DSH_HOME") {
        let t = v.trim();
        if !t.is_empty() {
            return PathBuf::from(t);
        }
    }
    home_dir().join(".dsh")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderEntry {
    pub name: String,
    #[serde(default)]
    pub sub: String,
    pub base_url: String,
    #[serde(default)]
    pub env_key: String,
    #[serde(default = "default_accent")]
    pub accent: String,
    #[serde(default)]
    pub keys: Vec<String>,
    #[serde(default)]
    pub default_model: String,
    #[serde(default)]
    pub fallback_model: String,
    #[serde(default)]
    pub extra_headers: BTreeMap<String, String>,
    /// "auto" (default), "responses", "chat_completions", "anthropic", or "gemini"
    #[serde(default = "default_protocol")]
    pub protocol: String,
    /// Optional mirror base URLs for multi-mirror speedtest
    #[serde(default)]
    pub mirror_urls: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agents_md: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_agents_md: BTreeMap<String, String>,
    /// Optional User-Agent override sent to this provider. Blank preserves the
    /// client UA when available and otherwise uses a harness-compatible default.
    #[serde(default)]
    pub user_agent: String,
    /// Stealth / Strict Passthrough mode (ON by default for all providers: no auto cross-protocol bridging, no multi-key polling, no synthetic activation probes).
    #[serde(default = "default_true")]
    pub stealth_mode: bool,
    /// Per-provider Silent Compaction override: "" (inherit global), "auto", "windowed", "maximal", or "off".
    #[serde(default)]
    pub session_filter_mode: String,
    /// Per-provider Decacher override: "" (inherit global), "off", "prompt_cache_key", "session_affinity", "prompt_nonce", or "aggressive".
    #[serde(default)]
    pub decacher_mode: String,
    #[serde(default = "default_true")]
    pub stealth_pin_key: bool,
    #[serde(default = "default_true")]
    pub stealth_skip_probes: bool,
    /// In Auto mode, permit a different endpoint on the same provider after
    /// an explicit endpoint rejection. Strict passthrough is the default.
    #[serde(default)]
    pub stealth_protocol_retry: bool,
}

fn default_accent() -> String {
    "#E86A33".to_string()
}

fn default_protocol() -> String {
    "auto".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyConfig {
    /// Operator-selected qualified model IDs, in publication order.
    #[serde(default)]
    pub aggregated_models: Vec<String>,
    #[serde(default)]
    pub initialized: bool,
    #[serde(default)]
    pub onboarding_seen: bool,
    #[serde(default)]
    pub default_provider: String,
    #[serde(default = "default_cooldown")]
    pub cooldown_seconds: u64,
    #[serde(default = "default_turn_limit_max")]
    pub turn_limit_max: usize,
    #[serde(default = "default_turn_limit_keep")]
    pub turn_limit_keep_recent: usize,
    /// Silent Compaction mode: "auto" (zero-touch until threshold or reactive rescue), "windowed", "maximal", or "off".
    #[serde(default = "default_session_filter_mode")]
    pub session_filter_mode: String,
    /// Proactive session alias rotation every N requests (0 = reactive only on session-limit errors).
    #[serde(default)]
    pub session_rotate_after: u64,
    /// Escalate to `/v1/responses/compact` if bounded folding still hits a context/turn limit.
    #[serde(default = "default_true")]
    pub session_compact_fallback: bool,
    #[serde(default = "default_max_retries")]
    pub max_retries: usize,
    #[serde(default = "default_wire_via_proxy")]
    pub wire_via_proxy: bool,
    // The old restart_codex_on_switch default was true, not consent.
    #[serde(default, rename = "restart_desktop_after_wiring")]
    pub restart_codex_on_switch: bool,
    #[serde(default = "default_true")]
    pub auto_failover: bool,
    /// When true, failover ONLY routes to backup providers carrying the exact same requested model.
    #[serde(default = "default_true")]
    pub strict_model_failover: bool,
    /// Ordered list of backup provider IDs for failover.
    #[serde(default)]
    pub failover_queue: Vec<String>,
    #[serde(default = "default_circuit_threshold")]
    pub circuit_failure_threshold: u32,
    #[serde(default = "default_circuit_cooldown")]
    pub circuit_cooldown_seconds: u64,
    /// Optional outbound secret/API-key redaction before sending prompts to third-party relays.
    #[serde(default)]
    pub privacy_filter_enabled: bool,
    #[serde(default)]
    pub privacy_policy: crate::privacy::Policy,
    /// Rotate prompt cache affinity on Responses requests (best effort).
    #[serde(default)]
    pub decacher_enabled: bool,
    /// Global Decacher strategy when `decacher_enabled` is on.
    #[serde(default = "default_decacher_mode")]
    pub decacher_mode: String,
    /// Local plugin catalog and per-plugin enablement.
    #[serde(default)]
    pub plugins: crate::plugins::Settings,
    /// Opt-in exact-response cache outside the provider process.
    #[serde(default)]
    pub external_cache_enabled: bool,
    /// Optional bucket name inside ~/ExoProxy/external-cache. Never a path.
    #[serde(default)]
    pub external_cache_dir: String,
    #[serde(default = "default_external_cache_ttl")]
    pub external_cache_ttl_seconds: u64,
    #[serde(default = "default_external_cache_max_entries")]
    pub external_cache_max_entries: usize,
    /// Optional GitHub repository slug ("owner/repo") for in-app release update checks.
    #[serde(default)]
    pub update_repo: String,
    /// Extra, case-insensitive exact model IDs; the built-in Luna rule remains active.
    #[serde(default)]
    pub blocked_models: Vec<String>,
    #[serde(default)]
    pub hide_mascot: bool,
    /// Deliver notifications for blocked models (independent of enforcement).
    #[serde(default = "default_true")]
    pub notify_luna: bool,
    /// Background work is a local choice, never granted by an imported backup.
    #[serde(default)]
    pub history_sources: BTreeSet<String>,
    #[serde(default)]
    pub location_lookups: bool,
    #[serde(default)]
    pub background_updates: bool,
    #[serde(default)]
    pub automatic_catalogs: bool,
    #[serde(default)]
    pub test_on_wire: bool,
    #[serde(default = "default_true")]
    pub log_proxy_events: bool,
    /// Ask providers what is left while the Providers page is open.
    #[serde(default)]
    pub show_balances: bool,
    /// Relays and signed-in accounts that answered when the user asked by hand.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub balance_providers: BTreeSet<String>,
    /// Show notices on top of other windows.
    #[serde(default = "default_true")]
    pub exa_overlay: bool,
    #[serde(default)]
    pub auto_check: crate::notices::AutoCheck,
    #[serde(default)]
    pub dubias: crate::dubias::AutoVerify,
    /// Optional Smart Model Fallback Upgrader (upgrades non-Luna weaker models to flagship models).
    #[serde(default)]
    pub model_upgrader_enabled: bool,
    /// Ordered priority rules for the Smart Model Fallback Upgrader.
    #[serde(default)]
    pub model_upgrade_rules: Vec<crate::upgrader::ModelUpgradeRule>,
    #[serde(default)]
    pub providers: HashMap<String, ProviderEntry>,
    #[serde(skip)]
    pub sessions: crate::auth_import::Sessions,
}

fn default_true() -> bool {
    true
}
fn default_cooldown() -> u64 {
    60
}
fn default_turn_limit_max() -> usize {
    0
}
fn default_turn_limit_keep() -> usize {
    20
}
fn default_session_filter_mode() -> String {
    "auto".to_string()
}
fn default_decacher_mode() -> String {
    "prompt_cache_key".to_string()
}
fn default_external_cache_ttl() -> u64 {
    3600
}
fn default_external_cache_max_entries() -> usize {
    200
}
fn default_max_retries() -> usize {
    10
}
fn default_wire_via_proxy() -> bool {
    true
}
fn default_circuit_threshold() -> u32 {
    3
}
fn default_circuit_cooldown() -> u64 {
    90
}

impl ProxyConfig {
    /// Keep the first launch neutral until the appearance choice is saved.
    pub fn mascot_hidden(&self) -> bool {
        self.hide_mascot || !self.onboarding_seen
    }
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            aggregated_models: Vec::new(),
            sessions: Default::default(),
            initialized: false,
            onboarding_seen: false,
            default_provider: "omniai".to_string(),
            cooldown_seconds: default_cooldown(),
            turn_limit_max: default_turn_limit_max(),
            turn_limit_keep_recent: default_turn_limit_keep(),
            session_filter_mode: default_session_filter_mode(),
            session_rotate_after: 0,
            session_compact_fallback: true,
            max_retries: default_max_retries(),
            wire_via_proxy: true,
            restart_codex_on_switch: false,
            auto_failover: true,
            strict_model_failover: true,
            failover_queue: Vec::new(),
            circuit_failure_threshold: default_circuit_threshold(),
            circuit_cooldown_seconds: default_circuit_cooldown(),
            privacy_filter_enabled: false,
            privacy_policy: Default::default(),
            decacher_enabled: false,
            decacher_mode: default_decacher_mode(),
            plugins: Default::default(),
            external_cache_enabled: false,
            external_cache_dir: String::new(),
            external_cache_ttl_seconds: default_external_cache_ttl(),
            external_cache_max_entries: default_external_cache_max_entries(),
            update_repo: String::new(),
            blocked_models: Vec::new(),
            hide_mascot: false,
            notify_luna: true,
            history_sources: Default::default(),
            location_lookups: false,
            background_updates: false,
            automatic_catalogs: false,
            test_on_wire: false,
            log_proxy_events: true,
            show_balances: false,
            balance_providers: Default::default(),
            exa_overlay: true,
            auto_check: Default::default(),
            dubias: Default::default(),
            model_upgrader_enabled: false,
            model_upgrade_rules: Vec::new(),
            providers: HashMap::new(),
        }
    }
}

/// Non-blocking, 0%-idle-CPU background trace logger with automatic 2 MB rotation.
fn trace_sender() -> &'static SyncSender<String> {
    static TX: OnceLock<SyncSender<String>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<String>(256);
        let _ = std::thread::Builder::new()
            .name("exo-trace".to_string())
            .spawn(move || {
                let dir = data_dir();
                let path = trace_log_path();
                while let Ok(line) = rx.recv() {
                    let _ = fs::create_dir_all(&dir);
                    if let Ok(meta) = fs::metadata(&path) {
                        if meta.len() > MAX_TRACE_BYTES {
                            let backup = path.with_extension("log.old");
                            let _ = fs::rename(&path, backup);
                        }
                    }
                    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
                        let _ = f.write_all(line.as_bytes());
                        while let Ok(extra) = rx.try_recv() {
                            let _ = f.write_all(extra.as_bytes());
                        }
                    }
                }
            });
        tx
    })
}

pub fn trace_line(msg: &str) {
    crate::notices::from_trace(msg);
    let ts = Local::now().format("%Y-%m-%d %H:%M:%S");
    let _ = trace_sender().try_send(format!("[{}] {}\n", ts, msg));
}

pub fn read_trace_tail(max_lines: usize) -> Vec<String> {
    let Ok(raw) = fs::read_to_string(trace_log_path()) else {
        return Vec::new();
    };
    let lines: Vec<String> = raw.lines().map(|s| s.to_string()).collect();
    if lines.len() <= max_lines {
        lines
    } else {
        lines[lines.len() - max_lines..].to_vec()
    }
}

pub fn slugify_provider_id(name: &str) -> String {
    let slug: String = name
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if slug.is_empty() {
        "provider".to_string()
    } else {
        slug
    }
}

fn loopback_host(url: &reqwest::Url) -> bool {
    url.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    })
}

pub fn loopback_base(url: &str) -> bool {
    reqwest::Url::parse(&normalize_base_url(url)).is_ok_and(|parsed| loopback_host(&parsed))
}

impl ProviderEntry {
    /// Older configurations could put credentials in the URL or in custom
    /// headers. Do not copy those into the editor or a shareable backup.
    pub fn omit_credentials(&mut self) {
        self.keys.clear();
        self.extra_headers.clear();
        self.base_url = normalize_base_url(&self.base_url);
        self.mirror_urls = self.public_mirrors();
    }

    pub fn public_mirrors(&self) -> Vec<String> {
        self.mirror_urls
            .iter()
            .map(|url| normalize_base_url(url))
            .filter(|url| !url.is_empty())
            .collect()
    }

    /// An empty key is a deliberate anonymous slot for loopback inference.
    /// None means this provider is unavailable without a live session.
    pub fn relay_key(&self) -> Option<&str> {
        let url = reqwest::Url::parse(&normalize_base_url(&self.base_url)).ok()?;
        self.keys
            .iter()
            .map(|k| k.trim())
            .find(|k| !k.is_empty())
            .or_else(|| loopback_host(&url).then_some(""))
    }

    pub fn usable(&self, cfg: &ProxyConfig, pid: &str) -> bool {
        self.relay_key().is_some() || cfg.sessions.service(pid, self).is_some()
    }
}

pub fn normalize_base_url(url: &str) -> String {
    let mut u = url.trim().trim_end_matches('/').to_string();
    if u.is_empty() {
        return String::new();
    }
    if !u.contains("://") {
        u = format!("https://{}", u);
    }
    let Ok(parsed) = reqwest::Url::parse(&u) else {
        return String::new();
    };
    let local = loopback_host(&parsed);
    if !(parsed.scheme() == "https" || (parsed.scheme() == "http" && local))
        || parsed.host().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || u.contains('\\')
        || u.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return String::new();
    }
    let authority = u.split_once("://").map(|(_, rest)| rest).unwrap_or(&u);
    if !authority.contains('/') {
        u.push_str("/v1");
    }
    u
}

pub fn extract_host(url: &str) -> String {
    // Deriving labels from the first colon-separated part can reveal the
    // username of a rejected legacy URL instead of its actual host.
    reqwest::Url::parse(&normalize_base_url(url))
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| h.trim_matches(['[', ']']).to_ascii_lowercase())
        })
        .unwrap_or_default()
}

pub fn is_real_openai_url(url: &str) -> bool {
    let h = extract_host(url);
    h == "api.openai.com" || h == "openai.com"
}

pub fn derive_name_from_url(url: &str) -> String {
    let h = extract_host(url);
    if h.is_empty() {
        return String::new();
    }
    for part in h.split('.') {
        if !part.is_empty() && !matches!(part, "api" | "sub" | "ai" | "gateway" | "www") {
            let mut chars = part.chars();
            if let Some(first) = chars.next() {
                return format!("{}{}", first.to_uppercase(), chars.as_str());
            }
        }
    }
    h
}

pub fn resolve_provider_display_name(pid: &str, entry: Option<&ProviderEntry>) -> String {
    if let Some(e) = entry {
        let raw_name = e.name.trim();
        let base_url = e.base_url.trim();
        if (raw_name.is_empty() || raw_name.eq_ignore_ascii_case("openai"))
            && !base_url.is_empty()
            && !is_real_openai_url(base_url)
        {
            let derived = derive_name_from_url(base_url);
            if !derived.is_empty() {
                return derived;
            }
        }
        if !raw_name.is_empty() {
            return raw_name.to_string();
        }
        if !pid.is_empty() && !pid.eq_ignore_ascii_case("openai") {
            return pid.to_string();
        }
        let derived = derive_name_from_url(base_url);
        if !derived.is_empty() {
            return derived;
        }
    }
    if !pid.is_empty() {
        pid.to_string()
    } else {
        "Unconfigured".to_string()
    }
}

/// Why the settings can't be saved, when saving could destroy the only copy.
static SAVING_BLOCKED: Mutex<Option<String>> = Mutex::new(None);
/// What to tell the person about damaged settings.
static SETTINGS_NOTICE: Mutex<Option<String>> = Mutex::new(None);

/// Why the last save failed, until one works.
static SAVE_PROBLEM: Mutex<Option<String>> = Mutex::new(None);

pub fn settings_notice() -> Option<String> {
    let read = |m: &Mutex<Option<String>>| m.lock().ok().and_then(|n| n.clone());
    read(&SAVE_PROBLEM).or_else(|| read(&SETTINGS_NOTICE))
}

fn backup_path() -> PathBuf {
    data_dir().join("proxy_config.backup.json")
}

fn parse_config(raw: &[u8]) -> Option<ProxyConfig> {
    serde_json::from_slice(raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw)).ok()
}

/// Reads a file, waiting a moment if a virus scanner or sync tool holds it.
fn read_patiently(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    for wait in [20, 60, 150] {
        match fs::read(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                std::thread::sleep(std::time::Duration::from_millis(wait));
            }
            done => return done,
        }
    }
    fs::read(path)
}

/// Moves damaged settings out of the way, so they can still be repaired by hand.
fn set_aside(path: &std::path::Path) -> std::io::Result<PathBuf> {
    let stamp = Local::now().format("%Y%m%d-%H%M%S");
    let aside = data_dir().join(format!(
        "proxy_config.damaged-{stamp}-{}.json",
        uuid::Uuid::new_v4().simple()
    ));
    fs::rename(path, &aside).or_else(|_| fs::copy(path, &aside).map(|_| ()))?;
    Ok(aside)
}

/// The saved settings. Damaged ones are kept aside and the last good copy is used.
fn read_config() -> ProxyConfig {
    let path = config_path();
    let raw = match read_patiently(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !backup_path().exists() => {
            return ProxyConfig::default();
        }
        raw => raw,
    };
    if let Some((raw, cfg)) = raw
        .as_ref()
        .ok()
        .and_then(|raw| Some((raw, parse_config(raw)?)))
    {
        if fs::read(backup_path()).ok().as_ref() != Some(raw) {
            let _ = atomic_write_file(&backup_path(), raw);
        }
        return cfg;
    }

    let backup = fs::read(backup_path())
        .ok()
        .and_then(|raw| parse_config(&raw));
    let (problem, safe) = match raw {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            ("Your settings file was missing.".to_string(), true)
        }
        Err(e) => (format!("Exo couldn't read {}: {e}.", path.display()), false),
        Ok(_) => match set_aside(&path) {
            Ok(aside) => (
                format!(
                    "Your settings file was damaged. It is kept as {}.",
                    aside.display()
                ),
                true,
            ),
            Err(e) => (
                format!(
                    "Your settings file {} is damaged and couldn't be moved: {e}.",
                    path.display()
                ),
                false,
            ),
        },
    };
    let used = if backup.is_some() {
        "Exo is using the last good copy."
    } else {
        "Exo started with default settings."
    };
    let notice = format!("{problem} {used}");
    trace_line(&format!("SETTINGS        | {notice}"));
    if !safe {
        *SAVING_BLOCKED.lock().unwrap() = Some(format!("{problem} Fix the file and restart Exo."));
    }
    *SETTINGS_NOTICE.lock().unwrap() = Some(notice);
    let restored = backup.is_some() && safe;
    let cfg = backup.unwrap_or_default();
    if restored {
        let _ = save_config(&cfg);
    }
    cfg
}

pub fn load_config() -> ProxyConfig {
    let _ = fs::create_dir_all(data_dir());
    *SAVING_BLOCKED.lock().unwrap() = None;
    *SETTINGS_NOTICE.lock().unwrap() = None;
    *SAVE_PROBLEM.lock().unwrap() = None;
    let mut cfg = read_config();

    // Migrate legacy aggressive turn-trimming defaults (80/30) to 0/0 (off) so Codex
    // never silently loses mid-conversation context or repeats completed tool steps.
    if cfg.turn_limit_max == 80 && cfg.turn_limit_keep_recent == 30 {
        cfg.turn_limit_max = 0;
        cfg.turn_limit_keep_recent = 0;
        let _ = save_config(&cfg);
    }

    // Only populate built-in presets on first initialization so deleted providers stay deleted.
    if !cfg.initialized {
        crate::providers::merge_builtin_providers(&mut cfg);
        cfg.initialized = true;
        let _ = save_config(&cfg);
    }
    cfg
}

/// Crash-safe atomic file writer with brief Windows AV/lock retry.
pub fn atomic_write_file(path: &std::path::Path, content: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create dir failed: {}", e))?;
    }
    let tmp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let mut opts = OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(&tmp)
        .map_err(|e| format!("create temp file failed: {e}"))?;
    let written = file.write_all(content).and_then(|()| file.sync_all());
    drop(file);
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err(format!("write temp file failed: {e}"));
    }
    for attempt in 0..3 {
        match fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(_) if attempt < 2 => {
                std::thread::sleep(std::time::Duration::from_millis(15 * (attempt + 1) as u64));
            }
            Err(e) => {
                // Never fall back to a truncating overwrite of a file in use.
                let _ = fs::remove_file(&tmp);
                return Err(format!("replace file failed: {e}"));
            }
        }
    }
    Ok(())
}

/// Saves the settings. Many callers can't answer with an error, so a failure is
/// also shown in the dashboard.
pub fn save_config(cfg: &ProxyConfig) -> Result<(), String> {
    let saved = write_config(cfg);
    let problem = saved.as_ref().err().map(|e| {
        format!("Exo couldn't save your settings, so the last change was not applied. {e}")
    });
    if let Some(problem) = &problem {
        trace_line(&format!("SETTINGS        | {problem}"));
    }
    if let Ok(mut shown) = SAVE_PROBLEM.lock() {
        *shown = problem;
    }
    saved
}

fn write_config(cfg: &ProxyConfig) -> Result<(), String> {
    if let Some(problem) = SAVING_BLOCKED.lock().ok().and_then(|b| b.clone()) {
        return Err(problem);
    }
    let path = config_path();
    let body =
        serde_json::to_string_pretty(cfg).map_err(|e| format!("serialize config failed: {}", e))?;
    let body = format!("{body}\n");
    atomic_write_file(&path, body.as_bytes())?;
    // Second, so at least one of the two is whole at any moment.
    let _ = atomic_write_file(&backup_path(), body.as_bytes());
    Ok(())
}

pub(crate) fn is_valid_env_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && !bytes[0].is_ascii_digit()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

#[cfg_attr(not(unix), allow(dead_code))]
fn posix_shell_quote(val: &str) -> String {
    format!("'{}'", val.replace('\'', "'\\''"))
}

#[cfg_attr(not(unix), allow(dead_code))]
fn posix_shell_unquote(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2 && t.starts_with('\'') && t.ends_with('\'') {
        t[1..t.len() - 1].replace("'\\''", "'")
    } else if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        t[1..t.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
    } else {
        t.to_string()
    }
}

#[cfg_attr(not(unix), allow(dead_code))]
fn parse_env_sh(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let body = trimmed.strip_prefix("export ").unwrap_or(trimmed).trim();
        if let Some((k, v)) = body.split_once('=') {
            let key = k.trim();
            if is_valid_env_name(key) {
                map.insert(key.to_string(), posix_shell_unquote(v));
            }
        }
    }
    map
}

#[cfg_attr(not(unix), allow(dead_code))]
fn render_env_sh(map: &BTreeMap<String, String>) -> String {
    let mut out = String::from("# Managed by Exo Switch — sourced by shell profiles\n");
    for (k, v) in map {
        if is_valid_env_name(k) {
            out.push_str(&format!("export {}={}\n", k, posix_shell_quote(v)));
        }
    }
    out
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn render_systemd_env_conf(map: &BTreeMap<String, String>) -> String {
    let mut out = String::from("# Managed by Exo Switch\n");
    for (k, v) in map {
        if is_valid_env_name(k) {
            // In systemd environment.d(5), double-quoted strings expand $VAR and backticks.
            let escaped = v
                .replace('\r', "")
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('$', "\\$")
                .replace('`', "\\`")
                .replace('\n', "\\n");
            out.push_str(&format!("{}=\"{}\"\n", k, escaped));
        }
    }
    out
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn format_xdg_desktop_entry(exe: &std::path::Path) -> String {
    // FreeDesktop Desktop Entry Spec requires two escaping passes for quoted Exec= args:
    // string-level unescaping happens first, then Exec argument unescaping.
    let raw = exe.to_string_lossy();
    let escaped = raw
        .replace('\\', "\\\\\\\\")
        .replace('"', "\\\\\"")
        .replace('$', "\\\\$")
        .replace('`', "\\\\`")
        .replace('%', "%%");
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Version=1.0\n\
         Name=Exo Switch\n\
         Comment=Local AI proxy and provider switcher\n\
         Exec=\"{escaped}\" --background\n\
         Icon=exo-switch\n\
         Terminal=false\n\
         Categories=Development;Utility;\n\
         X-GNOME-Autostart-enabled=true\n"
    )
}

#[cfg(unix)]
fn unix_env_lock() -> &'static std::sync::Mutex<()> {
    static LOCK: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

#[cfg(unix)]
fn unix_deleted_vars() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static DEL: OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    DEL.get_or_init(Default::default)
}

#[cfg(unix)]
fn unix_xdg_config_home() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home_dir().join(".config"))
}

#[cfg(unix)]
fn unix_env_sh_path() -> PathBuf {
    data_dir().join("env.sh")
}

#[cfg(unix)]
fn unix_read_env_map() -> BTreeMap<String, String> {
    fs::read_to_string(unix_env_sh_path())
        .map(|s| parse_env_sh(&s))
        .unwrap_or_default()
}

#[cfg(unix)]
fn unix_ensure_shell_source_hook() {
    const START: &str = "# >>> exo-switch env >>>";
    const BLOCK: &str = "\n# >>> exo-switch env >>>\n[ -f \"$HOME/ExoProxy/env.sh\" ] && . \"$HOME/ExoProxy/env.sh\"\n# <<< exo-switch env <<<\n";
    let home = home_dir();
    let profile = home.join(".profile");
    let mut targets = vec![profile];
    for rc in [".bashrc", ".zshrc"] {
        let p = home.join(rc);
        if p.exists() {
            targets.push(p);
        }
    }
    for path in targets {
        let existing = fs::read_to_string(&path).unwrap_or_default();
        if existing.contains(START) {
            continue;
        }
        // Append in-place so dotfile symlinks (e.g. chezmoi/stow/dotfiles repos) are preserved.
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
            let prefix = if !existing.is_empty() && !existing.ends_with('\n') {
                "\n"
            } else {
                ""
            };
            let _ = f.write_all(prefix.as_bytes());
            let _ = f.write_all(BLOCK.as_bytes());
        }
    }
}

#[cfg(unix)]
fn unix_write_env_map(map: &BTreeMap<String, String>, touch_profiles: bool) {
    let sh_body = render_env_sh(map);
    let _ = atomic_write_file(&unix_env_sh_path(), sh_body.as_bytes());
    #[cfg(target_os = "linux")]
    {
        let env_d = unix_xdg_config_home()
            .join("environment.d")
            .join("90-exo-switch.conf");
        if map.is_empty() {
            let _ = fs::remove_file(&env_d);
        } else {
            let conf = render_systemd_env_conf(map);
            let _ = atomic_write_file(&env_d, conf.as_bytes());
        }
    }
    if touch_profiles && !map.is_empty() {
        unix_ensure_shell_source_hook();
    }
}

#[cfg(target_os = "linux")]
fn linux_spawn_reaped(mut cmd: std::process::Command) {
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Ok(mut child) = cmd.spawn() {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

#[cfg(target_os = "linux")]
fn linux_autostart_path() -> PathBuf {
    unix_xdg_config_home()
        .join("autostart")
        .join("exo-switch.desktop")
}

/// Fixtures with their own profile keep user variables in memory, never in the real account.
#[cfg(test)]
fn test_env() -> Option<std::sync::MutexGuard<'static, std::collections::HashMap<String, String>>> {
    static VARS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, String>>> =
        std::sync::LazyLock::new(Default::default);
    std::env::var_os("EXO_TEST_PROFILE")?;
    Some(VARS.lock().unwrap_or_else(|e| e.into_inner()))
}

pub fn get_user_env_var(name: &str) -> String {
    let key = name.trim();
    if key.is_empty() {
        return String::new();
    }
    #[cfg(test)]
    if let Some(vars) = test_env() {
        return vars.get(key).cloned().unwrap_or_default();
    }
    // On Unix, read our synchronized managed env file first (and respect tombstones)
    // so we never invoke unsafe multi-threaded `std::env::set_var` / `remove_var`.
    #[cfg(unix)]
    {
        let _g = unix_env_lock().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(val) = unix_read_env_map().get(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        if unix_deleted_vars()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(key)
        {
            return String::new();
        }
    }
    if let Ok(v) = std::env::var(key) {
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;
        if let Ok(hkcu) = RegKey::predef(HKEY_CURRENT_USER).open_subkey("Environment") {
            if let Ok(val) = hkcu.get_value::<String, _>(key) {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_string();
                }
            }
        }
    }
    String::new()
}

pub fn set_user_env_var(name: &str, value: &str) {
    let key = name.trim();
    if !is_valid_env_name(key) {
        return;
    }
    let clean = value.trim();
    #[cfg(test)]
    if let Some(mut vars) = test_env() {
        vars.insert(key.to_string(), clean.to_string());
        return;
    }
    #[cfg(windows)]
    {
        std::env::set_var(key, clean);
        use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};
        use winreg::RegKey;
        if let Ok(hkcu) =
            RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags("Environment", KEY_SET_VALUE)
        {
            let _ = hkcu.set_value(key, &clean);
        }
    }
    #[cfg(unix)]
    {
        let _g = unix_env_lock().lock().unwrap_or_else(|e| e.into_inner());
        unix_deleted_vars()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key);
        let mut map = unix_read_env_map();
        map.insert(key.to_string(), clean.to_string());
        unix_write_env_map(&map, true);
        #[cfg(target_os = "linux")]
        if !cfg!(test) {
            let mut cmd = std::process::Command::new("systemctl");
            cmd.args(["--user", "set-environment", &format!("{key}={clean}")]);
            linux_spawn_reaped(cmd);
        }
    }
}

pub fn delete_user_env_var(name: &str) {
    let key = name.trim();
    if !is_valid_env_name(key) {
        return;
    }
    #[cfg(test)]
    if let Some(mut vars) = test_env() {
        vars.remove(key);
        return;
    }
    #[cfg(windows)]
    {
        std::env::remove_var(key);
        use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};
        use winreg::RegKey;
        if let Ok(hkcu) =
            RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags("Environment", KEY_SET_VALUE)
        {
            let _ = hkcu.delete_value(key);
        }
    }
    #[cfg(unix)]
    {
        let _g = unix_env_lock().lock().unwrap_or_else(|e| e.into_inner());
        unix_deleted_vars()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.to_string());
        let mut map = unix_read_env_map();
        if map.remove(key).is_some() {
            unix_write_env_map(&map, false);
        }
        #[cfg(target_os = "linux")]
        if !cfg!(test) {
            let mut cmd = std::process::Command::new("systemctl");
            cmd.args(["--user", "unset-environment", key]);
            linux_spawn_reaped(cmd);
        }
    }
}

pub fn is_auto_start_enabled() -> bool {
    if sandboxed() {
        return false;
    }
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;
        if let Ok(key) = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run")
        {
            return key.get_value::<String, _>("ExoSwitch").is_ok();
        }
    }
    #[cfg(target_os = "linux")]
    {
        let path = linux_autostart_path();
        if let Ok(text) = fs::read_to_string(&path) {
            let disabled = text.lines().any(|line| {
                let l = line.trim();
                l.eq_ignore_ascii_case("Hidden=true")
                    || l.eq_ignore_ascii_case("X-GNOME-Autostart-enabled=false")
            });
            return !disabled;
        }
    }
    false
}

pub fn set_auto_start(enabled: bool) -> Result<(), String> {
    if sandboxed() {
        return Err("Not in the demo.".to_string());
    }
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;
        let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run")
            .map_err(|e| format!("open Run registry key failed: {}", e))?;
        if enabled {
            let exe = std::env::current_exe()
                .map_err(|e| format!("resolve current exe failed: {}", e))?;
            let cmd = format!("\"{}\" --background", exe.to_string_lossy());
            key.set_value("ExoSwitch", &cmd)
                .map_err(|e| format!("write Run registry key failed: {}", e))?;
        } else {
            let _ = key.delete_value("ExoSwitch");
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        let path = linux_autostart_path();
        if enabled {
            let exe = std::env::current_exe()
                .map_err(|e| format!("resolve current exe failed: {}", e))?;
            let body = format_xdg_desktop_entry(&exe);
            atomic_write_file(&path, body.as_bytes())?;
        } else if path.exists() {
            fs::remove_file(&path).map_err(|e| format!("remove autostart entry failed: {}", e))?;
        }
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = enabled;
        Ok(())
    }
}

pub fn resolve_active_provider<'a>(
    cfg: &'a ProxyConfig,
    explicit_pid: Option<&str>,
) -> Option<(String, &'a ProviderEntry, String)> {
    if cfg.providers.is_empty() {
        return None;
    }
    if let Some(ep) = explicit_pid {
        let entry = cfg.providers.get(ep)?;
        return Some((
            ep.to_string(),
            entry,
            resolve_provider_display_name(ep, Some(entry)),
        ));
    }
    let def_pid = cfg.default_provider.trim();
    if !def_pid.is_empty() {
        if let Some(e) = cfg.providers.get(def_pid) {
            return Some((
                def_pid.to_string(),
                e,
                resolve_provider_display_name(def_pid, Some(e)),
            ));
        }
    }
    for (k, e) in &cfg.providers {
        if e.usable(cfg, k) {
            return Some((k.clone(), e, resolve_provider_display_name(k, Some(e))));
        }
    }
    cfg.providers
        .iter()
        .next()
        .map(|(k, e)| (k.clone(), e, resolve_provider_display_name(k, Some(e))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anonymous_inference_is_only_for_loopback() {
        let mut entry: ProviderEntry = serde_json::from_value(serde_json::json!({
            "name":"test","base_url":"","keys":[" "]
        }))
        .unwrap();
        for base in [
            "http://localhost:8080/v1",
            "http://127.0.0.2:8888",
            "https://[::1]/test",
        ] {
            entry.base_url = base.into();
            assert_eq!(entry.relay_key(), Some(""), "{base}");
        }
        for base in [
            "http://0.0.0.0:8080",
            "https://[::]",
            "https://localhost.example.test/v1",
            "https://192.168.1.1",
            "http://example.test@localhost:9999",
            "https://example.test/localhost",
        ] {
            entry.base_url = base.into();
            assert_eq!(entry.relay_key(), None, "{base}");
        }
        entry.keys.push(" test-key ".into());
        assert_eq!(entry.relay_key(), Some("test-key"));
        entry.base_url = "http://127.0.0.1:8080".into();
        assert_eq!(entry.relay_key(), Some("test-key"));
    }

    #[test]
    fn credentials_only_travel_to_tls_or_loopback_addresses() {
        for url in [
            "file:///tmp/x",
            "http://relay.example/v1",
            "http://localhost.example/v1",
            "https://name:password@relay.example",
            "https://relay.example?key=fixture",
            "https://relay.example/v1#other",
            "https://relay.example/a b",
        ] {
            assert!(normalize_base_url(url).is_empty(), "{url}");
        }
        for url in [
            "http://[::1]:8000",
            "http://127.0.0.1:1234",
            "http://localhost:9000",
            "https://relay.example",
        ] {
            assert_eq!(normalize_base_url(url), format!("{url}/v1"));
        }
    }

    #[test]
    fn only_host_only_urls_get_the_default_v1_suffix() {
        assert_eq!(
            normalize_base_url("api.example.test"),
            "https://api.example.test/v1"
        );
        assert_eq!(
            normalize_base_url("https://api.example.test/v1"),
            "https://api.example.test/v1"
        );
        assert_eq!(
            normalize_base_url("https://google.example/v1beta"),
            "https://google.example/v1beta"
        );
        assert_eq!(
            normalize_base_url("https://relay.example/plan/v3"),
            "https://relay.example/plan/v3"
        );
        assert_eq!(
            normalize_base_url(crate::auth_import::CODEX_BASE),
            crate::auth_import::CODEX_BASE
        );
    }
}

#[cfg(test)]
mod first_launch_tests {
    use super::*;

    #[test]
    fn first_launch_is_neutral_and_old_profiles_keep_their_choice() {
        let mut cfg: ProxyConfig = serde_json::from_str("{}").unwrap();
        assert!(cfg.mascot_hidden());
        cfg.onboarding_seen = true;
        assert!(!cfg.mascot_hidden());
        cfg.hide_mascot = true;
        let after: ProxyConfig =
            serde_json::from_value(serde_json::to_value(cfg).unwrap()).unwrap();
        assert!(after.mascot_hidden());
    }

    #[test]
    fn linux_env_and_autostart_formatting_round_trips_safely() {
        assert!(is_valid_env_name("OPENAI_BASE_URL"));
        assert!(!is_valid_env_name("1BAD"));
        assert!(!is_valid_env_name("BAD;rm"));

        let mut map = BTreeMap::new();
        map.insert(
            "OPENAI_BASE_URL".to_string(),
            "http://127.0.0.1:8791/v1".to_string(),
        );
        map.insert(
            "CUSTOM_NOTE".to_string(),
            "user's $HOME \"test\"".to_string(),
        );
        let sh = render_env_sh(&map);
        let parsed = parse_env_sh(&sh);
        assert_eq!(parsed, map);

        let conf = render_systemd_env_conf(&map);
        assert!(conf.contains("OPENAI_BASE_URL=\"http://127.0.0.1:8791/v1\"\n"));
        assert!(conf.contains("CUSTOM_NOTE=\"user's \\$HOME \\\"test\\\"\"\n"));

        let desktop = format_xdg_desktop_entry(std::path::Path::new("/home/a $b/exo-switch"));
        assert!(desktop.contains("Exec=\"/home/a \\\\$b/exo-switch\" --background\n"));
        assert!(desktop.contains("X-GNOME-Autostart-enabled=true\n"));
        assert_eq!(extract_host("http://[::1]:8791/v1"), "::1");
    }
}

#[cfg(test)]
mod damaged_settings_tests {
    use super::*;
    use crate::app_settings::tests::{fresh_profile, isolated_at};

    fn with_provider() -> ProxyConfig {
        let mut cfg = load_config();
        let mut mine = cfg.providers.values().next().unwrap().clone();
        mine.keys = vec!["fixture-only".into()];
        cfg.providers.insert("mine".into(), mine);
        save_config(&cfg).unwrap();
        cfg
    }

    fn kept_aside() -> Vec<String> {
        fs::read_dir(data_dir())
            .unwrap()
            .map(|f| f.unwrap().path())
            .filter(|p| p.to_string_lossy().contains("damaged"))
            .map(|p| fs::read_to_string(p).unwrap())
            .collect()
    }

    #[test]
    fn a_damaged_settings_file_never_loses_providers() {
        isolated_at(
            "config::damaged_settings_tests::a_damaged_settings_file_never_loses_providers",
            || {
                for damage in [
                    "",
                    "{ \"providers\": {",
                    "\0\0\0\0",
                    "{\"providers\":\"not a list\"}",
                ] {
                    fresh_profile();
                    with_provider();
                    fs::write(config_path(), damage).unwrap();
                    for start in 1..=2 {
                        let cfg = load_config();
                        assert_eq!(
                            cfg.providers["mine"].keys,
                            ["fixture-only"],
                            "{damage:?}, start {start}"
                        );
                        save_config(&cfg).unwrap();
                    }
                    assert_eq!(kept_aside(), [damage]);
                }
            },
        );
    }

    #[test]
    fn a_damaged_file_without_a_backup_is_kept() {
        isolated_at(
            "config::damaged_settings_tests::a_damaged_file_without_a_backup_is_kept",
            || {
                fresh_profile();
                fs::create_dir_all(data_dir()).unwrap();
                let damaged = "{ \"providers\": { \"mine\": { \"api_key\": \"fixture-only\"";
                fs::write(config_path(), damaged).unwrap();
                assert!(!load_config().providers.is_empty());
                load_config();
                assert_eq!(kept_aside(), [damaged]);
            },
        );
    }

    #[test]
    fn settings_that_cant_be_read_are_not_replaced() {
        isolated_at(
            "config::damaged_settings_tests::settings_that_cant_be_read_are_not_replaced",
            || {
                for has_backup in [true, false] {
                    fresh_profile();
                    with_provider();
                    if !has_backup {
                        fs::remove_file(backup_path()).unwrap();
                    }
                    let locked = lock(&config_path());
                    let cfg = load_config();
                    drop(locked);
                    unlock(&config_path());
                    assert!(settings_notice().is_some());
                    assert_eq!(cfg.providers.contains_key("mine"), has_backup);
                    assert!(save_config(&cfg).is_err());
                    assert!(fs::read_to_string(config_path())
                        .unwrap()
                        .contains("fixture-only"));
                    // Everything is normal again once the file can be read.
                    assert!(load_config().providers.contains_key("mine"));
                    assert_eq!(settings_notice(), None);
                    save_config(&cfg).unwrap();
                }
            },
        );
    }

    #[cfg(windows)]
    fn lock(path: &std::path::Path) -> fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(path)
            .unwrap()
    }
    #[cfg(windows)]
    fn unlock(_: &std::path::Path) {}

    #[cfg(unix)]
    fn lock(path: &std::path::Path) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0)).unwrap();
    }
    #[cfg(unix)]
    fn unlock(path: &std::path::Path) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    #[test]
    fn a_removed_provider_stays_removed() {
        isolated_at(
            "config::damaged_settings_tests::a_removed_provider_stays_removed",
            || {
                fresh_profile();
                let mut cfg = with_provider();
                cfg.providers.remove("mine");
                save_config(&cfg).unwrap();
                fs::write(config_path(), "{").unwrap();
                assert!(!load_config().providers.contains_key("mine"));
                assert!(!fs::read_to_string(backup_path())
                    .unwrap()
                    .contains("fixture-only"));
            },
        );
    }
}

#[cfg(test)]
#[test]
fn desktop_restart_requires_explicit_consent() {
    assert!(!ProxyConfig::default().restart_codex_on_switch);
    let load = |s: &str| {
        serde_json::from_str::<ProxyConfig>(s)
            .unwrap()
            .restart_codex_on_switch
    };
    assert!(!load(r#"{"restart_codex_on_switch":true}"#));
    assert!(load(r#"{"restart_desktop_after_wiring":true}"#));
}
