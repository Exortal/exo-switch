//! One cooperative budget per provider credential set, shared by model checks.
//! Retry only explicit rejections, never an interrupted/partly delivered answer.
use super::*;
use reqwest::header::HeaderMap;
use std::sync::Weak;
use tokio::sync::Notify;
use tokio::time::Instant as Clock;

pub(super) const MAX: usize = 32;
pub(super) const RETRIES: usize = 3;
const MAX_WAIT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Rejection {
    pub code: u16,
    pub delay: Option<Duration>,
}

/// Error bodies are inspected in memory and never included in saved evidence.
pub(super) fn rejection(code: u16, headers: &HeaderMap, body: &str) -> Option<Rejection> {
    let text = body.to_ascii_lowercase();
    if [
        "insufficient_quota",
        "billing_hard_limit",
        "credit balance",
        "usage_limit_reached",
        "quota_exhausted",
        "quota exceeded for the day",
    ]
    .iter()
    .any(|s| text.contains(s))
    {
        return None;
    }
    let retry = retry_after(headers);
    let delay = retry.or_else(|| request_reset(headers));
    let concurrency = [
        "concurrency limit",
        "concurrent request",
        "too many concurrent",
        "concurrency_limit",
    ]
    .iter()
    .any(|s| text.contains(s));
    (code == 429
        || code == 503 && retry.is_some()
        || matches!(code, 400 | 403 | 409 | 503) && concurrency)
        .then_some(Rejection { code, delay })
}

fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get("retry-after")?.to_str().ok()?.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let date = chrono::DateTime::parse_from_rfc2822(value).ok()?;
    Some(
        (date.with_timezone(&Utc) - Utc::now())
            .to_std()
            .unwrap_or_default(),
    )
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Report {
    pub cap: usize,
    pub rpm: u16,
    pub requests: usize,
    pub retries: usize,
    pub throttles: usize,
    pub peak: usize,
    pub effective: usize,
}

#[derive(Debug, Clone, Copy)]
struct Policy {
    cap: usize,
    rpm: u16,
}

struct Budget {
    active: usize,
    limit: usize,
    successes: usize,
    leases: HashMap<String, Policy>,
    cooldown: Clock,
    next: Clock,
    deferred: bool,
    generation: u64,
    strikes: usize,
    rejection_window: Clock,
}

struct Gate {
    inner: Mutex<Budget>,
    changed: Notify,
}

impl Budget {
    fn ceiling(&self) -> usize {
        self.leases
            .values()
            .filter_map(|p| (p.cap > 0).then_some(p.cap))
            .min()
            .unwrap_or(MAX)
    }
    fn interval(&self) -> Duration {
        self.leases
            .values()
            .filter(|p| p.rpm > 0)
            .map(|p| Duration::from_secs(60) / u32::from(p.rpm))
            .max()
            .unwrap_or_default()
    }
}

struct Lease {
    gate: Arc<Gate>,
    id: String,
    report: Mutex<Report>,
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.gate
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .leases
            .remove(&self.id);
        self.gate.changed.notify_waiters();
    }
}

#[derive(Clone)]
pub(super) struct Control(Arc<Lease>);

impl Control {
    pub fn new(pid: &str, entry: &ProviderEntry, plan: AuditPlan) -> Self {
        static POOL: OnceLock<Mutex<HashMap<String, Weak<Gate>>>> = OnceLock::new();
        // Hash the secret-bearing identity; neither the key nor the digest is persisted.
        let identity = crate::updater::sha256_hex(
            format!(
                "{}|{}|{:?}|{:?}",
                pid,
                normalize_base_url(&entry.base_url),
                entry.keys,
                entry.extra_headers
            )
            .as_bytes(),
        );
        let mut pool = POOL
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        pool.retain(|_, weak| weak.strong_count() > 0);
        let gate = pool
            .get(&identity)
            .and_then(Weak::upgrade)
            .unwrap_or_else(|| {
                let gate = Arc::new(Gate {
                    inner: Mutex::new(Budget {
                        active: 0,
                        limit: 1,
                        successes: 0,
                        leases: HashMap::new(),
                        cooldown: Clock::now(),
                        next: Clock::now(),
                        deferred: false,
                        generation: 0,
                        strikes: 0,
                        rejection_window: Clock::now(),
                    }),
                    changed: Notify::new(),
                });
                pool.insert(identity, Arc::downgrade(&gate));
                gate
            });
        let id = uuid::Uuid::new_v4().to_string();
        let cap = usize::from(plan.concurrency).min(MAX);
        {
            let mut b = gate.inner.lock().unwrap_or_else(|e| e.into_inner());
            let fresh = b.leases.is_empty();
            b.leases.insert(id.clone(), Policy { cap, rpm: plan.rpm });
            b.limit = if fresh && cap > 0 {
                cap
            } else {
                b.limit.min(b.ceiling())
            };
        }
        Self(Arc::new(Lease {
            gate,
            id,
            report: Mutex::new(Report {
                cap,
                rpm: plan.rpm,
                ..Default::default()
            }),
        }))
    }

    pub async fn acquire(&self, stop: &watch::Receiver<u64>) -> Result<Permit, Waiting> {
        let mut stop = stop.clone();
        loop {
            if stop.has_changed().unwrap_or(true) {
                return Err(Waiting::Stopped);
            }
            // Register before examining the budget: dropping a permit cannot lose a wakeup.
            let changed = self.0.gate.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let wake = {
                let mut b = self.0.gate.inner.lock().unwrap_or_else(|e| e.into_inner());
                if b.deferred {
                    return Err(Waiting::Deferred);
                }
                let now = Clock::now();
                let wake = b.cooldown.max(b.next);
                if b.active < b.limit.min(b.ceiling()) && wake <= now {
                    b.active += 1;
                    b.next = now + b.interval();
                    let mut r = self.0.report.lock().unwrap_or_else(|e| e.into_inner());
                    r.requests += 1;
                    r.peak = r.peak.max(b.active);
                    return Ok(Permit(self.clone(), b.generation));
                }
                (wake > now).then_some(wake)
            };
            tokio::select! {
                biased;
                _ = stop.changed() => return Err(Waiting::Stopped),
                _ = &mut changed => {},
                _ = async { if let Some(wake) = wake { tokio::time::sleep_until(wake).await } else { std::future::pending::<()>().await } } => {},
            }
        }
    }

    fn success(&self, generation: u64) {
        let mut b = self.0.gate.inner.lock().unwrap_or_else(|e| e.into_inner());
        // In-flight successes that predate a throttle do not immediately undo backoff.
        if generation != b.generation || Clock::now() < b.cooldown {
            return;
        }
        b.successes += 1;
        b.strikes = 0;
        if b.successes >= b.limit.max(2) {
            b.limit = (b.limit + 1).min(b.ceiling());
            b.successes = 0;
            self.0.gate.changed.notify_waiters();
        }
    }

    /// Always lower the budget on a rejection, even when this request exhausts retries.
    /// Long server waits are not shortened: stop this audit instead of retrying too soon.
    pub fn retry(&self, rejection: Rejection, attempt: usize) -> bool {
        let mut b = self.0.gate.inner.lock().unwrap_or_else(|e| e.into_inner());
        let now = Clock::now();
        b.generation = b.generation.wrapping_add(1);
        if b.rejection_window <= now {
            b.limit = (b.limit / 2).max(1);
            b.successes = 0;
            b.strikes += 1;
        }
        let delay = rejection
            .delay
            .unwrap_or(Duration::from_secs(
                1 << attempt.max(b.strikes.saturating_sub(1)).min(RETRIES),
            ))
            .max(Duration::from_millis(50));
        let can_retry = attempt < RETRIES && b.strikes <= RETRIES && delay <= MAX_WAIT;
        // A too-long delay blocks the rest of this shared batch, not just one request.
        if !can_retry {
            b.deferred = true;
        }
        b.cooldown = b.cooldown.max(now + delay.min(MAX_WAIT));
        b.rejection_window = now + delay.min(MAX_WAIT);
        let mut r = self.0.report.lock().unwrap_or_else(|e| e.into_inner());
        r.throttles += 1;
        if can_retry {
            r.retries += 1;
        }
        self.0.gate.changed.notify_waiters();
        can_retry
    }

    pub fn headers(&self, headers: &HeaderMap) {
        // A depleted request window is useful even before the first 429. Ignore
        // token windows: they measure a different resource and need token estimates.
        if let Some(delay) = request_reset(headers).filter(|d| !d.is_zero()) {
            let mut b = self.0.gate.inner.lock().unwrap_or_else(|e| e.into_inner());
            if delay > MAX_WAIT {
                b.deferred = true;
            }
            b.cooldown = b.cooldown.max(Clock::now() + delay.min(MAX_WAIT));
            self.0.gate.changed.notify_waiters();
        }
    }

    pub fn report(&self) -> Report {
        let b = self.0.gate.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut r = self
            .0
            .report
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        r.effective = b.limit.min(b.ceiling());
        r
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Waiting {
    Stopped,
    Deferred,
}

pub(super) struct Permit(Control, u64);
impl Permit {
    pub fn success(&self) {
        self.0.success(self.1);
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        self.0
             .0
            .gate
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active -= 1;
        self.0 .0.gate.changed.notify_waiters();
    }
}

fn request_reset(headers: &HeaderMap) -> Option<Duration> {
    if headers
        .get("x-ratelimit-remaining-requests")
        .is_some_and(|h| h == "0")
    {
        headers
            .get("x-ratelimit-reset-requests")
            .and_then(|h| h.to_str().ok())
            .and_then(reset_duration)
    } else if headers
        .get("anthropic-ratelimit-requests-remaining")
        .is_some_and(|h| h == "0")
    {
        headers
            .get("anthropic-ratelimit-requests-reset")
            .and_then(|h| h.to_str().ok())
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|d| {
                (d.with_timezone(&Utc) - Utc::now())
                    .to_std()
                    .unwrap_or_default()
            })
    } else {
        None
    }
}

fn reset_duration(text: &str) -> Option<Duration> {
    // OpenAI reset intervals use concatenated h/m/s/ms units, not an epoch.
    let mut rest = text.trim();
    let mut seconds = 0.0;
    while !rest.is_empty() {
        let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.')?;
        let n: f64 = rest[..end].parse().ok()?;
        rest = &rest[end..];
        let (unit, scale) = [("ms", 0.001), ("h", 3600.0), ("m", 60.0), ("s", 1.0)]
            .into_iter()
            .find(|(unit, _)| rest.starts_with(unit))?;
        seconds += n * scale;
        rest = &rest[unit.len()..];
    }
    Duration::try_from_secs_f64(seconds).ok()
}

#[cfg(test)]
mod tests;
