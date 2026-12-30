//! What is left at each provider: money, or the quota of a plan.
//!
//! The Providers page asks for this while it is open. Providers with an official address
//! for it are asked right away. For a relay Exo has to try a few addresses, and signed-in
//! accounts belong to the user, so careful mode waits until the user pressed the button once.

mod read;
#[cfg(test)]
mod tests;

use crate::auth_import::{ANTHROPIC, CODEX};
use crate::config::{normalize_base_url, ProviderEntry, ProxyConfig};
use crate::proxy::{apply_provider_headers, last_any_ua, AppState};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::StreamExt;
use read::{Amount, Ask, Auth, Found};
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION, USER_AGENT};
use reqwest::Url;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

const ASK_TIMEOUT: Duration = Duration::from_secs(8);
/// How long an answer is good for, and how long a provider that shares nothing is left alone.
const FRESH_SECS: i64 = 15 * 60;
const NOT_SHARED_SECS: i64 = 24 * 60 * 60;
const AT_ONCE: usize = 3;
const MAX_ANSWER: usize = 256 * 1024;
/// Below these the page warns.
const LOW_USD: f64 = 1.0;
const LOW_CNY: f64 = 7.0;
const LOW_PERCENT: f64 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Ok,
    NoKey,
    NotShared,
    Refused,
    Unreachable,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub ok: bool,
    pub status: Status,
    /// Short enough for the provider list.
    pub display: String,
    /// Why there is nothing, or why the figures are old.
    pub detail: String,
    pub low: bool,
    /// When these figures were read, in seconds since 1970.
    pub checked_at: i64,
    #[serde(flatten)]
    pub found: Found,
}

struct Kept {
    /// The address and key this belongs to. Editing either makes it worthless.
    mark: u64,
    tried_at: i64,
    report: Report,
}

#[derive(Default)]
pub struct Store {
    kept: Mutex<HashMap<String, Kept>>,
    busy: AtomicBool,
}

impl Store {
    pub(crate) fn forget(&self, pid: &str) {
        self.lock().remove(pid);
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Kept>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn due(&self, pid: &str, entry: &ProviderEntry, now: i64) -> bool {
        self.lock()
            .get(pid)
            .filter(|k| k.mark == mark(entry))
            .is_none_or(|k| {
                let rest = if k.report.status == Status::NotShared {
                    NOT_SHARED_SECS
                } else {
                    FRESH_SECS
                };
                now - k.tried_at >= rest
            })
    }

    /// Keeps the last figures when a provider can't be reached for a while.
    fn put(&self, pid: &str, entry: &ProviderEntry, report: Report) -> Report {
        let (mark, tried_at, mut kept) = (mark(entry), report.checked_at, self.lock());
        let old = kept
            .get(pid)
            .filter(|k| k.mark == mark && k.report.ok)
            .map(|k| k.report.clone());
        let report = match old {
            Some(old) if report.status == Status::Unreachable => Report {
                ok: false,
                status: report.status,
                detail: report.detail,
                ..old
            },
            _ => report,
        };
        kept.insert(
            pid.into(),
            Kept {
                mark,
                tried_at,
                report: report.clone(),
            },
        );
        report
    }
}

fn mark(entry: &ProviderEntry) -> u64 {
    let mut h = DefaultHasher::new();
    (&entry.base_url, key(entry), &entry.extra_headers).hash(&mut h);
    h.finish()
}

fn key(entry: &ProviderEntry) -> Option<&str> {
    entry.keys.iter().map(|k| k.trim()).find(|k| !k.is_empty())
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn nothing(status: Status, detail: &str) -> Report {
    Report {
        ok: false,
        status,
        display: String::new(),
        detail: detail.into(),
        low: false,
        checked_at: now(),
        found: Found::default(),
    }
}

fn report(found: Found) -> Report {
    Report {
        ok: true,
        status: Status::Ok,
        display: display(&found),
        detail: String::new(),
        low: low(&found),
        checked_at: now(),
        found,
    }
}

fn money(a: &Amount) -> String {
    let sign = if a.left < 0.0 { "-" } else { "" };
    let left = a.left.abs();
    match a.currency.as_str() {
        "USD" => format!("{sign}${left:.2}"),
        "CNY" => format!("{sign}¥{left:.2}"),
        other => format!("{sign}{left:.2} {other}"),
    }
}

/// A plan stops at its fullest part, so that is the one to show.
fn display(found: &Found) -> String {
    match found.windows.iter().map(|w| w.left).reduce(f64::min) {
        Some(left) => format!("{left:.0}% left"),
        None => found
            .amounts
            .iter()
            .map(money)
            .collect::<Vec<_>>()
            .join(" + "),
    }
}

fn low(found: &Found) -> bool {
    if !found.windows.is_empty() {
        return found.windows.iter().any(|w| w.left <= LOW_PERCENT);
    }
    found.amounts.iter().all(|a| match a.currency.as_str() {
        "USD" => a.left < LOW_USD,
        "CNY" => a.left < LOW_CNY,
        _ => a.left <= 0.0,
    })
}

/// Hosts from Exo's own list that have no such address. Trying a relay's addresses
/// there would only be noise. Programs on this PC may be relays.
fn shares_nothing(base_url: &str) -> bool {
    static HOSTS: OnceLock<Vec<String>> = OnceLock::new();
    let host = |url: &str| Url::parse(url).ok()?.host_str().map(str::to_owned);
    let hosts = HOSTS.get_or_init(|| {
        let presets: Value =
            serde_json::from_str(include_str!("../../ui/presets.json")).unwrap_or_default();
        let list = presets
            .as_array()
            .or_else(|| presets["presets"].as_array())
            .cloned()
            .unwrap_or_default();
        list.iter()
            .filter_map(|p| host(p["base_url"].as_str()?))
            .filter(|h| h != "localhost" && h != "127.0.0.1")
            .collect()
    });
    host(base_url).is_some_and(|h| hosts.contains(&h))
}

enum Answer {
    Found(Found),
    Unknown,
    Refused,
    Down,
}

/// Never let a reflected credential or arbitrary upstream message become a
/// quota label in the dashboard or a plugin report. Window names are local.
fn checked_labels(mut found: Found, sent: &HeaderMap) -> Found {
    let reflected = |label: &str| {
        sent.iter().any(|(name, value)| {
            if name == USER_AGENT {
                return false;
            }
            value.to_str().is_ok_and(|value| {
                let value = value.strip_prefix("Bearer ").unwrap_or(value);
                !value.is_empty() && (label == value || (value.len() >= 4 && label.contains(value)))
            })
        })
    };
    found.plan = found.plan.filter(|name| {
        name.len() <= 64
            && !reflected(name)
            && !name.to_ascii_lowercase().starts_with("bearer ")
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || " -_+.()".contains(c))
    });
    for amount in &mut found.amounts {
        let unit = &amount.currency;
        if reflected(unit) || unit.len() > 12 || !unit.chars().all(char::is_alphabetic) {
            amount.currency = "units".into();
        }
    }
    found
}

async fn answer(client: &reqwest::Client, ask: &Ask, headers: HeaderMap) -> Answer {
    let sent = client
        .get(&ask.url)
        .headers(headers.clone())
        .timeout(ASK_TIMEOUT)
        .send()
        .await;
    let Ok(mut resp) = sent else {
        return Answer::Down;
    };
    match resp.status().as_u16() {
        200..=299 => {}
        401 | 403 => return Answer::Refused,
        429 | 500..=599 => return Answer::Down,
        _ => return Answer::Unknown,
    }
    let mut body = Vec::new();
    loop {
        match resp.chunk().await {
            Ok(Some(part)) if body.len() + part.len() <= MAX_ANSWER => {
                body.extend_from_slice(&part)
            }
            Ok(Some(_)) => return Answer::Unknown,
            Ok(None) => break,
            Err(_) => return Answer::Down,
        }
    }
    serde_json::from_slice(&body)
        .ok()
        .and_then(|v| (ask.read)(&v))
        .map_or(Answer::Unknown, |found| {
            Answer::Found(checked_labels(found, &headers))
        })
}

/// Asks one address after the other until one tells what is left.
async fn ask_all(
    client: &reqwest::Client,
    asks: &[Ask],
    known: bool,
    headers: impl Fn(&Ask) -> HeaderMap,
) -> Report {
    let mut refused = false;
    for ask in asks {
        match answer(client, ask, headers(ask)).await {
            Answer::Found(found) => return report(found),
            Answer::Unknown => {}
            Answer::Refused => refused = true,
            // Someone who is down or busy shouldn't get more questions.
            Answer::Down => {
                return nothing(
                    Status::Unreachable,
                    "The provider didn't answer. Exo tries again later.",
                )
            }
        }
    }
    if refused && known {
        return nothing(
            Status::Refused,
            "The provider doesn't let this key see what is left.",
        );
    }
    nothing(
        Status::NotShared,
        "This provider doesn't share what is left. Its website may show it.",
    )
}

fn key_headers(entry: &ProviderEntry, key: &str, ask: &Ask) -> HeaderMap {
    let mut headers = HeaderMap::new();
    if let Ok(agent) = HeaderValue::from_str(&last_any_ua()) {
        headers.insert(USER_AGENT, agent);
    }
    // The user's own headers can hold secrets, so they stay with the address they were made for.
    let base = normalize_base_url(&entry.base_url);
    let origin = |url: &str| Url::parse(url).ok().map(|u| u.origin());
    if !origin(&base).is_some_and(|o| Some(o) == origin(&ask.url)) {
        return headers;
    }
    apply_provider_headers(&mut headers, entry, &base);
    let value = if ask.auth == Auth::Plain {
        key.to_owned()
    } else {
        format!("Bearer {key}")
    };
    if let Ok(mut value) = HeaderValue::from_str(&value) {
        value.set_sensitive(true);
        headers.insert(AUTHORIZATION, value);
    }
    headers
}

/// A quota action may request one account by its one-based import position.
/// Do not export the slot, account ID, response body or authorization headers.
pub async fn plugin_quota(
    state: &AppState,
    cfg: &ProxyConfig,
    input: &Value,
) -> Result<Value, String> {
    let pid = input
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let asks = match pid {
        CODEX => read::chatgpt(),
        ANTHROPIC => read::claude(),
        _ => return Err("Choose a Codex or Anthropic session provider.".into()),
    };
    let account = input
        .get("account")
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
        .filter(|&n| n > 0)
        .ok_or("Select an imported account number, starting at 1.")?;
    let slots = cfg
        .providers
        .get(pid)
        .and_then(|e| cfg.sessions.slots(pid, e))
        .unwrap_or_default();
    let slot = slots
        .get(account - 1)
        .ok_or("Import the selected OAuth account first.")?;
    if input["dryRun"] == true {
        return Ok(json!({"provider":pid,"account":account,"dryRun":true}));
    }
    let report = ask_all(&state.session_client, &asks, true, |_| {
        let mut headers = HeaderMap::new();
        cfg.sessions.authorize(pid, slot, &mut headers);
        headers
    })
    .await;
    Ok(
        json!({"provider":pid,"account":account,"status":report.status,"checked_at":report.checked_at,
        "windows":report.found.windows,"amounts":report.found.amounts,"plan":report.found.plan,"low":report.low}),
    )
}

/// `by_hand`: the user pressed the button, now or before, so Exo tries every provider.
async fn check(state: &AppState, pid: &str, entry: &ProviderEntry, by_hand: bool) -> Report {
    let cfg = state.config_snapshot();
    if let Some(slots) = cfg.sessions.slots(pid, entry) {
        let asks = match pid {
            CODEX => read::chatgpt(),
            ANTHROPIC => read::claude(),
            _ => Vec::new(),
        };
        return ask_all(&state.session_client, &asks, true, |_| {
            let mut headers = HeaderMap::new();
            if let Some(slot) = slots.first() {
                cfg.sessions.authorize(pid, slot, &mut headers);
            }
            headers
        })
        .await;
    }
    let Some(key) = key(entry) else {
        return nothing(Status::NoKey, "Add an API key first.");
    };
    let base = normalize_base_url(&entry.base_url);
    if base.is_empty() {
        return nothing(
            Status::NotShared,
            "Check the provider address before requesting its balance.",
        );
    }
    let (asks, known) = match read::known(&base) {
        Some(asks) => (asks, true),
        None if !by_hand && shares_nothing(&base) => (Vec::new(), false),
        None => (read::relay(&base), false),
    };
    ask_all(&state.client, &asks, known, |ask| {
        key_headers(entry, key, ask)
    })
    .await
}

/// Whether Exo may ask this provider by itself.
fn may_ask(cfg: &ProxyConfig, pid: &str, entry: &ProviderEntry) -> bool {
    if cfg.balance_providers.contains(pid) {
        return true;
    }
    if key(entry).is_none() || cfg.sessions.slots(pid, entry).is_some() {
        return false;
    }
    let base = normalize_base_url(&entry.base_url);
    !entry.stealth_mode || read::known(&base).is_some() || shares_nothing(&base)
}

/// Asks the providers whose figures are old, a few at a time, one round at once.
fn refresh(state: &Arc<AppState>) {
    struct Done(Arc<AppState>);
    impl Drop for Done {
        fn drop(&mut self) {
            self.0.balances.busy.store(false, Ordering::Release);
        }
    }
    let (cfg, now) = (state.config_snapshot(), now());
    let due: Vec<(String, ProviderEntry)> = cfg
        .providers
        .iter()
        .filter(|(pid, entry)| may_ask(&cfg, pid, entry) && state.balances.due(pid, entry, now))
        .map(|(pid, entry)| (pid.clone(), entry.clone()))
        .collect();
    if due.is_empty() || state.balances.busy.swap(true, Ordering::AcqRel) {
        return;
    }
    let done = Done(state.clone());
    tokio::spawn(async move {
        let state = &done.0;
        futures_util::stream::iter(due)
            .for_each_concurrent(AT_ONCE, |(pid, entry)| async move {
                let current = state.config_snapshot();
                if !current.show_balances
                    || !may_ask(&current, &pid, &entry)
                    || !current
                        .providers
                        .get(&pid)
                        .is_some_and(|p| mark(p) == mark(&entry))
                {
                    return;
                }
                let pressed = current.balance_providers.contains(&pid);
                let report = check(state, &pid, &entry, pressed).await;
                state.balances.put(&pid, &entry, report);
            })
            .await;
    });
}

/// What Exo knows now. Old figures are read again in the background.
pub async fn list(State(state): State<Arc<AppState>>) -> Json<Value> {
    let cfg = state.config_snapshot();
    if cfg.show_balances {
        refresh(&state);
    }
    let mut kept = state.balances.lock();
    kept.retain(|pid, k| {
        cfg.providers
            .get(pid)
            .is_some_and(|entry| mark(entry) == k.mark)
    });
    let items: HashMap<&String, &Report> = kept.iter().map(|(pid, k)| (pid, &k.report)).collect();
    Json(
        json!({ "ok": true, "checking": state.balances.busy.load(Ordering::Acquire), "items": items }),
    )
}

pub async fn one(State(state): State<Arc<AppState>>, Path(pid): Path<String>) -> Response {
    let Some(entry) = state.config_snapshot().providers.get(&pid).cloned() else {
        return (
            StatusCode::NOT_FOUND,
            Json(nothing(Status::NoKey, "This provider is gone.")),
        )
            .into_response();
    };
    let report = check(&state, &pid, &entry, true).await;
    if report.ok && !may_ask(&state.config_snapshot(), &pid, &entry) {
        if let Err(message) = state.persist_config(|cfg| {
            if !cfg
                .providers
                .get(&pid)
                .is_some_and(|p| mark(p) == mark(&entry))
            {
                return Err("The provider changed while checking its balance.".to_string());
            }
            cfg.balance_providers.insert(pid.clone());
            Ok(())
        }) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok":false,"message":message})),
            )
                .into_response();
        }
    }
    Json(state.balances.put(&pid, &entry, report)).into_response()
}
