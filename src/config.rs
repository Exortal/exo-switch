use chrono::Local;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::{self, SyncSender};
use std::sync::OnceLock;

pub const HOST: &str = "127.0.0.1";
pub const PORT: u16 = 8791;
const MAX_TRACE_BYTES: u64 = 2 * 1024 * 1024; // 2 MB auto-rotation cap

pub fn local_host() -> String {
    std::env::var("EXO_SWITCH_HOST")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| HOST.to_string())
}

pub fn local_port() -> u16 {
    std::env::var("EXO_SWITCH_PORT")
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or(PORT)
}

pub fn local_proxy_token() -> String {
    std::env::var("EXO_PROXY_KEY")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "exo-local-key".to_string())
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
    format!("http://{}:{}", local_host(), local_port())
}

pub fn home_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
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
    home_dir().join(".codex").join("config.toml")
}

pub fn codex_backup_path() -> PathBuf {
    data_dir().join("codex_config.backup.toml")
}

pub fn opencode_config_path() -> PathBuf {
    home_dir()
        .join(".config")
        .join("opencode")
        .join("opencode.json")
}

pub fn claude_settings_path() -> PathBuf {
    home_dir().join(".claude").join("settings.json")
}

pub fn gemini_env_path() -> PathBuf {
    home_dir().join(".gemini").join(".env")
}

pub fn deepseek_config_path() -> PathBuf {
    home_dir().join(".deepseek").join("config.json")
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
    /// "auto" (default), "responses", or "chat_completions"
    #[serde(default = "default_protocol")]
    pub protocol: String,
    /// Optional mirror base URLs for multi-mirror speedtest
    #[serde(default)]
    pub mirror_urls: Vec<String>,
    /// Notes about this provider, shipped ahead of the harness's own AGENTS.md
    /// on every request it serves.
    #[serde(default)]
    pub agents_md: String,
    /// The same, per model, keyed by model id.
    #[serde(default)]
    pub model_agents_md: BTreeMap<String, String>,
    /// The path `base_url` ends in. `/v1` unless a provider says otherwise; a
    /// blank keeps the base URL exactly as typed.
    #[serde(default = "default_url_suffix")]
    pub url_suffix: String,
}

/// What a base URL ends in unless a provider says otherwise.
pub const DEFAULT_URL_SUFFIX: &str = "/v1";

fn default_url_suffix() -> String {
    DEFAULT_URL_SUFFIX.to_string()
}

impl ProviderEntry {
    /// The suffix this provider's base URL is expected to end in. `/v1` unless
    /// one was set (the serde default covers configs that predate the field),
    /// and nothing at all once it was blanked out.
    pub fn url_suffix(&self) -> &str {
        self.url_suffix.trim().trim_end_matches('/')
    }

    /// The base URL every request to this provider starts from.
    pub fn resolved_base_url(&self) -> String {
        normalize_base_url_with(&self.base_url, self.url_suffix())
    }

    /// The same for one of its mirrors, which share the primary's suffix.
    pub fn resolved_mirror_url(&self, mirror: &str) -> String {
        normalize_base_url_with(mirror, self.url_suffix())
    }

    /// The first credential that is not blank, as it is saved. What goes to a
    /// place that takes one value, such as a harness's environment.
    pub fn primary_credential(&self) -> &str {
        self.keys
            .iter()
            .map(|k| k.trim())
            .find(|k| !k.is_empty())
            .unwrap_or("")
    }
}

/// A provider's credentials are a list of API keys, OAuth access tokens, or
/// both. A token carries a marker, `oauth:<token>`, `oauth://<token>` or
/// `bearer:<token>`, so that one list can hold the two kinds and rotate
/// through them together.
pub fn credential_is_oauth(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower.starts_with("oauth:") || lower.starts_with("bearer:") || lower.starts_with("oauth://")
}

/// What is actually sent for a saved credential: the key or the token, with
/// the marker (and anything else written in front of it) taken off.
pub fn credential_token(raw: &str) -> &str {
    let trimmed = raw.trim();
    for prefix in ["oauth://", "oauth:", "bearer:", "apikey:", "api-key:"] {
        if let Some(head) = trimmed.get(..prefix.len()) {
            if trimmed.len() > prefix.len() && head.eq_ignore_ascii_case(prefix) {
                return trimmed[prefix.len()..].trim();
            }
        }
    }
    trimmed
}

fn default_accent() -> String {
    "#E86A33".to_string()
}

fn default_protocol() -> String {
    "auto".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyConfig {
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
    #[serde(default = "default_max_retries")]
    pub max_retries: usize,
    #[serde(default = "default_wire_via_proxy")]
    pub wire_via_proxy: bool,
    #[serde(default = "default_restart_app")]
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
    /// Rotate to another credential after an authentication or rate-limit
    /// failure when a provider has more than one credential.
    #[serde(default = "default_true")]
    pub key_rotation_enabled: bool,
    /// How long a credential that returned 401/403 stays out of rotation.
    #[serde(default = "default_key_failure_cooldown")]
    pub key_failure_cooldown_seconds: u64,
    /// Optional outbound secret/API-key redaction before sending prompts to third-party relays.
    #[serde(default)]
    pub privacy_filter_enabled: bool,
    /// Optional GitHub repository slug ("owner/repo") for in-app release update checks.
    #[serde(default)]
    pub update_repo: String,
    /// Tell the user when a Luna model is blocked.
    #[serde(default = "default_true")]
    pub notify_luna: bool,
    /// Show notices on top of other windows.
    #[serde(default = "default_true")]
    pub exa_overlay: bool,
    #[serde(default)]
    pub auto_check: crate::notices::AutoCheck,
    #[serde(default)]
    pub providers: HashMap<String, ProviderEntry>,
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
    0
}
fn default_max_retries() -> usize {
    10
}
fn default_wire_via_proxy() -> bool {
    true
}
fn default_restart_app() -> bool {
    true
}
fn default_circuit_threshold() -> u32 {
    3
}
fn default_circuit_cooldown() -> u64 {
    90
}
fn default_key_failure_cooldown() -> u64 {
    900
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            initialized: false,
            onboarding_seen: false,
            default_provider: "omniai".to_string(),
            cooldown_seconds: default_cooldown(),
            turn_limit_max: default_turn_limit_max(),
            turn_limit_keep_recent: default_turn_limit_keep(),
            max_retries: default_max_retries(),
            wire_via_proxy: true,
            restart_codex_on_switch: true,
            auto_failover: true,
            strict_model_failover: true,
            failover_queue: Vec::new(),
            circuit_failure_threshold: default_circuit_threshold(),
            circuit_cooldown_seconds: default_circuit_cooldown(),
            key_rotation_enabled: true,
            key_failure_cooldown_seconds: default_key_failure_cooldown(),
            privacy_filter_enabled: false,
            update_repo: String::new(),
            notify_luna: true,
            exa_overlay: true,
            auto_check: Default::default(),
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

/// Makes `url` absolute and ends it in `suffix`: the provider's own. A blank
/// suffix leaves the path alone, so a base URL off `/v1` stays where it is.
pub fn normalize_base_url_with(url: &str, suffix: &str) -> String {
    let mut u = url.trim().trim_end_matches('/').to_string();
    if u.is_empty() {
        return String::new();
    }
    let low = u.to_lowercase();
    if !low.starts_with("http://") && !low.starts_with("https://") {
        u = format!("https://{}", u);
    }
    let suffix = clean_url_suffix(suffix).unwrap_or_default();
    if !suffix.is_empty() && !u.to_lowercase().ends_with(&suffix.to_lowercase()) {
        u.push_str(&suffix);
    }
    u
}

/// A suffix as stored: trimmed, starting with a slash, never ending in one.
/// Blank is valid and means "append nothing".
pub fn clean_url_suffix(raw: &str) -> Result<String, String> {
    let mut s = raw.trim().trim_end_matches('/').to_string();
    if s.is_empty() {
        return Ok(String::new());
    }
    if !s.starts_with('/') {
        s.insert(0, '/');
    }
    let bad = s.len() > 64
        || s.chars().any(|c| c.is_whitespace() || c.is_control())
        || s.contains("://")
        || s.contains('?')
        || s.contains('#');
    if bad {
        return Err("The URL suffix is a path such as /v1 or /plan/v3, or blank.".to_string());
    }
    Ok(s)
}

pub fn extract_host(url: &str) -> String {
    let stripped = url
        .trim()
        .strip_prefix("https://")
        .or_else(|| url.trim().strip_prefix("http://"))
        .unwrap_or(url.trim());
    let host_port = stripped.split('/').next().unwrap_or("");
    let host = host_port.split(':').next().unwrap_or("");
    host.to_lowercase()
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

pub fn load_config() -> ProxyConfig {
    let _ = fs::create_dir_all(data_dir());
    let path = config_path();
    let mut cfg = if path.exists() {
        match fs::read_to_string(&path) {
            Ok(raw) => {
                let clean = raw.trim_start_matches('\u{feff}');
                serde_json::from_str::<ProxyConfig>(clean).unwrap_or_default()
            }
            Err(_) => ProxyConfig::default(),
        }
    } else {
        ProxyConfig::default()
    };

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
    let tmp = path.with_extension("exo.tmp");
    fs::write(&tmp, content).map_err(|e| format!("write temp file failed: {}", e))?;
    for attempt in 0..3 {
        match fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(_) if attempt < 2 => {
                std::thread::sleep(std::time::Duration::from_millis(15 * (attempt + 1) as u64));
            }
            Err(e) => {
                // Fallback direct overwrite if Windows holds a short rename lock
                let res = fs::write(path, content);
                let _ = fs::remove_file(&tmp);
                return res.map_err(|e2| format!("replace file failed: {} / {}", e, e2));
            }
        }
    }
    Ok(())
}

pub fn save_config(cfg: &ProxyConfig) -> Result<(), String> {
    let path = config_path();
    let body =
        serde_json::to_string_pretty(cfg).map_err(|e| format!("serialize config failed: {}", e))?;
    atomic_write_file(&path, format!("{}\n", body).as_bytes())
}

pub fn get_user_env_var(name: &str) -> String {
    if name.trim().is_empty() {
        return String::new();
    }
    if let Ok(v) = std::env::var(name) {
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
            if let Ok(val) = hkcu.get_value::<String, _>(name) {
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
    if name.trim().is_empty() {
        return;
    }
    let clean = value.trim();
    std::env::set_var(name, clean);
    #[cfg(windows)]
    {
        use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};
        use winreg::RegKey;
        if let Ok(hkcu) =
            RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags("Environment", KEY_SET_VALUE)
        {
            let _ = hkcu.set_value(name, &clean);
        }
    }
}

pub fn delete_user_env_var(name: &str) {
    if name.trim().is_empty() {
        return;
    }
    std::env::remove_var(name);
    #[cfg(windows)]
    {
        use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};
        use winreg::RegKey;
        if let Ok(hkcu) =
            RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags("Environment", KEY_SET_VALUE)
        {
            let _ = hkcu.delete_value(name);
        }
    }
}

pub fn is_auto_start_enabled() -> bool {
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
    false
}

pub fn set_auto_start(enabled: bool) -> Result<(), String> {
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
    #[cfg(not(windows))]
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
        if let Some(e) = cfg.providers.get(ep) {
            return Some((
                ep.to_string(),
                e,
                resolve_provider_display_name(ep, Some(e)),
            ));
        }
        for (k, e) in &cfg.providers {
            if k.eq_ignore_ascii_case(ep) {
                return Some((k.clone(), e, resolve_provider_display_name(k, Some(e))));
            }
        }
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
        if !e.keys.is_empty() && !e.base_url.trim().is_empty() {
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
    use serde_json::json;

    fn entry(fields: serde_json::Value) -> ProviderEntry {
        serde_json::from_value(fields).unwrap()
    }

    #[test]
    fn a_credential_is_a_key_or_a_marked_token() {
        for raw in ["oauth://access-token", "oauth:access-token", "OAuth:access-token", "bearer:access-token"] {
            assert_eq!(credential_token(raw), "access-token", "{raw}");
            assert!(credential_is_oauth(raw), "{raw}");
        }
        for raw in ["api-key", "apikey:api-key", "  api-key  "] {
            assert_eq!(credential_token(raw), "api-key", "{raw}");
            assert!(!credential_is_oauth(raw), "{raw}");
        }
        // A marker on its own is not a credential, and is left as typed.
        assert_eq!(credential_token("oauth:"), "oauth:");
    }

    #[test]
    fn the_primary_credential_is_the_first_one_that_is_not_blank() {
        let none = entry(json!({ "name": "n", "base_url": "https://relay.example.com" }));
        assert_eq!(none.primary_credential(), "");

        let several = entry(json!({
            "name": "n", "base_url": "https://relay.example.com",
            "keys": ["  ", "oauth:access-token", "api-key"]
        }));
        assert_eq!(several.primary_credential(), "oauth:access-token");
        assert_eq!(credential_token(several.primary_credential()), "access-token");
    }

    #[test]
    fn base_urls_end_in_the_provider_suffix() {
        // The default: what providers have always had done to them.
        assert_eq!(
            normalize_base_url_with("https://relay.example.com", "/v1"),
            "https://relay.example.com/v1"
        );
        assert_eq!(
            normalize_base_url_with("https://relay.example.com/api/v1/", "/v1"),
            "https://relay.example.com/api/v1"
        );
        assert_eq!(
            normalize_base_url_with("relay.example.com/v1/", "/v1"),
            "https://relay.example.com/v1"
        );

        // Another suffix is ensured the same way.
        assert_eq!(
            normalize_base_url_with("https://relay.example.com", "/plan/v3"),
            "https://relay.example.com/plan/v3"
        );
        assert_eq!(
            normalize_base_url_with("https://relay.example.com/plan/v3", "/plan/v3/"),
            "https://relay.example.com/plan/v3"
        );

        // Blank: the URL is used exactly as typed.
        assert_eq!(
            normalize_base_url_with("https://relay.example.com/plan/v3", ""),
            "https://relay.example.com/plan/v3"
        );
        assert_eq!(
            normalize_base_url_with("https://relay.example.com", "  "),
            "https://relay.example.com"
        );
        assert_eq!(normalize_base_url_with("  ", "/v1"), "");
    }

    #[test]
    fn a_missing_suffix_is_the_default_and_a_blank_one_is_not() {
        // A config written before the field existed.
        let old = entry(json!({ "name": "A", "base_url": "https://a.example.com" }));
        assert_eq!((old.url_suffix.as_str(), old.url_suffix()), ("/v1", "/v1"));
        assert_eq!(old.resolved_base_url(), "https://a.example.com/v1");

        // Blanked out on purpose: nothing is ever appended.
        let blank = entry(json!({
            "name": "B",
            "base_url": "https://b.example.com/plan/v3",
            "url_suffix": ""
        }));
        assert_eq!(blank.url_suffix(), "");
        assert_eq!(blank.resolved_base_url(), "https://b.example.com/plan/v3");
        assert_eq!(
            blank.resolved_mirror_url("https://m.example.com/plan/v3/"),
            "https://m.example.com/plan/v3"
        );

        // Mirrors share the primary's suffix.
        let custom = entry(
            json!({ "name": "C", "base_url": "https://c.example.com/paas/v4", "url_suffix": "/v4" }),
        );
        assert_eq!(
            custom.resolved_mirror_url("https://m.example.com/paas"),
            "https://m.example.com/paas/v4"
        );
    }

    #[test]
    fn suffixes_are_cleaned_or_rejected() {
        assert_eq!(clean_url_suffix(" v1/ ").unwrap(), "/v1");
        assert_eq!(clean_url_suffix("/plan/v3").unwrap(), "/plan/v3");
        assert_eq!(clean_url_suffix("///").unwrap(), "");
        for bad in [
            "/two words",
            "/v1?x=1",
            "/v1#f",
            "https://x.example.com",
            "/a\nb",
        ] {
            assert!(clean_url_suffix(bad).is_err(), "{bad:?}");
        }
        assert!(clean_url_suffix(&format!("/{}", "a".repeat(80))).is_err());
    }
}
