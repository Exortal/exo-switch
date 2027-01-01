//! Dubias: is this model really the model it says it is?
//!
//! The fingerprint method, prompts and scoring come from Dubias
//! (https://github.com/Ikaleio/dubias, MIT) through its `lmfpd` crate. Exo asks
//! the provider directly, not through its own proxy, so no routing rule can
//! change what is being tested. Reference data is downloaded on first use.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use futures_util::StreamExt;
use lmfpd::{Analysis, Challenge, Decision, Detector, LoadOptions, Output};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::watch;

use crate::config::{
    data_dir, normalize_base_url, resolve_active_provider, resolve_provider_display_name,
    ProviderEntry,
};
use crate::probe::answer::{event, whole as parse_whole, Api, Reply, Usage};
use crate::proxy::AppState;

mod audit;
mod evidence;
#[cfg(test)]
mod holdout;
mod knowledge;
mod launchers;
mod pelican;
mod plan;
mod throttle;
mod tokenizer;
mod weighted;
use evidence::{summarize, Round};
use plan::{Agent, AuditPlan};

const KEEP: usize = 200;
/// The method needs this many answers for a percentage.
const PROMPTS: usize = 3;
/// How many models one prompt test can compare the first one with.
const MAX_RIVALS: usize = 5;
#[cfg(test)]
const SURE: f64 = 0.90;
const FIRST_BYTE: Duration = Duration::from_secs(150);
const QUIET: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Target {
    pub pid: String,
    pub model: String,
}

/// Some providers allow only a few requests, or one at a time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pace {
    prompts: usize,
    one_by_one: bool,
    rounds: usize,
    audit: AuditPlan,
}

impl Pace {
    fn plan(self) -> AuditPlan {
        AuditPlan {
            concurrency: if self.one_by_one {
                1
            } else {
                self.audit.concurrency
            },
            ..self.audit
        }
    }
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            prompts: PROMPTS,
            one_by_one: false,
            rounds: 1,
            audit: AuditPlan::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AutoVerify {
    pub enabled: bool,
    pub hours: u64,
    pub on_switch: bool,
    /// Empty means the model in use.
    pub watch: Vec<Target>,
    rounds: usize,
    audit: AuditPlan,
}

impl Default for AutoVerify {
    fn default() -> Self {
        Self {
            enabled: false,
            hours: 24,
            on_switch: true,
            watch: Vec::new(),
            rounds: 1,
            audit: AuditPlan::default(),
        }
    }
}

impl AutoVerify {
    pub fn tidy(mut self, knows: impl Fn(&str) -> bool) -> Self {
        self.hours = self.hours.clamp(1, 24 * 30);
        let explicit = !self.watch.is_empty();
        let mut had = HashSet::new();
        self.watch
            .retain(|t| !t.model.trim().is_empty() && knows(&t.pid) && had.insert(t.clone()));
        self.watch.truncate(20);
        if (explicit && self.watch.is_empty()) || !self.audit.valid(PROMPTS, self.rounds) {
            self.enabled = false;
        }
        self
    }
}

// ---------------------------------------------------------------------------
// What is kept
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Candidate {
    id: String,
    name: String,
    family: String,
    p: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
struct SampleInfo {
    state: String,
    count: usize,
    expected: u64,
    ms: u64,
    error: String,
    numbers: Vec<u32>,
    reported: String,
    protocol: String,
    finish: String,
    foreign_fields: Vec<String>,
    usage: Usage,
    accepted: Option<bool>,
    minimum: u64,
    out_of_range: usize,
    prompt_hash: String,
    sequence_hash: String,
    repeated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
struct Record {
    id: i64,
    /// verify, paste or ask
    kind: String,
    auto: bool,
    pid: String,
    provider: String,
    model: String,
    /// real, fake, shared, mixed, unsure, unlisted, failed or audit (no vote).
    /// Comparisons use done or failed.
    verdict: String,
    /// Closed-set probability of the claim for a single calibrated ranking.
    percent: Option<f64>,
    note: String,
    top: Vec<Candidate>,
    samples: Vec<SampleInfo>,
    planned_rounds: usize,
    initial_rounds: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    audit: Option<AuditPlan>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pacing: Option<throttle::Report>,
    #[serde(skip_serializing_if = "Option::is_none")]
    weighted: Option<weighted::Summary>,
    /// Independent safety observation; never changes the fingerprint verdict.
    #[serde(skip_serializing_if = "String::is_empty")]
    safety_verdict: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    checks: Vec<audit::Observation>,
    #[serde(skip_serializing_if = "String::is_empty")]
    checking: String,
    rounds: Vec<Round>,
    reference: Option<String>,
    endpoint_hash: String,
    /// The model name in the provider's own answer.
    reported: String,
    data: String,
    ms: u64,
    prompt: String,
    output: String,
    /// What the model showed of its thinking, when the provider passes it on.
    thinking: String,
    effort: String,
    first_ms: u64,
    usage: Usage,
    /// This provider is the model maker's own address.
    official: bool,
    /// The same prompt, answered by the models it is compared with.
    rivals: Vec<Record>,
    /// Where an older Exo kept the only one.
    #[serde(skip_serializing)]
    rival: Option<Box<Record>>,
    /// The user's own verdict on an answer.
    good: Option<bool>,
}

#[derive(Default)]
struct Engine {
    /// none, loading, ready or error
    state: &'static str,
    error: String,
    built_at: String,
    models: Vec<Value>,
}

struct Hub {
    engine: Engine,
    queue: VecDeque<Job>,
    run: Option<Record>,
    ask: Option<Record>,
    history: Vec<Record>,
    loaded: bool,
    last_id: i64,
}

fn hub() -> MutexGuard<'static, Hub> {
    static H: OnceLock<Mutex<Hub>> = OnceLock::new();
    H.get_or_init(|| {
        Mutex::new(Hub {
            engine: Engine {
                state: "none",
                ..Default::default()
            },
            queue: VecDeque::new(),
            run: None,
            ask: None,
            history: Vec::new(),
            loaded: false,
            last_id: 0,
        })
    })
    .lock()
    .unwrap_or_else(|e| e.into_inner())
}

impl Hub {
    fn read(&mut self) {
        if !self.loaded {
            self.loaded = true;
            self.take_in(&std::fs::read(history_path()).unwrap_or_default());
        }
    }
    fn take_in(&mut self, saved: &[u8]) {
        self.history = serde_json::from_slice(saved).unwrap_or_default();
        for r in &mut self.history {
            r.rivals.extend(r.rival.take().map(|old| *old));
        }
    }
    fn new_id(&mut self) -> i64 {
        self.last_id = Utc::now().timestamp_millis().max(self.last_id + 1);
        self.last_id
    }
    fn keep(&mut self, r: Record) {
        self.read();
        self.history.insert(0, r);
        self.history.truncate(KEEP);
        self.write();
    }
    fn write(&self) {
        let path = history_path();
        let tmp = path.with_extension("tmp");
        let _ = std::fs::create_dir_all(data_dir());
        if let Ok(b) = serde_json::to_vec(&self.history) {
            if std::fs::write(&tmp, b).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }
}

fn history_path() -> PathBuf {
    data_dir().join("dubias_history.json")
}
fn cache_path() -> PathBuf {
    data_dir().join("dubias").join("data.bin")
}

/// Raised to stop the check or the prompt that is running.
fn stopper(ask: bool) -> &'static watch::Sender<u64> {
    static S: [OnceLock<watch::Sender<u64>>; 2] = [OnceLock::new(), OnceLock::new()];
    S[ask as usize].get_or_init(|| watch::channel(0).0)
}

fn tell(state: &AppState) {
    let h = hub();
    let data = json!({ "engine": engine_json(&h.engine, false), "run": h.run, "queue": h.queue.iter().map(|q| &q.target).collect::<Vec<_>>() });
    drop(h);
    state.emit_event("dubias", data);
}

fn engine_json(e: &Engine, models: bool) -> Value {
    let mut v = json!({ "state": e.state, "error": e.error, "built_at": e.built_at, "count": e.models.len() });
    if models {
        v["models"] = json!(e.models);
    }
    v
}

// ---------------------------------------------------------------------------
// Fingerprint data
// ---------------------------------------------------------------------------

/// EXO_DUBIAS_DATA can name a folder with `unified_bank.json` and `shared_detector.bin`, or another download address.
fn own_data() -> Option<String> {
    std::env::var("EXO_DUBIAS_DATA")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}
fn local_data() -> Option<String> {
    own_data().filter(|v| !v.starts_with("http"))
}
/// Dubias's own site, then two public copies of the same official package.
fn sources() -> Vec<String> {
    match own_data() {
        Some(one) => vec![one],
        None => lmfpd::DEFAULT_DATA_URLS
            .iter()
            .copied()
            .chain(["https://cdn.jsdelivr.net/npm/lmfpd-data@latest/"])
            .map(String::from)
            .collect(),
    }
}

/// The model list repeated at the front of the saved data.
fn read_models() -> Option<(String, Vec<Value>)> {
    let bundle = match local_data() {
        Some(dir) => std::fs::read(PathBuf::from(dir).join("unified_bank.json")).ok()?,
        None => {
            use std::io::Read;
            let mut f = std::fs::File::open(cache_path()).ok()?;
            let mut n = [0u8; 4];
            f.read_exact(&mut n).ok()?;
            let mut b = vec![0u8; (u32::from_le_bytes(n) as usize).min(64 << 20)];
            f.read_exact(&mut b).ok()?;
            b
        }
    };
    #[derive(Deserialize)]
    struct Bank {
        built_at: String,
        models: Vec<Model>,
    }
    #[derive(Deserialize)]
    struct Model {
        id: String,
        display_name: String,
        family_name: String,
    }
    let v: Bank = serde_json::from_slice(&bundle).ok()?;
    let models = v
        .models
        .iter()
        .map(|m| json!({ "id": m.id, "name": m.display_name, "family": m.family_name }))
        .collect();
    Some((v.built_at, models))
}

/// Loads the detector, downloading it first when needed. `fresh` asks for the newest data now.
async fn load(state: &Arc<AppState>, fresh: bool) -> Result<Arc<Detector>, String> {
    static LOAD_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    let _guard = LOAD_LOCK
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await;
    {
        let mut h = hub();
        h.engine.state = "loading";
        h.engine.error.clear();
    }
    tell(state);
    let done = tokio::task::spawn_blocking(move || {
        let cache = cache_path();
        let old = cache.with_extension("old");
        let had = fresh && local_data().is_none() && std::fs::rename(&cache, &old).is_ok();
        let options = match local_data() {
            Some(_) => LoadOptions {
                sources: sources(),
                ..Default::default()
            },
            None => LoadOptions {
                sources: sources(),
                cache: cache.clone(),
                ..Default::default()
            },
        };
        let mut got = Detector::load(&options).map_err(|e| e.to_string());
        if had {
            if got.is_err() && std::fs::rename(&old, &cache).is_ok() {
                got = Detector::load(&options).map_err(|e| e.to_string());
            } else {
                let _ = std::fs::remove_file(&old);
            }
        }
        got.map(|d| (Arc::new(d), read_models()))
    })
    .await
    .unwrap_or_else(|_| Err("The fingerprint data could not be read.".into()));
    let out = {
        let mut h = hub();
        match done {
            Ok((d, list)) => {
                h.engine.state = "ready";
                h.engine.built_at = d.built_at().to_string();
                if let Some((_, models)) = list {
                    h.engine.models = models;
                }
                Ok(d)
            }
            Err(e) => {
                h.engine.state = "error";
                h.engine.error =
                    "The fingerprint data could not be downloaded. Check your internet connection."
                        .into();
                eprintln!("[dubias] {e}");
                Err(h.engine.error.clone())
            }
        }
    };
    tell(state);
    out
}

// ---------------------------------------------------------------------------
// Asking a model
// ---------------------------------------------------------------------------

/// Optional reasoning controls are for prompt comparisons, not fingerprinting.
#[derive(Default, Clone)]
struct Extra {
    details: bool,
    effort: String,
    agent: Agent,
    execution: plan::Execution,
    control: Option<throttle::Control>,
    pid: String,
    schedule: Option<AutoVerify>,
}

// A provider can be edited in place to point to a different service.
fn known_key(pid: &str, entry: &ProviderEntry, model: &str) -> String {
    format!(
        "{pid}\0{}\0{}",
        entry.base_url,
        model.trim().to_ascii_lowercase()
    )
}

/// The API styles to try, the one that worked last time for this (provider, model) first.
fn styles(pid: &str, entry: &ProviderEntry, model: &str) -> Vec<Api> {
    let p = entry.protocol.to_ascii_lowercase();
    let m = model.trim().to_ascii_lowercase();
    let is_claude =
        m.contains("claude") || m.contains("sonnet") || m.contains("opus") || m.contains("haiku");
    let is_openai = m.contains("gpt")
        || m.contains("codex")
        || m.contains("astra")
        || m.contains("sol")
        || m.starts_with("o1")
        || m.starts_with("o3")
        || m.starts_with("o4");
    let mut all = match p.as_str() {
        "responses" => vec![Api::Responses],
        "chat_completions" => vec![Api::Chat],
        "anthropic" => vec![Api::Messages],
        _ if crate::wire::native_path("models", entry) => vec![Api::Gemini],
        _ if crate::wire::native_path("messages", entry) => {
            vec![Api::Messages, Api::Chat, Api::Responses]
        }
        _ if crate::wire::native_path("chat/completions", entry) => vec![Api::Chat, Api::Responses],
        _ if is_claude => vec![Api::Messages, Api::Chat, Api::Responses],
        // Never fall back to /v1/messages for OpenAI models on Auto: relays often
        // reject /v1/messages with HTTP 403, hiding the real /v1/responses error.
        _ if is_openai => vec![Api::Responses, Api::Chat],
        _ => vec![Api::Responses, Api::Chat, Api::Messages],
    };
    if entry.stealth_mode && !entry.stealth_protocol_retry {
        all.truncate(1);
        return all;
    }
    let kkey = known_key(pid, entry, model);
    if let Some(a) = known().lock().ok().and_then(|k| k.get(&kkey).copied()) {
        if let Some(i) = all.iter().position(|x| *x == a) {
            all.swap(0, i);
        }
    }
    all
}

fn known() -> &'static Mutex<HashMap<String, Api>> {
    static K: OnceLock<Mutex<HashMap<String, Api>>> = OnceLock::new();
    K.get_or_init(Default::default)
}

enum Fail {
    /// Another API style may still work.
    Style(String),
    Parameters(String),
    Final(String),
    Stopped,
    Limited(throttle::Rejection),
}

#[derive(Clone, Copy)]
struct Question<'a> {
    entry: &'a ProviderEntry,
    model: &'a str,
    prompt: &'a str,
    max: u32,
}

async fn ask(
    state: &AppState,
    pid: &str,
    question: Question<'_>,
    mut extra: Extra,
    stop: watch::Receiver<u64>,
    mut on_text: impl FnMut(&Reply) + Send,
) -> Result<Reply, String> {
    let Question { entry, model, .. } = question;
    extra.pid = pid.into();
    let control = extra
        .control
        .get_or_insert_with(|| throttle::Control::new(pid, entry, AuditPlan::default()))
        .clone();
    if extra.execution.harness() {
        let api = if extra.execution == plan::Execution::Codex {
            Api::Responses
        } else {
            Api::Messages
        };
        let configured = styles(pid, entry, model);
        if !configured.contains(&api) {
            return Err("Selected headless harness requires its native API. Choose a compatible provider protocol.".into());
        }
    }
    let Some(key) = entry.relay_key() else {
        return Err("This provider needs a valid address and API key.".into());
    };
    let mut why = String::new();
    for api in styles(pid, entry, model) {
        if extra.execution == plan::Execution::Codex && api != Api::Responses
            || extra.execution == plan::Execution::Claude && api != Api::Messages
        {
            continue;
        }
        let mut attempt = 0;
        let mut request_extra = extra.clone();
        let mut plain = false;
        let got = loop {
            let result = ask_as(
                state,
                api,
                question,
                key,
                &request_extra,
                stop.clone(),
                &mut on_text,
            )
            .await;
            match result {
                Err(Fail::Limited(rejection)) => {
                    if control.retry(rejection, attempt) {
                        attempt += 1;
                        continue;
                    }
                    break Err(Fail::Final(format!("HTTP {}: provider throttled this check; retry budget or wait limit reached.", rejection.code)));
                }
                // Relays can refuse reasoning controls. This is still subject to
                // the same provider cap, cooldown and bounded rejection retries.
                Err(Fail::Parameters(_)) if request_extra.details => {
                    request_extra.details = false;
                    request_extra.effort.clear();
                    plain = true;
                }
                Ok(reply) => break Ok(Reply { plain, ..reply }),
                other => break other,
            }
        };
        match got {
            Ok(r) => {
                if let Some(problem) = r.problem {
                    // The verifier keeps finish metadata for unusable samples.
                    if extra.details {
                        return Err(problem.into());
                    }
                    return Ok(r);
                }
                if let Ok(mut k) = known().lock() {
                    if k.len() >= 512 {
                        k.clear();
                    }
                    k.insert(known_key(pid, entry, model), api);
                }
                return Ok(r);
            }
            Err(Fail::Stopped) => return Err("Stopped.".into()),
            Err(Fail::Final(e) | Fail::Parameters(e)) => return Err(e),
            Err(Fail::Limited(rejection)) => {
                return Err(format!(
                    "HTTP {}: provider throttled this check.",
                    rejection.code
                ))
            }
            Err(Fail::Style(e)) => {
                if why.is_empty() {
                    why = e;
                }
            }
        }
    }
    Err(why)
}

async fn ask_as(
    state: &AppState,
    api: Api,
    question: Question<'_>,
    key: &str,
    extra: &Extra,
    mut stop: watch::Receiver<u64>,
    on_text: &mut (impl FnMut(&Reply) + Send),
) -> Result<Reply, Fail> {
    let Question {
        entry,
        model,
        prompt,
        max,
    } = question;
    let base = normalize_base_url(&entry.base_url);
    let messages = json!([{ "role": "user", "content": prompt }]);
    let (path, mut body) = match api {
        Api::Gemini => (
            "",
            json!({"contents":[{"role":"user","parts":[{"text":prompt}]}],
                "generationConfig":{"maxOutputTokens":max}}),
        ),
        Api::Responses => (
            "responses",
            json!({ "model": model, "input": messages, "stream": true, "store": false }),
        ),
        Api::Chat => (
            "chat/completions",
            json!({ "model": model, "messages": messages, "stream": true }),
        ),
        Api::Messages => (
            "messages",
            json!({ "model": model, "messages": messages, "max_tokens": max, "stream": true }),
        ),
    };
    if extra.details {
        let effort = extra.effort.as_str();
        match api {
            Api::Responses => {
                body["reasoning"] = json!({ "summary": "auto" });
                if !effort.is_empty() {
                    body["reasoning"]["effort"] = json!(effort);
                }
            }
            Api::Chat => {
                body["stream_options"] = json!({ "include_usage": true });
                if !effort.is_empty() {
                    body["reasoning_effort"] = json!(effort);
                }
            }
            Api::Messages if !effort.is_empty() => {
                body["thinking"] = json!({ "type": "adaptive", "display": "summarized" });
                body["output_config"] = json!({ "effort": effort });
            }
            Api::Gemini if !effort.is_empty() => {
                let mut config = crate::wire::gemini::thinking_config(model, effort);
                config["thinkingConfig"]["includeThoughts"] = json!(true);
                body["generationConfig"]["thinkingConfig"] = config["thinkingConfig"].take();
            }
            Api::Messages | Api::Gemini => {}
        }
    }
    let url = if api == Api::Gemini {
        crate::wire::gemini::generate_url(&base, model, extra.execution == plan::Execution::Direct)
    } else {
        format!("{base}/{path}")
    };
    let mut headers = crate::probe::relay_headers(entry, &url, key, true);
    extra.agent.apply(api, &mut headers);
    let control = extra
        .control
        .as_ref()
        .expect("ask installs a request budget");
    let _permit = control.acquire(&stop).await.map_err(|e| match e {
        throttle::Waiting::Stopped => Fail::Stopped,
        throttle::Waiting::Deferred => Fail::Final(
            "Provider budget paused after throttling or a wait over 120 seconds; run this audit again later.".into(),
        ),
    })?;
    // Recheck after waiting, not just when this request joined the queue.
    if stop.has_changed().unwrap_or(true)
        || extra
            .schedule
            .as_ref()
            .is_some_and(|saved| state.config_snapshot().dubias != *saved)
        || !state
            .config_snapshot()
            .providers
            .get(&extra.pid)
            .is_some_and(|p| {
                p.base_url == entry.base_url
                    && p.relay_key() == Some(key)
                    && p.protocol == entry.protocol
                    && p.extra_headers == entry.extra_headers
            })
    {
        return Err(Fail::Stopped);
    }
    if extra.execution != plan::Execution::Direct {
        if api == Api::Responses {
            body["max_output_tokens"] = json!(max);
        }
        if api == Api::Chat {
            body["max_completion_tokens"] = json!(max);
        }
        headers.insert(
            reqwest::header::ACCEPT,
            reqwest::header::HeaderValue::from_static("application/json"),
        );
        let work = launchers::send(launchers::Request {
            execution: extra.execution,
            client: &state.client,
            url,
            headers,
            api,
            body,
            prompt,
            count: false,
            control: Some(control.clone()),
        });
        let (_, mut reply) = tokio::select! { biased; _ = stop.changed() => return Err(Fail::Stopped), result = work => result.map_err(|e| match e { launchers::Error::Limited(r) => Fail::Limited(r), _ => Fail::Final(e.to_string()) })? };
        if audit::looks_sensitive(&reply.reported, entry)
            || audit::looks_sensitive(&reply.finish, entry)
        {
            return Err(Fail::Final("Unexpected sensitive metadata omitted.".into()));
        }
        if let Err(reason) = reply.validate(false) {
            reply.problem = Some(reason);
        }
        on_text(&reply);
        _permit.success();
        return Ok(reply);
    }
    let began = Instant::now();
    if stop.has_changed().unwrap_or(false) {
        return Err(Fail::Stopped);
    }
    let send = state.client.post(url).headers(headers).json(&body).send();
    let res = tokio::select! {
        _ = stop.changed() => return Err(Fail::Stopped),
        r = tokio::time::timeout(FIRST_BYTE, send) => match r {
            Err(_) => return Err(Fail::Final("The provider took too long to answer.".into())),
            Ok(Err(e)) => return Err(Fail::Final(if e.is_connect() { "The provider could not be reached.".into() } else { "The provider request failed.".into() })),
            Ok(Ok(r)) => r,
        },
    };
    let code = res.status().as_u16();
    if !res.status().is_success() {
        let headers = res.headers().clone();
        let text =
            tokio::time::timeout(Duration::from_secs(20), crate::reply::text(res, 64 * 1024))
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
        if let Some(rejection) = throttle::rejection(code, &headers, &text) {
            return Err(Fail::Limited(rejection));
        }
        // An upstream error can include the key or prompt. Never persist
        // that text in the comparison history, or replay a generic denial.
        let why = format!("HTTP {code} from the provider.");
        return Err(
            if crate::proxy::unsupported_endpoint(code, &text.to_ascii_lowercase()) {
                Fail::Style(why)
            } else if matches!(code, 400 | 422) {
                Fail::Parameters(why)
            } else {
                Fail::Final(why)
            },
        );
    }
    control.headers(res.headers());
    let mut out = Reply {
        api: Some(api),
        ..Default::default()
    };
    out.observe_headers(res.headers());
    let mut stream = res.bytes_stream();
    let mut received = 0usize;
    let (mut line, mut whole, mut sse) = (Vec::<u8>::new(), Vec::<u8>::new(), false);
    loop {
        let chunk = tokio::select! {
            _ = stop.changed() => return Err(Fail::Stopped),
            c = tokio::time::timeout(QUIET, stream.next()) => match c {
                Err(_) => return Err(Fail::Final("The answer stopped halfway.".into())),
                Ok(None) => break,
                Ok(Some(Err(_))) => return Err(Fail::Final("The connection was cut during the answer.".into())),
                Ok(Some(Ok(b))) => b,
            },
        };
        if out.first_ms == 0 {
            out.first_ms = began.elapsed().as_millis().max(1) as u64;
        }
        const MAX_REPLY: usize = 8 << 20;
        received = received.saturating_add(chunk.len());
        if received > MAX_REPLY {
            return Err(Fail::Final("The comparison reply exceeded 8 MiB.".into()));
        }
        if !sse {
            whole.extend_from_slice(&chunk);
        }
        // Lines are cut as bytes, so a character split across chunks stays whole.
        let before = out.text.len() + out.thinking.len();
        for &b in chunk.iter() {
            if b != b'\n' {
                line.push(b);
                continue;
            }
            let text = String::from_utf8_lossy(&line).into_owned();
            line.clear();
            if comparison_line(api, &text, &mut out)? {
                sse = true;
                whole.clear();
            }
        }
        if out.text.len() + out.thinking.len() > before {
            on_text(&out);
        }
        if out.done {
            break;
        }
    }
    sse |= comparison_line(api, &String::from_utf8_lossy(&line), &mut out)?;
    if !sse {
        // Some relays ignore `stream` and send the whole answer.
        let v: Value = serde_json::from_slice(&whole)
            .map_err(|_| Fail::Final("The answer was not in a known format.".into()))?;
        parse_whole(api, &v, &mut out).map_err(Fail::Final)?;
        on_text(&out);
    }
    if let Err(reason) = out.validate(sse) {
        out.problem = Some(reason);
    }
    if out.problem.is_none() {
        _permit.success();
    }
    Ok(out)
}

fn comparison_line(api: Api, line: &str, out: &mut Reply) -> Result<bool, Fail> {
    if crate::proxy::streams::failure_event(line) {
        return Err(Fail::Final("The provider reported a failure.".into()));
    }
    let Some(data) = crate::wire::data_of(line) else {
        return Ok(false);
    };
    event(api, data, out).map_err(Fail::Final)?;
    Ok(true)
}

// ---------------------------------------------------------------------------
// The verdict
// ---------------------------------------------------------------------------

fn plain(name: &str) -> String {
    crate::probe::answer::model_key(name)
}

/// Words that name a setting or a release date, not another model.
fn is_extra(rest: &str) -> bool {
    rest.split('-').filter(|w| !w.is_empty()).all(|w| {
        (w.len() >= 4 && w.bytes().all(|b| b.is_ascii_digit()))
            || matches!(
                w,
                "latest"
                    | "preview"
                    | "thinking"
                    | "reasoning"
                    | "none"
                    | "minimal"
                    | "low"
                    | "medium"
                    | "high"
                    | "xhigh"
                    | "free"
                    | "beta"
                    | "exp"
            )
    })
}

/// The fingerprint that belongs to the name a provider uses.
fn find_id<'a>(ids: impl Iterator<Item = &'a str>, model: &str) -> Option<&'a str> {
    let want = plain(model);
    let mut best: Option<(&str, usize)> = None;
    let mut ambiguous = false;
    for id in ids {
        let have = plain(id);
        if have == want {
            return Some(id);
        }
        let (long, short) = if want.len() > have.len() {
            (&want, &have)
        } else {
            (&have, &want)
        };
        if long
            .strip_prefix(short.as_str())
            .is_some_and(|r| r.starts_with('-') && is_extra(r))
        {
            if best.is_none_or(|b| short.len() > b.1) {
                best = Some((id, short.len()));
                ambiguous = false;
            } else if best.is_some_and(|b| short.len() == b.1) {
                ambiguous = true;
            }
        }
    }
    best.filter(|_| !ambiguous).map(|b| b.0)
}

struct Judged {
    verdict: &'static str,
    percent: Option<f64>,
    note: String,
}

fn judge(
    model: &str,
    decision: Decision,
    all: &[Candidate],
    used: usize,
    asked: usize,
    cutoff: f64,
) -> Judged {
    let say = |verdict, percent, note: String| Judged {
        verdict,
        percent,
        note,
    };
    let Some(top) = all.first() else {
        return say(
            "unsure",
            None,
            match decision {
                Decision::NotModel => "The number pattern falls outside the reference distribution. No ranking is available.".into(),
                _ => format!("Only {used} of {asked} answers were usable. Check the round details."),
            },
        );
    };
    if decision == Decision::Scored && (asked != PROMPTS || used != PROMPTS || top.p.is_none()) {
        return say(
            "unsure",
            None,
            "A calibrated ranking needs three usable answers and matching reference data.".into(),
        );
    }
    let Some(sure) = top.p.filter(|_| decision == Decision::Scored) else {
        if used == asked && asked < PROMPTS {
            let fits = if find_id(all.iter().map(|c| c.id.as_str()), model).is_some() {
                top.name.clone()
            } else {
                format!("{}. Dubias has no fingerprint for {model}", top.name)
            };
            return say(
                "unsure",
                None,
                format!(
                    "The closest match is {fits}. Send {PROMPTS} prompts for a calibrated ranking."
                ),
            );
        }
        return say("unsure", None, format!("Only {used} of {asked} answers could be used. The closest match is {}, but that is not enough to be sure.", top.name));
    };
    if all
        .get(1)
        .and_then(|c| c.p)
        .is_some_and(|second| second >= sure)
    {
        return say("unsure", None, "The leading fingerprints are tied.".into());
    }
    let named = find_id(all.iter().map(|c| c.id.as_str()), model);
    // The current bank has no independent Sol 6.1 row. Retire this exception
    // automatically once the bank contains both variants.
    let shared = ["gpt-6-astra", "gpt-6.1-sol"];
    if find_id(shared.into_iter(), model).is_some()
        && !all.iter().any(|c| plain(&c.id) == "gpt-6-1-sol")
        && plain(&top.id) == "gpt-6-astra"
        && sure >= cutoff
    {
        return say("shared", None, "GPT-6 Astra and GPT-6.1 Sol overlap in this reference set. The exact variant is unresolved.".into());
    }
    let Some(id) = named else {
        return say(
            "unlisted",
            None,
            format!(
                "Dubias has no fingerprint for {model} yet. The closest one it knows is {}.",
                top.name
            ),
        );
    };
    let mine = all.iter().find(|c| c.id == id).unwrap_or(top);
    let p = mine.p.unwrap_or(0.0);
    if top.id == id && p >= cutoff {
        return say("real", Some(p), format!("The answers fit {}.", mine.name));
    }
    if top.id != id && sure >= cutoff {
        if find_id(std::iter::once(id), &top.id).is_some() {
            return say("unsure", None, format!("The closest entry is {}. These release labels are too similar for an exact verdict.", top.name));
        }
        return say(
            "fake",
            Some(p),
            format!("The answers more closely fit {}. Recheck with fresh prompts before drawing conclusions.", top.name),
        );
    }
    say(
        "unsure",
        Some(p),
        format!(
            "Too close to call between {} and others. Run it again.",
            top.name
        ),
    )
}

fn capped(text: &str, expected: u64) -> Vec<u32> {
    let mut n = lmfpd::parse_numbers(text);
    n.truncate(expected as usize);
    n
}

async fn score(d: Arc<Detector>, outputs: Vec<Output>) -> Result<Analysis, String> {
    tokio::task::spawn_blocking(move || {
        d.analyze(&outputs, outputs.len() == PROMPTS)
            .map_err(|e| e.to_string())
    })
    .await
    .unwrap_or_else(|_| Err("The answers could not be scored.".into()))
}

// ---------------------------------------------------------------------------
// Running checks
// ---------------------------------------------------------------------------

struct Job {
    target: Target,
    auto: bool,
    pace: Pace,
    cfg: Arc<crate::config::ProxyConfig>,
    control: throttle::Control,
}

fn current(state: &AppState, cfg: &crate::config::ProxyConfig, pid: &str, auto: bool) -> bool {
    (!auto || state.config_snapshot().dubias == cfg.dubias)
        && state.current_probes(pid, cfg).is_some()
}

fn enqueue(
    state: &Arc<AppState>,
    cfg: Arc<crate::config::ProxyConfig>,
    targets: Vec<Target>,
    auto: bool,
    pace: Pace,
) {
    let start = {
        let mut h = hub();
        let idle = h.queue.is_empty() && h.run.is_none();
        for t in targets {
            let same = |r: &Record| r.pid == t.pid && r.model == t.model;
            if h.queue.iter().any(|q| q.target == t)
                || h.run.as_ref().is_some_and(same)
                || h.queue.len() >= 60
            {
                continue;
            }
            let Some(entry) = cfg.providers.get(&t.pid) else {
                continue;
            };
            let control = throttle::Control::new(&t.pid, entry, pace.plan());
            h.queue.push_back(Job {
                target: t,
                auto,
                pace,
                cfg: cfg.clone(),
                control,
            });
        }
        // Claim the slot now, so two quick clicks cannot start two loops.
        let start = idle && !h.queue.is_empty();
        if start {
            h.run = Some(Record::default());
        }
        start
    };
    tell(state);
    if start {
        let state = state.clone();
        tokio::spawn(async move { work(state).await });
    }
}

// Pop and mark the worker idle under the same lock, then release it
// before doing any network or detector work.
fn next_check() -> Option<(Job, watch::Receiver<u64>)> {
    let mut h = hub();
    let next = h.queue.pop_front();
    if next.is_none() {
        h.run = None;
    }
    next.map(|job| (job, stopper(false).subscribe()))
}

async fn work(state: Arc<AppState>) {
    let mut detector: Option<Arc<Detector>> = None;
    let mut load_error = None;
    while let Some((
        Job {
            target: t,
            auto,
            pace,
            cfg,
            control,
        },
        stop,
    )) = next_check()
    {
        if !current(&state, &cfg, &t.pid, auto) {
            continue;
        }
        let entry = cfg.providers.get(&t.pid);
        let mut r = Record {
            id: hub().new_id(),
            kind: "verify".into(),
            auto,
            audit: Some(pace.plan()),
            pacing: Some(control.report()),
            provider: resolve_provider_display_name(&t.pid, entry),
            pid: t.pid.clone(),
            model: t.model.clone(),
            ..Default::default()
        };
        hub().run = Some(r.clone());
        tell(&state);
        if !pace.audit.only && detector.is_none() && load_error.is_none() {
            match load(&state, false).await {
                Ok(d) => detector = Some(d),
                Err(e) => load_error = Some(e),
            }
        }
        // Stopped while the data was loading.
        if stop.has_changed().unwrap_or(false) || !current(&state, &cfg, &t.pid, auto) {
            continue;
        }
        let started = Instant::now();
        if pace.audit.only {
            r.verdict = "audit".into();
            r.note = "Capability checks only. No fingerprint verdict requested.".into();
            r.endpoint_hash = crate::updater::sha256_hex(
                normalize_base_url(&cfg.providers[&r.pid].base_url).as_bytes(),
            );
        } else if let Some(d) = detector.clone() {
            if !verify(&state, d, &cfg, &mut r, pace, (&stop, &control)).await {
                continue;
            }
        } else {
            r.verdict = "failed".into();
            r.note = load_error.clone().unwrap_or_default();
        }
        if r.verdict != "failed" && !r.rounds.iter().any(|round| round.verdict == "failed") {
            audit::run(&state, &cfg, &mut r, pace.plan(), &stop, &control).await;
        }
        if !stop.has_changed().unwrap_or(false) && current(&state, &cfg, &t.pid, auto) {
            r.ms = started.elapsed().as_millis() as u64;
            r.pacing = Some(control.report());
            hub().keep(r.clone());
            done(&state, &r);
        }
    }
    tell(&state);
}

/// Discard the report if stopped or if the destination changed during the run.
async fn verify(
    state: &Arc<AppState>,
    d: Arc<Detector>,
    cfg: &crate::config::ProxyConfig,
    r: &mut Record,
    pace: Pace,
    budget: (&watch::Receiver<u64>, &throttle::Control),
) -> bool {
    let (stop, control) = budget;
    let Some(entry) = cfg.providers.get(&r.pid) else {
        return false;
    };
    r.data = d.built_at().to_string();
    r.audit = Some(pace.plan());
    r.initial_rounds = pace.rounds;
    r.planned_rounds = pace.rounds;
    r.endpoint_hash = crate::updater::sha256_hex(normalize_base_url(&entry.base_url).as_bytes());
    let began = Instant::now();
    let mut samples = Vec::new();
    while r.rounds.len() < r.planned_rounds {
        if stop.has_changed().unwrap_or(false) || !current(state, cfg, &r.pid, r.auto) {
            return false;
        }
        // Generate three fresh challenges per round, then run the independent
        // requests as one wave. Extension is decided only after the initial wave.
        let wave = Pace {
            prompts: pace.prompts * (r.planned_rounds - r.rounds.len()),
            ..pace
        };
        let Some(outputs) = gather(state, cfg, entry, r, wave, stop, control).await else {
            return false;
        };
        if outputs.len() != wave.prompts {
            r.rounds.push(Round::failed(r.note.clone()));
            break;
        }
        let mut outputs = outputs.into_iter();
        let mut failed = false;
        for round_samples in r.samples.chunks_mut(pace.prompts) {
            let answers = outputs.by_ref().take(pace.prompts).collect();
            let round = if round_samples.iter().all(|s| s.state == "failed") {
                Round::failed(
                    round_samples
                        .first()
                        .map(|s| s.error.clone())
                        .unwrap_or_default(),
                )
            } else {
                match score(d.clone(), answers).await {
                    Ok(a) => Round::ranked(&r.model, round_samples, &a, pace.audit.cutoff()),
                    Err(e) => Round::failed(e),
                }
            };
            if stop.has_changed().unwrap_or(false) || !current(state, cfg, &r.pid, r.auto) {
                return false;
            }
            failed |= round.verdict == "failed";
            r.rounds.push(round);
        }
        samples.append(&mut r.samples);
        if failed {
            break;
        }
        if r.rounds.len() == pace.rounds && pace.audit.extend_to > pace.rounds {
            // Exclude repeated sequences before testing the trigger, then recompute
            // from all samples once, without carrying forward single-round scores.
            let mut initial = r.clone();
            initial.samples.clone_from(&samples);
            let mut h = hub();
            h.read();
            summarize(&mut initial, &h.history);
            if pace.audit.extend(&initial.rounds) {
                r.planned_rounds = pace.audit.extend_to;
            }
        }
    }
    r.samples = samples;
    r.ms = began.elapsed().as_millis() as u64;
    let mut h = hub();
    h.read();
    summarize(r, &h.history);
    true
}

/// Return the original answers to the detector. Only numbers and bounded
/// metadata are persisted. None means the user stopped the run.
async fn gather(
    state: &Arc<AppState>,
    cfg: &crate::config::ProxyConfig,
    entry: &ProviderEntry,
    r: &mut Record,
    pace: Pace,
    stop: &watch::Receiver<u64>,
    control: &throttle::Control,
) -> Option<Vec<Output>> {
    let mut asks = Vec::<Challenge>::with_capacity(pace.prompts);
    for first in (0..pace.prompts).step_by(PROMPTS) {
        match lmfpd::generate_challenges((pace.prompts - first).min(PROMPTS)) {
            Ok(challenges) => asks.extend(challenges),
            Err(e) => {
                r.verdict = "failed".into();
                r.note = e.to_string();
                return Some(vec![]);
            }
        }
    }
    r.samples = asks
        .iter()
        .map(|c| SampleInfo {
            state: "waiting".into(),
            expected: c.expected_count,
            ..Default::default()
        })
        .collect();
    hub().run = Some(r.clone());
    tell(state);
    let id = r.id;
    let auto = r.auto;
    let jobs = asks.iter().enumerate().map(|(i, c)| {
        let (stop, model, pid) = (stop.clone(), r.model.clone(), r.pid.clone());
        async move {
            if stop.has_changed().unwrap_or(false) || !current(state, cfg, &pid, auto) {
                return None;
            }
            let t0 = Instant::now();
            let mut last = Instant::now();
            let got = ask(
                state,
                &pid,
                Question {
                    entry,
                    model: &model,
                    prompt: &c.prompt,
                    max: 8192,
                },
                Extra {
                    agent: pace.audit.agent,
                    execution: pace.audit.execution,
                    control: Some(control.clone()),
                    schedule: auto.then(|| cfg.dubias.clone()),
                    ..Default::default()
                },
                stop,
                |reply| {
                    if last.elapsed() < Duration::from_millis(250) {
                        return;
                    }
                    last = Instant::now();
                    note_sample(
                        state,
                        control,
                        id,
                        i,
                        SampleInfo {
                            state: "writing".into(),
                            count: capped(&reply.text, c.expected_count).len(),
                            expected: c.expected_count,
                            ms: t0.elapsed().as_millis() as u64,
                            ..Default::default()
                        },
                    );
                },
            )
            .await;
            let mut s = SampleInfo {
                expected: c.expected_count,
                ms: t0.elapsed().as_millis() as u64,
                ..Default::default()
            };
            s.prompt_hash = crate::updater::sha256_hex(c.prompt.as_bytes());
            let text = match got {
                Ok(reply) => {
                    s.reported = reply.reported;
                    s.protocol = reply.api.map(Api::label).unwrap_or_default().into();
                    s.finish = reply.finish;
                    s.foreign_fields = reply.foreign_fields;
                    s.usage = reply.usage;
                    if let Some(problem) = reply.problem {
                        s.state = "failed".into();
                        s.error = problem.into();
                        String::new()
                    } else {
                        s.read_numbers(&reply.text);
                        s.state = "done".into();
                        reply.text
                    }
                }
                Err(e) => {
                    s.state = "failed".into();
                    s.error = e;
                    String::new()
                }
            };
            note_sample(state, control, id, i, s.clone());
            Some((
                s,
                Output {
                    text,
                    expected_count: c.expected_count,
                },
            ))
        }
    });
    let at_once = pace.prompts.min(throttle::MAX);
    let jobs: Vec<_> = jobs.collect();
    let got: Vec<_> = futures_util::stream::iter(jobs)
        .buffered(at_once)
        .collect()
        .await;
    if stop.has_changed().unwrap_or(false) {
        return None;
    }
    let (samples, outputs) = got
        .into_iter()
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .unzip();
    r.samples = samples;
    Some(outputs)
}

fn note_sample(state: &AppState, control: &throttle::Control, id: i64, i: usize, s: SampleInfo) {
    {
        let mut h = hub();
        let Some(run) = h.run.as_mut().filter(|r| r.id == id) else {
            return;
        };
        run.pacing = Some(control.report());
        let Some(slot) = run.samples.get_mut(i) else {
            return;
        };
        *slot = SampleInfo {
            numbers: Vec::new(),
            ..s
        };
    }
    tell(state);
}

fn done(state: &AppState, r: &Record) {
    state.emit_event("dubias_done", serde_json::to_value(r).unwrap_or_default());
    if r.auto {
        let title = match r.verdict.as_str() {
            "real" => format!("Fingerprint consistent with {}", r.model),
            "fake" => format!("Fingerprint differs from {}", r.model),
            "mixed" => format!("Mixed evidence for {}", r.model),
            "failed" => format!("Could not verify {}", r.model),
            _ => return,
        };
        crate::notices::say(
            r.verdict == "real",
            &title,
            &format!("{}: {}", r.provider, r.note),
            &r.pid,
        );
    }
}

/// The provider and model the tools are using now.
fn in_use(state: &AppState) -> Option<Target> {
    let cfg = state.config_snapshot();
    let codex = crate::wiring::read_codex_root_value("model", "");
    if let Some((agg_pid, agg_model)) = crate::aggregation::resolve(&cfg, codex.trim()) {
        if agg_pid != crate::auth_import::CODEX
            && cfg
                .providers
                .get(agg_pid)
                .is_some_and(|e| e.relay_key().is_some())
        {
            return Some(Target {
                pid: agg_pid.to_string(),
                model: agg_model.to_string(),
            });
        }
    }
    let (pid, entry, _) = resolve_active_provider(&cfg, None)?;
    if pid == crate::auth_import::CODEX || entry.relay_key().is_none() {
        return None;
    }
    let listed = state
        .probe_states
        .lock()
        .ok()?
        .get(&pid)
        .map(|p| p.models.clone())
        .unwrap_or_default();
    let codex_clean = if codex.trim().starts_with("exo/") {
        String::new()
    } else {
        codex
    };
    let model = [codex_clean, entry.default_model.clone()]
        .into_iter()
        .map(|m| m.trim().to_string())
        .find(|m| !m.is_empty() && (listed.is_empty() || listed.contains(m)))
        .or_else(|| listed.first().cloned())?;
    Some(Target { pid, model })
}

pub fn start(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut last = in_use(&state);
        // Stopping or shredding a report must not requeue it on the next tick.
        let mut attempted = HashMap::<Target, i64>::new();
        loop {
            tokio::time::sleep(Duration::from_secs(20)).await;
            let cfg = state.config_snapshot();
            let plan = &cfg.dubias;
            let now = in_use(&state);
            let switched = now.is_some() && now != last;
            last = now.clone().or(last);
            let Some(pace) = plan.pace() else {
                continue;
            };
            let targets = if plan.watch.is_empty() || (switched && plan.on_switch) {
                now.into_iter().collect()
            } else {
                plan.watch.iter().take(20).cloned().collect::<Vec<_>>()
            };
            let at = Utc::now().timestamp_millis();
            let due = at - plan.hours.clamp(1, 720) as i64 * 3_600_000;
            attempted.retain(|_, previous| *previous > due);
            let old: Vec<Target> = {
                let mut h = hub();
                h.read();
                targets
                    .into_iter()
                    .filter(|t| {
                        if switched && plan.on_switch {
                            return true;
                        }
                        if attempted.contains_key(t) {
                            return false;
                        }
                        !h.history.iter().any(|r| {
                            r.kind == "verify"
                                && r.id > due
                                && r.pid == t.pid
                                && r.model == t.model
                                && r.audit.unwrap_or_default() == pace.audit
                                && (r.auto
                                    || (r.initial_rounds >= pace.rounds
                                        && r.samples.len() >= PROMPTS))
                        })
                    })
                    .collect()
            };
            if !old.is_empty() {
                attempted.extend(old.iter().cloned().map(|t| (t, at)));
                enqueue(&state, cfg, old, true, pace);
            }
        }
    });
}

// ---------------------------------------------------------------------------
// HTTP
// ---------------------------------------------------------------------------

type App = State<Arc<AppState>>;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/_api/dubias", get(api_snapshot))
        .route("/_api/dubias/launchers", get(launchers::available))
        .route("/_api/dubias/load", post(api_load))
        .route("/_api/dubias/run", post(api_run))
        .route("/_api/dubias/stop", post(api_stop))
        .route("/_api/dubias/prompts", post(api_prompts))
        .route("/_api/dubias/score", post(api_score))
        .route("/_api/dubias/ask", post(api_ask))
        .route("/_api/dubias/rate", post(api_rate))
        .route("/_api/dubias/delete", post(api_delete))
        .route(
            "/_api/dubias/image",
            post(api_image).layer(DefaultBodyLimit::max(20 << 20)),
        )
}

async fn api_snapshot(State(state): App) -> Json<Value> {
    let now = in_use(&state);
    let mut h = hub();
    h.read();
    if h.engine.state == "none" && h.engine.models.is_empty() {
        if let Some((built_at, models)) = read_models() {
            h.engine.state = "ready";
            h.engine.built_at = built_at;
            h.engine.models = models;
        }
    }
    Json(json!({
        "ok": true, "engine": engine_json(&h.engine, true), "in_use": now, "run": h.run, "ask": h.ask,
        "queue": h.queue.iter().map(|q| &q.target).collect::<Vec<_>>(), "history": h.history,
    }))
}

async fn api_load(State(state): App) -> Json<Value> {
    let busy = {
        let h = hub();
        h.engine.state == "loading" || h.run.is_some()
    };
    if busy {
        return Json(json!({ "ok": true }));
    }
    match load(&state, true).await {
        Ok(_) => Json(json!({ "ok": true })),
        Err(e) => Json(json!({ "ok": false, "message": e })),
    }
}

#[derive(Deserialize)]
struct RunReq {
    targets: Vec<Target>,
    /// 1, 2 or 3.
    #[serde(default)]
    prompts: Option<usize>,
    #[serde(default)]
    one_by_one: bool,
    #[serde(default)]
    rounds: Option<usize>,
    #[serde(default)]
    audit: Option<AuditPlan>,
}

async fn api_run(State(state): App, Json(req): Json<RunReq>) -> Json<Value> {
    let cfg = state.config_snapshot();
    let targets: Vec<Target> = req
        .targets
        .into_iter()
        .filter(|t| cfg.providers.contains_key(&t.pid) && !t.model.trim().is_empty())
        .collect();
    if targets.is_empty() {
        return Json(json!({ "ok": false, "message": "Pick a provider and a model first." }));
    }
    let pace = Pace {
        prompts: req.prompts.unwrap_or(PROMPTS),
        one_by_one: req.one_by_one,
        rounds: req.rounds.unwrap_or(1),
        audit: req.audit.unwrap_or_default(),
    };
    if !pace.audit.valid(pace.prompts, pace.rounds)
        || (req.audit.is_none() && !matches!(pace.rounds, 1 | 3 | 5))
        || targets.len() > 60
    {
        return Json(
            json!({ "ok": false, "message": "Check the audit settings, pass limits and target count (up to 60). Multiple rounds require three prompts." }),
        );
    }
    enqueue(&state, cfg, targets, false, pace);
    Json(json!({ "ok": true }))
}

#[derive(Deserialize)]
struct StopReq {
    #[serde(default)]
    ask: bool,
}

async fn api_stop(State(state): App, Json(req): Json<StopReq>) -> Json<Value> {
    if !req.ask {
        hub().queue.clear();
    }
    stopper(req.ask).send_modify(|n| *n += 1);
    tell(&state);
    Json(json!({ "ok": true }))
}

async fn api_prompts() -> Json<Value> {
    match lmfpd::generate_challenges(PROMPTS) {
        Ok(c) => Json(json!({ "ok": true, "prompts": c })),
        Err(e) => Json(json!({ "ok": false, "message": e.to_string() })),
    }
}

#[derive(Deserialize)]
struct ScoreReq {
    model: String,
    source: String,
    replies: Vec<Output>,
    #[serde(default)]
    threshold: Option<u8>,
}

async fn api_score(State(state): App, Json(req): Json<ScoreReq>) -> Json<Value> {
    let mut plan = AuditPlan::default();
    if let Some(threshold) = req.threshold {
        if !(50..=100).contains(&threshold) {
            return Json(json!({"ok":false, "message":"Use a cutoff of 50 to 100%."}));
        }
        plan.threshold = threshold;
    }
    if req
        .replies
        .iter()
        .any(|o| !(292..=332).contains(&o.expected_count))
    {
        return Json(
            json!({ "ok": false, "message": "Paste answers for the generated challenges (292 to 332 numbers)." }),
        );
    }
    if req.replies.is_empty() || req.replies.len() > PROMPTS || req.model.trim().is_empty() {
        return Json(
            json!({ "ok": false, "message": "Name the model and paste at least one answer." }),
        );
    }
    let d = match load(&state, false).await {
        Ok(d) => d,
        Err(e) => return Json(json!({ "ok": false, "message": e })),
    };
    let mut r = Record {
        id: hub().new_id(),
        kind: "paste".into(),
        provider: Some(req.source.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or("Pasted answers")
            .chars()
            .take(60)
            .collect(),
        model: req.model.trim().chars().take(100).collect(),
        data: d.built_at().to_string(),
        ..Default::default()
    };
    r.samples = req
        .replies
        .iter()
        .map(|o| {
            let mut s = SampleInfo {
                state: "done".into(),
                expected: o.expected_count,
                ..Default::default()
            };
            s.read_numbers(&o.text);
            s
        })
        .collect();
    r.planned_rounds = 1;
    r.audit = Some(plan);
    match score(d, req.replies).await {
        Ok(a) => r
            .rounds
            .push(Round::ranked(&r.model, &mut r.samples, &a, plan.cutoff())),
        Err(e) => return Json(json!({ "ok": false, "message": e })),
    }
    summarize(&mut r, &[]);
    hub().keep(r.clone());
    done(&state, &r);
    Json(json!({ "ok": true, "record": r }))
}

#[derive(Deserialize)]
struct AskReq {
    pid: String,
    model: String,
    prompt: String,
    #[serde(default)]
    effort: String,
    #[serde(default)]
    against: Vec<Target>,
    #[serde(default)]
    agent: Agent,
    #[serde(default)]
    execution: plan::Execution,
}

/// The model makers' own API addresses.
fn is_official(base_url: &str) -> bool {
    const HOSTS: [&str; 14] = [
        "api.openai.com",
        "api.anthropic.com",
        "generativelanguage.googleapis.com",
        "api.x.ai",
        "api.deepseek.com",
        "api.moonshot.ai",
        "api.moonshot.cn",
        "open.bigmodel.cn",
        "api.z.ai",
        "dashscope.aliyuncs.com",
        "dashscope-intl.aliyuncs.com",
        "api.mistral.ai",
        "api.minimax.io",
        "api.minimaxi.com",
    ];
    HOSTS.contains(&crate::config::extract_host(base_url).as_str())
}

/// Sends the prompt of `r` and fills in the answer. `side` 0 is the first model, the others follow.
async fn answer(
    state: Arc<AppState>,
    entry: ProviderEntry,
    mut r: Record,
    side: usize,
    stop: watch::Receiver<u64>,
) -> Record {
    let t0 = Instant::now();
    let mut last = Instant::now();
    let mut first = 0;
    let (mut text, mut thinking) = (String::new(), String::new());
    let id = r.id;
    let control = throttle::Control::new(&r.pid, &entry, r.audit.unwrap_or_default());
    let extra = Extra {
        details: true,
        effort: r.effort.clone(),
        agent: r.audit.unwrap_or_default().agent,
        execution: r.audit.unwrap_or_default().execution,
        control: Some(control.clone()),
        ..Default::default()
    };
    let question = Question {
        entry: &entry,
        model: &r.model,
        prompt: &r.prompt,
        max: 32000,
    };
    let got = ask(&state, &r.pid, question, extra, stop, |reply| {
        if first == 0 && !reply.text.is_empty() {
            first = t0.elapsed().as_millis() as u64;
        }
        if last.elapsed() >= Duration::from_millis(120) {
            last = Instant::now();
            text.clone_from(&reply.text);
            thinking.clone_from(&reply.thinking);
            if let Some(a) = hub().ask.as_mut() {
                if let Some(a) = if side == 0 {
                    Some(a)
                } else {
                    a.rivals.get_mut(side - 1)
                } {
                    a.output.clone_from(&reply.text);
                    a.thinking.clone_from(&reply.thinking);
                }
            }
            state.emit_event(
                "dubias_text",
                json!({ "id": id, "side": side, "text": reply.text, "thinking": reply.thinking }),
            );
        }
    })
    .await;
    r.ms = t0.elapsed().as_millis() as u64;
    r.first_ms = first;
    r.pacing = Some(control.report());
    match got {
        Ok(reply) => {
            r.verdict = "done".into();
            r.output = reply.text.chars().take(200_000).collect();
            r.thinking = reply.thinking.trim().chars().take(100_000).collect();
            r.usage = reply.usage;
            r.reported = reply.reported;
            if reply.plain && !r.effort.is_empty() {
                r.effort.clear();
                r.note = "This provider does not accept an effort setting, so the model ran on its default.".into();
            }
        }
        Err(e) => {
            r.verdict = "failed".into();
            r.output = text;
            r.thinking = thinking;
            r.note = e;
        }
    }
    state.emit_event(
        "dubias_side",
        json!({ "id": id, "side": side, "record": r }),
    );
    r
}

async fn api_ask(State(state): App, Json(req): Json<AskReq>) -> Json<Value> {
    let cfg = state.config_snapshot();
    let Some(entry) = cfg.providers.get(&req.pid).cloned() else {
        return Json(json!({ "ok": false, "message": "Pick a provider first." }));
    };
    if req.prompt.trim().is_empty() || req.model.trim().is_empty() {
        return Json(json!({ "ok": false, "message": "Pick a model and write a prompt first." }));
    }
    let mut against = Vec::new();
    for t in req.against {
        match cfg.providers.get(&t.pid).cloned() {
            Some(e) if !t.model.trim().is_empty() => against.push((t, e)),
            _ => {
                return Json(
                    json!({ "ok": false, "message": "A provider to compare with is gone, or has no model. Pick another one." }),
                )
            }
        }
    }
    if against.len() > MAX_RIVALS {
        return Json(
            json!({ "ok": false, "message": format!("Compare up to {} models at a time.", MAX_RIVALS + 1) }),
        );
    }
    let effort = Some(req.effort)
        .filter(|e| matches!(e.as_str(), "low" | "medium" | "high" | "xhigh"))
        .unwrap_or_default();
    let prompt: String = req.prompt.trim().chars().take(8000).collect();
    let r = {
        let mut h = hub();
        if h.ask.is_some() {
            return Json(json!({ "ok": false, "message": "One prompt is still running." }));
        }
        let id = h.new_id();
        let blank = |pid: &str, model: &str, e: &ProviderEntry| Record {
            id,
            kind: "ask".into(),
            audit: Some(AuditPlan {
                agent: req.agent,
                execution: req.execution,
                ..Default::default()
            }),
            provider: resolve_provider_display_name(pid, Some(e)),
            pid: pid.to_string(),
            model: model.trim().to_string(),
            official: is_official(&e.base_url),
            effort: effort.clone(),
            prompt: prompt.clone(),
            ..Default::default()
        };
        let mut r = blank(&req.pid, &req.model, &entry);
        r.rivals = against
            .iter()
            .map(|(t, e)| blank(&t.pid, &t.model, e))
            .collect();
        h.ask = Some(r.clone());
        r
    };
    let reply = json!({ "ok": true, "record": r });
    // Listening starts here, so a Stop right after the click is not missed.
    let stop = stopper(true).subscribe();
    tokio::spawn(async move {
        let mut mine = r;
        let rivals = std::mem::take(&mut mine.rivals)
            .into_iter()
            .zip(against)
            .enumerate();
        let others: Vec<_> = rivals
            .map(|(i, (r, (_, e)))| answer(state.clone(), e, r, i + 1, stop.clone()))
            .collect();
        let first = answer(state.clone(), entry, mine, 0, stop);
        let (mut r, rivals) = tokio::join!(first, futures_util::future::join_all(others));
        r.rivals = rivals;
        hub().ask = None;
        hub().keep(r.clone());
        done(&state, &r);
    });
    Json(reply)
}

#[derive(Deserialize)]
struct RateReq {
    id: i64,
    good: Option<bool>,
}

async fn api_rate(Json(req): Json<RateReq>) -> Json<Value> {
    let mut h = hub();
    h.read();
    if let Some(r) = h.history.iter_mut().find(|r| r.id == req.id) {
        r.good = req.good;
        h.write();
    }
    Json(json!({ "ok": true }))
}

#[derive(Deserialize)]
struct DeleteReq {
    ids: Vec<i64>,
}

async fn api_delete(Json(req): Json<DeleteReq>) -> Json<Value> {
    let mut h = hub();
    h.read();
    h.history.retain(|r| !req.ids.contains(&r.id));
    h.write();
    Json(json!({ "ok": true }))
}

#[derive(Deserialize)]
struct ImageReq {
    name: String,
}

/// Saves a report picture into Downloads and returns where it went.
async fn api_image(Query(q): Query<ImageReq>, body: Bytes) -> Json<Value> {
    if !body.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Json(json!({ "ok": false, "message": "That is not a picture." }));
    }
    let name: String = q
        .name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                c
            } else {
                '-'
            }
        })
        .take(80)
        .collect();
    let dir = dirs::download_dir()
        .unwrap_or_else(data_dir)
        .join("Exo reports");
    let path = dir.join(format!("{}.png", name.trim_matches(['-', '.'])));
    match std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, &body)) {
        Ok(_) => Json(json!({ "ok": true, "path": path.display().to_string() })),
        Err(_) => Json(json!({ "ok": false, "message": "The picture could not be saved." })),
    }
}

#[cfg(test)]
#[path = "dubias_run_tests.rs"]
mod run_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn c(id: &str, family: &str, p: f64) -> Candidate {
        Candidate {
            id: id.into(),
            name: id.into(),
            family: family.into(),
            p: Some(p),
        }
    }

    #[test]
    fn finds_the_fingerprint_for_a_provider_name() {
        let ids = [
            "claude-opus-5",
            "claude-opus-5.5",
            "gpt-6-astra",
            "gpt-6.3-astra",
            "gemini-3.1-pro-preview",
            "deepseek-v4-flash",
            "deepseek-v4-flash-0731",
            "gpt-5.4",
        ];
        let find = |m| find_id(ids.iter().copied(), m);
        assert_eq!(find("claude-opus-5-5"), Some("claude-opus-5.5"));
        assert_eq!(
            find("anthropic/claude-opus-5.5:free"),
            Some("claude-opus-5.5")
        );
        assert_eq!(find("claude-opus-5-20260814"), Some("claude-opus-5"));
        assert_eq!(find("claude-opus-5-5-thinking"), Some("claude-opus-5.5"));
        assert_eq!(find("gemini-3.1-pro"), Some("gemini-3.1-pro-preview"));
        assert_eq!(find("deepseek-v4-flash"), Some("deepseek-v4-flash"));
        assert_eq!(find("GPT-6.1-Sol"), None);
        assert_eq!(find("gpt-5.4-mini"), None);
        assert_eq!(find("gpt-6"), None);
    }

    #[test]
    fn verdicts() {
        let s = Decision::Scored;
        let j = |m, all: &[Candidate]| judge(m, s, all, 3, 3, SURE).verdict;
        assert_eq!(
            j("a-1", &[c("a-1", "A", 0.96), c("b-1", "B", 0.02)]),
            "real"
        );
        assert_eq!(
            j("a-1", &[c("b-1", "B", 0.96), c("a-1", "A", 0.02)]),
            "fake"
        );
        assert_eq!(
            j("a-1", &[c("a-1", "A", 0.5), c("b-1", "B", 0.4)]),
            "unsure"
        );
        assert_eq!(j("z-9", &[c("b-1", "B", 0.96)]), "unlisted");
        assert_eq!(
            judge("a-1", Decision::NotModel, &[], 3, 3, SURE).verdict,
            "unsure"
        );
        // Fewer prompts name the closest model, and never call one real or fake.
        let near = |m: &str, used, asked| {
            let j = judge(
                m,
                Decision::Partial,
                &[
                    Candidate {
                        p: None,
                        ..c("a-1", "A", 0.0)
                    },
                    Candidate {
                        p: None,
                        ..c("b-1", "B", 0.0)
                    },
                ],
                used,
                asked,
                SURE,
            );
            assert_eq!((j.verdict, j.percent), ("unsure", None));
            j.note
        };
        assert!(near("a-1", 1, 1).starts_with("The closest match is a-1. Send 3"));
        assert!(near("b-1", 2, 2).starts_with("The closest match is a-1. Send 3"));
        assert!(near("z-9", 2, 2).contains("no fingerprint for z-9"));
        assert!(near("a-1", 1, 3).starts_with("Only 1 of 3 answers"));
    }

    #[test]
    fn older_comparisons_are_still_shown() {
        let old = json!({ "id": 1, "kind": "ask", "provider": "A", "rival": { "provider": "B", "model": "m" } });
        let mut h = Hub {
            engine: Engine::default(),
            queue: VecDeque::new(),
            run: None,
            ask: None,
            history: Vec::new(),
            loaded: false,
            last_id: 0,
        };
        h.take_in(&serde_json::to_vec(&vec![old]).unwrap());
        assert_eq!(
            (
                h.history[0].rivals.len(),
                h.history[0].rivals[0].provider.as_str()
            ),
            (1, "B")
        );
        // Saved the new way, it is not doubled when read again.
        let saved = serde_json::to_vec(&h.history).unwrap();
        h.take_in(&saved);
        assert_eq!(h.history[0].rivals.len(), 1);
    }

    #[test]
    fn knows_the_makers_own_addresses() {
        assert!(is_official("https://api.anthropic.com/v1"));
        assert!(!is_official("https://api.anthropic.com.relay.example/v1"));
        assert!(!is_official("https://relay.example/api.openai.com"));
    }

    #[test]
    fn reads_all_four_streams() {
        let run = |api, lines: &[&str]| {
            let mut r = Reply::default();
            lines.iter().for_each(|l| event(api, l, &mut r).unwrap());
            (r.text, r.reported, r.done)
        };
        let want = ("1, 2".to_string(), "m".to_string(), true);
        assert_eq!(
            run(
                Api::Chat,
                &[
                    r#"{"model":"m","choices":[{"delta":{"content":"1, "}}]}"#,
                    r#"{"model":"m","choices":[{"delta":{"content":"2"}}]}"#,
                    r#"{"choices":[],"usage":{}}"#,
                    "[DONE]"
                ]
            ),
            want
        );
        assert_eq!(
            run(
                Api::Responses,
                &[
                    r#"{"type":"response.output_text.delta","delta":"1, 2"}"#,
                    r#"{"type":"response.completed","response":{"model":"m","error":null}}"#
                ]
            ),
            want
        );
        assert_eq!(
            run(
                Api::Messages,
                &[
                    r#"{"type":"message_start","message":{"model":"m"}}"#,
                    r#"{"type":"content_block_delta","delta":{"type":"text_delta","text":"1, 2"}}"#,
                    r#"{"type":"message_stop"}"#
                ]
            ),
            want
        );
        let mut failed = Reply::default();
        assert!(comparison_line(Api::Chat, "event: error", &mut failed).is_err());
        let private = event(
            Api::Responses,
            r#"{"type":"response.failed","response":{"error":{"message":"fixture-secret"}}}"#,
            &mut failed,
        )
        .unwrap_err();
        assert!(!private.contains("fixture-secret"));
        let mut gemini = Reply::default();
        for part in [
            r#"{"modelVersion":"m","candidates":[{"content":{"parts":[{"text":"note","thought":true},{"text":"1, "}]}}]}"#,
            r#"{"candidates":[{"content":{"parts":[{"text":"2"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":4,"thoughtsTokenCount":2}}"#,
        ] {
            event(Api::Gemini, part, &mut gemini).unwrap();
        }
        assert_eq!((gemini.text, gemini.reported, gemini.done), want);
        assert_eq!(gemini.thinking, "note");
        assert_eq!(
            gemini.usage,
            Usage {
                input: 10,
                output: 4,
                thinking: 2
            }
        );
        let mut r = Reply::default();
        for l in [
            r#"{"choices":[{"delta":{"reasoning_content":"hm "}}]}"#,
            r#"{"choices":[],"usage":{"prompt_tokens":9,"completion_tokens":40,"completion_tokens_details":{"reasoning_tokens":30}}}"#,
        ] {
            event(Api::Chat, l, &mut r).unwrap();
        }
        event(
            Api::Messages,
            r#"{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"yes"}}"#,
            &mut r,
        )
        .unwrap();
        assert_eq!(
            (r.thinking.as_str(), r.usage),
            (
                "hm yes",
                Usage {
                    input: 9,
                    output: 40,
                    thinking: 30
                }
            )
        );
        assert!(event(
            Api::Chat,
            r#"{"error":{"message":"no"}}"#,
            &mut Reply::default()
        )
        .is_err());
    }

    #[test]
    fn styles_avoid_messages_for_openai_and_cache_per_model() {
        let mut entry: ProviderEntry = serde_json::from_value(json!({
            "name": "Omni",
            "base_url": "https://sub.omniai.cc/v1",
            "protocol": "auto"
        }))
        .unwrap();
        assert_eq!(
            styles("omni_test", &entry, "gpt-6.3-astra"),
            vec![Api::Responses]
        );
        entry.stealth_protocol_retry = true;
        let gpt_styles = styles("omni_test", &entry, "gpt-6.3-astra");
        assert_eq!(gpt_styles, vec![Api::Responses, Api::Chat]);
        assert!(!gpt_styles.contains(&Api::Messages));

        let claude_styles = styles("omni_test", &entry, "claude-opus-4-6");
        assert_eq!(claude_styles[0], Api::Messages);

        if let Ok(mut k) = known().lock() {
            k.insert(
                known_key("omni_test", &entry, "claude-opus-4-6"),
                Api::Messages,
            );
            k.insert(known_key("omni_test", &entry, "gpt-6.3-astra"), Api::Chat);
        }
        assert_eq!(styles("omni_test", &entry, "gpt-6.3-astra")[0], Api::Chat);
        entry.base_url = "https://new.example/v1".into();
        assert_eq!(
            styles("omni_test", &entry, "gpt-6.3-astra")[0],
            Api::Responses
        );
        assert_eq!(
            styles("omni_test", &entry, "claude-opus-4-6")[0],
            Api::Messages
        );
    }
}
