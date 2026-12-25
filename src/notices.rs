//! Notices for the user: blocked Luna models, and scheduled checks of chosen providers.
//!
//! Exa, the mascot, shows them on top of other windows (see `overlay`). When she
//! cannot, they show in the open dashboard, or as a Windows notification.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::config::resolve_provider_display_name;
use crate::probe::{probe_one_model, scan_provider_catalog};
use crate::proxy::AppState;

const KEEP: usize = 40;
/// Codex sends Luna requests in bursts; one notice covers this long.
const GROUP_SECS: i64 = 10 * 60;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoCheck {
    pub enabled: bool,
    pub minutes: u64,
    pub providers: Vec<String>,
}

impl Default for AutoCheck {
    fn default() -> Self {
        Self {
            enabled: false,
            minutes: 30,
            providers: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
struct Notice {
    id: i64,
    /// luna, good, bad or news
    mood: &'static str,
    title: String,
    body: String,
    pid: String,
    count: u32,
    #[serde(skip)]
    group: String,
}

fn list() -> &'static Mutex<VecDeque<Notice>> {
    static L: OnceLock<Mutex<VecDeque<Notice>>> = OnceLock::new();
    L.get_or_init(Default::default)
}

static APP: OnceLock<Arc<AppState>> = OnceLock::new();
static CHECKING: AtomicBool = AtomicBool::new(false);

/// Adds to the box. Returns the notice and whether it is new, or only raised
/// the count of a recent one in the same group.
fn store(all: &mut VecDeque<Notice>, mut n: Notice) -> (Notice, bool) {
    if !n.group.is_empty() {
        if let Some(old) = all
            .iter_mut()
            .find(|o| o.group == n.group && n.id - o.id < GROUP_SECS * 1000)
        {
            old.count += 1;
            return (old.clone(), false);
        }
    }
    // Ids are times in milliseconds; keep them unique.
    if let Some(top) = all.front() {
        n.id = n.id.max(top.id + 1);
    }
    all.push_front(n.clone());
    all.truncate(KEEP);
    (n, true)
}

fn push(mood: &'static str, title: String, body: String, pid: &str, group: String) {
    let Some(state) = APP.get() else { return };
    let n = Notice {
        id: chrono::Utc::now().timestamp_millis(),
        mood,
        title,
        body,
        pid: pid.to_string(),
        count: 1,
        group,
    };
    let Ok((n, new)) = list().lock().map(|mut l| store(&mut l, n)) else {
        return;
    };
    let cfg = state.config_snapshot();
    let overlay = cfg.exa_overlay && !cfg.mascot_hidden() && crate::overlay::can_show();
    let tray = {
        let (title, body) = (n.title.clone(), n.body.clone());
        move || crate::tray::notify(&title, &body)
    };
    if new && overlay {
        crate::overlay::show(n.id, state.clone(), tray);
    } else if new && state.events_tx.receiver_count() == 0 {
        tray();
    }
    let mut data = serde_json::to_value(&n).unwrap_or_default();
    data["new"] = json!(new);
    data["overlay"] = json!(overlay);
    state.emit_event("notice", data);
}

/// The window finished something while the user was elsewhere.
pub fn say(good: bool, title: &str, body: &str, pid: &str) {
    let cut = |s: &str, max: usize| s.chars().take(max).collect::<String>();
    push(
        if good { "good" } else { "bad" },
        cut(title, 90),
        cut(body, 300),
        pid,
        String::new(),
    );
}

pub fn snapshot() -> Value {
    let notices: Vec<Notice> = list()
        .lock()
        .map(|l| l.iter().cloned().collect())
        .unwrap_or_default();
    json!({ "ok": true, "notices": notices, "checking": CHECKING.load(Ordering::Relaxed) })
}

fn provider_name(state: &AppState, pid: &str) -> String {
    resolve_provider_display_name(pid, state.config_snapshot().providers.get(pid))
}

// ---------------------------------------------------------------------------
// Blocked Luna models
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq)]
enum Luna<'a> {
    Rerouted {
        pid: &'a str,
        from: &'a str,
        to: &'a str,
    },
    Blocked {
        pid: &'a str,
        model: &'a str,
    },
}

fn parse_luna(line: &str) -> Option<Luna<'_>> {
    let mut cols = line.split('|').map(str::trim);
    let kind = cols.next()?;
    let pid = cols.next()?.strip_prefix("pid=")?.trim();
    let _direction = cols.next()?;
    let last = cols.next()?;
    match kind {
        "LUNA_UPGRADED" => {
            last.split_once(" -> ")
                .map(|(from, to)| Luna::Rerouted { pid, from, to })
        }
        "LUNA_BLOCKED" => last
            .strip_prefix("model=")
            .map(|model| Luna::Blocked { pid, model }),
        _ => None,
    }
}

/// Every Luna decision in the proxy is written to the trace log, so the log
/// line is the one place that sees them all.
pub fn from_trace(line: &str) {
    if !line.starts_with("LUNA_") {
        return;
    }
    let Some(state) = APP.get().filter(|s| s.config_snapshot().notify_luna) else {
        return;
    };
    match parse_luna(line) {
        Some(Luna::Rerouted { pid, from, to }) => {
            let who = match crate::live::current_client().as_str() {
                "codex" => "Codex",
                "claude" => "Claude Code",
                "opencode" => "OpenCode",
                _ => "A tool",
            };
            push(
                "luna",
                "Model fallback blocked".into(),
                format!("{who} tried to use {from}. Exo blocked it and used {to}."),
                pid,
                format!("up:{pid}:{from}:{to}"),
            );
        }
        Some(Luna::Blocked { pid, model }) => push(
            "luna",
            "Model fallback blocked".into(),
            format!(
                "{} tried to answer with {model} instead of the model you asked for. Exo stopped it.",
                provider_name(state, pid)
            ),
            pid,
            format!("block:{pid}:{model}"),
        ),
        None => {}
    }
}

// ---------------------------------------------------------------------------
// Scheduled checks
// ---------------------------------------------------------------------------

/// What the last check of a provider saw.
#[derive(Default, Clone)]
struct Seen {
    models: HashSet<String>,
    up: Option<bool>,
}

fn seen() -> &'static Mutex<HashMap<String, Seen>> {
    static S: OnceLock<Mutex<HashMap<String, Seen>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

pub fn start(state: Arc<AppState>) {
    let _ = APP.set(state.clone());
    tokio::spawn(async move {
        let mut last: Option<Instant> = None;
        loop {
            tokio::time::sleep(Duration::from_secs(15)).await;
            let plan = state.config_snapshot().auto_check.clone();
            if !plan.enabled || plan.providers.is_empty() {
                last = None;
                continue;
            }
            if last.is_some_and(|t| t.elapsed() < Duration::from_secs(plan.minutes * 60)) {
                continue;
            }
            last = Some(Instant::now());
            check(state.clone(), false).await;
        }
    });
}

/// Checks every chosen provider. `asked` is true for "Check now", which always
/// ends with a result; scheduled checks only speak up when something changed.
pub async fn check(state: Arc<AppState>, asked: bool) {
    if CHECKING.swap(true, Ordering::SeqCst) {
        return;
    }
    state.emit_event("checking", json!(true));
    let (mut fine, mut total) = (0, 0);
    for pid in state.config_snapshot().auto_check.providers.clone() {
        let cfg = state.config_snapshot();
        let Some(entry) = cfg.providers.get(&pid) else {
            continue;
        };
        if !entry.keys.iter().any(|k| !k.trim().is_empty()) {
            continue;
        }
        total += 1;
        if check_one(&state, &pid, entry.default_model.trim()).await {
            fine += 1;
        }
    }
    CHECKING.store(false, Ordering::SeqCst);
    state.emit_event("checking", json!(false));
    if asked {
        let (mood, title) = match (fine, total) {
            (_, 0) => ("bad", "Nothing to check".to_string()),
            (f, t) if f == t => ("good", "All good".to_string()),
            (f, t) => ("bad", format!("{} of {t} need attention", t - f)),
        };
        let body = if total == 0 {
            "Pick at least one provider that has a key.".to_string()
        } else {
            format!("{fine} of {total} providers answered.")
        };
        push(mood, title, body, "", String::new());
    }
}

async fn check_one(state: &Arc<AppState>, pid: &str, default_model: &str) -> bool {
    let probe = |state: &AppState| {
        state
            .probe_states
            .lock()
            .ok()
            .and_then(|m| m.get(pid).cloned())
            .unwrap_or_default()
    };
    let before = seen()
        .lock()
        .ok()
        .and_then(|s| s.get(pid).cloned())
        .unwrap_or_else(|| Seen {
            models: probe(state).models.into_iter().collect(),
            up: None,
        });

    // A failed scan can keep the old list, so start from an empty one.
    if let Ok(mut m) = state.probe_states.lock() {
        m.entry(pid.to_string()).or_default().models.clear();
    }
    scan_provider_catalog(state.clone(), pid.to_string()).await;
    let after = probe(state);
    let models: HashSet<String> = after.models.iter().cloned().collect();

    let mut trouble = models.is_empty().then(|| after.detail.clone());
    if trouble.is_none() {
        let codex = crate::wiring::read_codex_root_value("model", "");
        let pick = [default_model.to_string(), codex]
            .into_iter()
            .find(|m| !m.is_empty() && models.contains(m));
        if let Some(model) = pick {
            probe_one_model(state.clone(), pid.to_string(), model.clone()).await;
            if let Some(r) = probe(state).model_results.get(&model) {
                if r.state != "ok" {
                    trouble = Some(format!("{model}: {}", r.detail));
                }
            }
        }
    }
    let up = trouble.is_none();
    let name = provider_name(state, pid);
    for (mood, title, body) in changes(&name, &before, &models, trouble) {
        push(mood, title, body, pid, String::new());
    }
    if let Ok(mut s) = seen().lock() {
        let models = if models.is_empty() {
            before.models
        } else {
            models
        };
        s.insert(
            pid.to_string(),
            Seen {
                models,
                up: Some(up),
            },
        );
    }
    up
}

/// What is worth telling after a check.
fn changes(
    name: &str,
    before: &Seen,
    now: &HashSet<String>,
    trouble: Option<String>,
) -> Vec<(&'static str, String, String)> {
    let mut out = Vec::new();
    match trouble {
        Some(why) if before.up != Some(false) => {
            let why: String = why.chars().take(160).collect();
            out.push(("bad", format!("{name} has a problem"), why));
        }
        None if before.up == Some(false) => {
            out.push((
                "good",
                format!("{name} is back"),
                "It is answering again.".into(),
            ));
        }
        _ => {}
    }
    if before.models.is_empty() || now.is_empty() {
        return out;
    }
    let names = |a: &HashSet<String>, b: &HashSet<String>| {
        let mut d: Vec<&str> = a.difference(b).map(String::as_str).collect();
        d.sort_unstable();
        let more = d.len().saturating_sub(4);
        let mut text = d.iter().take(4).copied().collect::<Vec<_>>().join(", ");
        if more > 0 {
            text.push_str(&format!(" and {more} more"));
        }
        (d.len(), text)
    };
    let plural = |n: usize| if n == 1 { "model" } else { "models" };
    let (n, text) = names(now, &before.models);
    if n > 0 {
        out.push(("news", format!("{n} new {} at {name}", plural(n)), text));
    }
    let (n, text) = names(&before.models, now);
    if n > 0 {
        out.push(("bad", format!("{n} {} gone from {name}", plural(n)), text));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn luna_lines_match_what_the_proxy_writes() {
        let up = format!(
            "LUNA_UPGRADED   | pid={:<11} | dir=outbound       | {} -> {}",
            "omni", "gpt-6-luna", "gpt-6.3-astra"
        );
        assert_eq!(
            parse_luna(&up),
            Some(Luna::Rerouted {
                pid: "omni",
                from: "gpt-6-luna",
                to: "gpt-6.3-astra"
            })
        );
        let no = format!(
            "LUNA_BLOCKED    | pid={:<11} | dir={:<14} | model={}",
            "omni", "stream_late", "gpt-6-luna"
        );
        assert_eq!(
            parse_luna(&no),
            Some(Luna::Blocked {
                pid: "omni",
                model: "gpt-6-luna"
            })
        );
        assert_eq!(
            parse_luna("FAILOVER_ROUTE  | from=a -> to=b | model=c"),
            None
        );
    }

    #[test]
    fn repeats_are_counted_not_repeated() {
        let n = |id, group: &str| Notice {
            id,
            mood: "luna",
            title: "t".into(),
            body: "b".into(),
            pid: "p".into(),
            count: 1,
            group: group.into(),
        };
        let mut all = VecDeque::new();
        assert!(store(&mut all, n(1_000, "a")).1);
        let (again, new) = store(&mut all, n(5_000, "a"));
        assert!(!new && again.count == 2 && all.len() == 1);
        assert!(store(&mut all, n(1_000 + GROUP_SECS * 1000, "a")).1);
        assert!(store(&mut all, n(1, "")).1);
        assert!(all[0].id > all[1].id);
        for i in 0..100 {
            store(&mut all, n(i, ""));
        }
        assert_eq!(all.len(), KEEP);
    }

    #[test]
    fn checks_speak_only_on_change() {
        let set = |s: &str| {
            s.split_whitespace()
                .map(str::to_string)
                .collect::<HashSet<_>>()
        };
        let seen = |m: &str, up| Seen { models: set(m), up };
        let titles = |b: &Seen, m: &str, t: Option<&str>| {
            changes("Omni", b, &set(m), t.map(Into::into))
                .into_iter()
                .map(|c| c.1)
                .collect::<Vec<_>>()
        };
        assert!(titles(&seen("", None), "a b", None).is_empty());
        assert!(titles(&seen("a b", Some(true)), "a b", None).is_empty());
        assert_eq!(
            titles(&seen("a b", Some(true)), "a c d", None),
            ["2 new models at Omni", "1 model gone from Omni"]
        );
        assert_eq!(
            titles(&seen("a", Some(true)), "", Some("timeout")),
            ["Omni has a problem"]
        );
        assert!(titles(&seen("a", Some(false)), "", Some("timeout")).is_empty());
        assert_eq!(titles(&seen("a", Some(false)), "a", None), ["Omni is back"]);
    }
}
