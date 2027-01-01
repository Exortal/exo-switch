//! Opt-in capability observations. A diagnostic never adds an identity vote.
//! Send native non-streaming requests: protocol fallback or silently dropping
//! parameters would measure a different feature than the one selected.
use super::*;
use crate::config::ProxyConfig;
use crate::wire::gemini;
use serde_json::Value;

mod classify;
mod profile;
mod safety;
#[cfg(test)]
mod tests;
mod tools;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Observation {
    pub(super) group: String,
    name: String,
    pass: u8,
    pub(super) state: String,
    note: String,
    protocol: String,
    reported: String,
    finish: String,
    usage: Usage,
    requests: usize,
    ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    tokenizer_delta: Option<i64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    choice_history: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    artwork: Option<pelican::Print>,
    execution: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    tokenizer_classification: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    knowledge: Option<knowledge::Report>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    references: Vec<pelican::references::Reference>,
    #[serde(skip_serializing_if = "Option::is_none")]
    wrapper: Option<profile::Wrapper>,
    #[serde(skip_serializing_if = "Option::is_none")]
    behavior: Option<profile::Behavior>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    transport_hints: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    safety: Option<safety::Evidence>,
}

impl Observation {
    fn set(&mut self, state: &str, note: impl Into<String>) {
        self.state = state.into();
        self.note = note.into();
    }
    fn record(&mut self, reply: &Reply) {
        self.reported.clone_from(&reply.reported);
        self.finish.clone_from(&reply.finish);
        self.usage = reply.usage;
    }
}

#[derive(Debug, Clone, Copy)]
enum Check {
    Tools,
    Tokenizer,
    Thinking,
    Pelican,
    Name,
    Cutoff,
    Battery,
    Choice,
    Shape,
    Classify,
    Knowledge,
    Wrapper,
    Behavior,
    Safety,
}

impl Check {
    fn label(self) -> &'static str {
        match self {
            Self::Wrapper => "Wrapper counts",
            Self::Behavior => "Behavioral response profile",
            Self::Safety => "Emulated shell safety",
            Self::Tools => "Forced tool + result",
            Self::Tokenizer => "Input token counts",
            Self::Thinking => "Thinking signals",
            Self::Pelican => "Pelican artwork",
            Self::Name => "Self-identification",
            Self::Cutoff => "Training cutoff",
            Self::Battery => "Five short tasks",
            Self::Choice => "Word choice",
            Self::Shape => "JSON response shape",
            Self::Classify => "Tokenizer classification",
            Self::Knowledge => "Dated knowledge",
        }
    }
    fn key(self) -> &'static str {
        match self {
            Self::Tools => "tools",
            Self::Tokenizer => "tokenizer",
            Self::Classify => "classify",
            Self::Thinking => "thinking",
            Self::Pelican => "pelican",
            Self::Knowledge => "knowledge",
            Self::Wrapper => "wrapper",
            Self::Behavior => "behavior",
            Self::Safety => "safety",
            _ => "extended",
        }
    }
}

struct Session<'a> {
    state: &'a AppState,
    cfg: &'a ProxyConfig,
    target: Target,
    auto: bool,
    stop: &'a watch::Receiver<u64>,
    api: Api,
    agent: Agent,
    plan: AuditPlan,
    references: References,
    requests: usize,
    control: &'a throttle::Control,
    hints: std::collections::BTreeSet<String>,
}
type References = Arc<
    tokio::sync::Mutex<
        HashMap<bool, std::result::Result<Vec<pelican::references::Reference>, &'static str>>,
    >,
>;

#[derive(Debug, PartialEq)]
enum Problem {
    Stop,
    Http(u16),
    Invalid(&'static str),
    Transport,
    Unsupported(&'static str),
    Limited(throttle::Rejection),
    Deferred,
}

impl Problem {
    fn describe(&self) -> (&'static str, String) {
        match self {
            Self::Limited(r) => ("inconclusive", format!("HTTP {}: provider throttled this check; retry budget or wait limit reached.", r.code)),
            Self::Deferred => ("inconclusive", "Provider budget is cooling down or requested a wait over 120 seconds. Run this audit again later.".into()),
            Self::Unsupported(message) => ("unsupported", (*message).into()),
            Self::Http(n @ (404 | 405 | 501)) => {
                ("unsupported", format!("HTTP {n}: endpoint unavailable."))
            }
            Self::Http(n) => ("inconclusive", format!("HTTP {n}: request rejected.")),
            Self::Invalid(message) => ("inconclusive", message.to_string()),
            Self::Transport => (
                "inconclusive",
                "Request timed out or could not complete.".into(),
            ),
            Self::Stop => ("stopped", "Stopped.".into()),
        }
    }
    fn halt(&self) -> bool {
        matches!(
            self,
            Self::Stop
                | Self::Transport
                | Self::Limited(_)
                | Self::Deferred
                | Self::Http(401 | 402 | 403 | 429 | 500 | 502..=504)
        )
    }
}

type Result<T> = std::result::Result<T, Problem>;

impl From<launchers::Error> for Problem {
    fn from(error: launchers::Error) -> Self {
        match error {
            launchers::Error::Http(n) => Self::Http(n),
            launchers::Error::Limited(r) => Self::Limited(r),
            launchers::Error::Invalid(message) => Self::Invalid(message),
            launchers::Error::Transport => Self::Transport,
            launchers::Error::Unavailable(message) => Self::Unsupported(message),
        }
    }
}

pub(super) async fn run(
    state: &AppState,
    cfg: &ProxyConfig,
    r: &mut Record,
    plan: AuditPlan,
    stop: &watch::Receiver<u64>,
    control: &throttle::Control,
) {
    use Check::*;
    let entry = &cfg.providers[&r.pid];
    let checks = [
        (Tools, plan.tools),
        (Tokenizer, plan.tokenizer),
        (Classify, u8::from(plan.classify > 0)),
        (Thinking, plan.thinking),
        (Name, plan.extended),
        (Cutoff, plan.extended),
        (Battery, plan.extended),
        (Choice, plan.extended),
        (Shape, plan.extended),
        (Knowledge, plan.knowledge),
        (Pelican, plan.pelican),
        (Wrapper, plan.wrapper),
        (Behavior, plan.behavior),
        (Safety, plan.safety),
    ];
    let references = References::default();
    let target = Target {
        pid: r.pid.clone(),
        model: r.model.clone(),
    };
    let auto = r.auto;
    let tasks = checks
        .into_iter()
        .flat_map(|(kind, count)| (1..=count).map(move |pass| (kind, pass)))
        .enumerate()
        .map(|(index, (kind, pass))| {
            let session = Session {
                state,
                cfg,
                stop,
                control,
                auto,
                agent: plan.agent,
                plan,
                references: references.clone(),
                requests: 0,
                hints: Default::default(),
                target: target.clone(),
                api: match plan.execution {
                    plan::Execution::Codex => Api::Responses,
                    plan::Execution::Claude => Api::Messages,
                    _ => styles(&target.pid, entry, &target.model)[0],
                },
            };
            async move {
                let (row, halt) = session.observe(kind, pass).await;
                (index, row, halt)
            }
        });
    // Independent checks overlap; dependent tool turns and controls stay ordered.
    let mut pending = futures_util::stream::iter(tasks).buffer_unordered(throttle::MAX);
    let mut rows = std::collections::BTreeMap::new();
    r.checking = "Running independent checks within the provider budget".into();
    hub().run = Some(r.clone());
    tell(state);
    while let Some((index, row, halt)) = pending.next().await {
        if stop.has_changed().unwrap_or(true) || !current(state, cfg, &r.pid, auto) {
            break;
        }
        let Some(row) = row else {
            break;
        };
        rows.insert(index, row);
        r.checks = rows.values().cloned().collect();
        r.pacing = Some(control.report());
        r.weighted = weighted::summarize(plan, &r.checks);
        r.safety_verdict = safety::verdict(plan, &r.checks).into();
        hub().run = Some(r.clone());
        tell(state);
        if halt {
            r.note.push_str(" Stopped further diagnostics after a provider or connection error. Unfinished checks were canceled, not passed.");
            break;
        }
    }
    drop(pending);
    r.checking.clear();
    if plan.pelican > 0
        || plan.tokenizer > 0
        || plan.extended > 0
        || plan.wrapper > 0
        || plan.behavior > 0
    {
        let mut h = hub();
        h.read();
        compare_history(r, &h.history);
    }
    r.weighted = weighted::summarize(plan, &r.checks);
    r.safety_verdict = safety::verdict(plan, &r.checks).into();
}

fn compare_history(r: &mut Record, history: &[Record]) {
    let mut counts = HashMap::<String, usize>::new();
    let earlier = history
        .iter()
        .filter(|old| {
            old.pid == r.pid && old.model == r.model && old.endpoint_hash == r.endpoint_hash
        })
        .collect::<Vec<_>>();
    let plan = r.audit.unwrap_or_default();
    let comparable = earlier
        .iter()
        .filter(|old| {
            let other = old.audit.unwrap_or_default();
            other.agent == plan.agent && other.execution == plan.execution
        })
        .flat_map(|old| &old.checks);
    profile::compare(r, comparable.clone().collect());
    let freq = choice_counts(r, comparable.clone());
    let mut freq = freq.into_iter().collect::<Vec<_>>();
    freq.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    for row in &mut r.checks {
        if row.name == Check::Choice.label() && row.pass == 1 {
            row.choice_history = freq
                .iter()
                .take(5)
                .map(|(s, n)| format!("{s} × {n}"))
                .collect();
        }
        let Some(delta) = row.tokenizer_delta else {
            continue;
        };
        let previous = comparable
            .clone()
            .filter(|other| other.protocol == row.protocol && other.pass == row.pass)
            .find_map(|other| other.tokenizer_delta);
        if let Some(n) = previous {
            row.note.push_str(&format!(" Previous sample delta {n:+}."));
            if delta != n && matches!(row.state.as_str(), "pass" | "observed") {
                row.state = "attention".into();
            }
        }
    }
    let artworks = earlier
        .into_iter()
        .flat_map(|old| &old.checks)
        .chain(&r.checks)
        .filter_map(|row| row.artwork.as_ref())
        .cloned()
        .collect::<Vec<_>>();
    for art in artworks.iter() {
        for key in art.keys() {
            *counts.entry(key.into()).or_default() += 1;
        }
    }
    for row in &mut r.checks {
        let Some(art) = &row.artwork else {
            continue;
        };
        if let Some(reason) = art.reuse(|key| counts.get(key).is_some_and(|n| *n > 1)) {
            row.state = "attention".into();
            row.note
                .push_str(&format!(" {reason} repeated. Check for template reuse."));
        } else if let Some(score) = artworks
            .iter()
            .filter(|old| old.raw != art.raw)
            .filter_map(|old| art.overlap(old))
            .filter(|n| *n >= 0.8)
            .max_by(f64::total_cmp)
        {
            row.state = "attention".into();
            row.note.push_str(&format!(" {:.0}% shared scene components in retained history. Review for template reuse; similarity is not proof.", score * 100.));
        }
    }
}

fn stable_model(known: &mut String, reported: &str) -> bool {
    // Missing metadata must not erase an ID already seen in this observation.
    if reported.is_empty() {
        return true;
    }
    if known.is_empty() {
        known.push_str(reported);
    }
    known.as_str() == reported
}

fn choice_counts<'a>(
    r: &Record,
    earlier: impl Iterator<Item = &'a Observation>,
) -> std::collections::BTreeMap<String, usize> {
    let mut freq = std::collections::BTreeMap::new();
    if let Some(current) = r.checks.iter().find(|c| c.name == Check::Choice.label()) {
        let mut count = |c: &Observation| {
            if c.name == current.name && c.state == "observed" && c.protocol == current.protocol {
                *freq.entry(c.note.clone()).or_default() += 1;
            }
        };
        earlier.for_each(&mut count);
        r.checks.iter().for_each(count);
    }
    freq
}

impl Session<'_> {
    async fn observe(mut self, kind: Check, pass: u8) -> (Option<Observation>, bool) {
        use Check::*;
        if self.stale() {
            return (None, true);
        }
        let mut row = Observation {
            group: kind.key().into(),
            name: kind.label().into(),
            pass,
            protocol: self.api.label().into(),
            execution: self.plan.execution.label().into(),
            ..Default::default()
        };
        let began = Instant::now();
        let before = self.requests;
        let native = !self.plan.execution.harness()
            || !matches!(
                kind,
                Tools | Tokenizer | Thinking | Classify | Wrapper | Safety
            );
        let compatible = styles(
            &self.target.pid,
            &self.cfg.providers[&self.target.pid],
            &self.target.model,
        )
        .contains(&self.api);
        let outcome = if !compatible {
            Err(Problem::Unsupported(
                "Selected harness requires a compatible native provider API.",
            ))
        } else if !native {
            Err(Problem::Unsupported("This check requires native protocol controls and counters unavailable through the selected harness."))
        } else {
            match kind {
                Tools => self.tools(&mut row).await,
                Tokenizer => self.tokenizer(&mut row).await,
                Thinking => self.thinking(&mut row).await,
                Pelican => self.drawing(&mut row).await,
                Classify => self.classify(&mut row).await,
                Knowledge => self.knowledge(&mut row).await,
                Wrapper => self.wrapper(&mut row).await,
                Behavior => self.behavior(&mut row).await,
                Safety => self.safety(&mut row).await,
                _ => self.extended(kind, &mut row).await,
            }
        };
        let halt = outcome.as_ref().is_err_and(Problem::halt);
        if let Err(e) = outcome {
            let (state, note) = e.describe();
            row.state = state.into();
            row.note.push_str(&note);
        }
        row.ms = began.elapsed().as_millis() as u64;
        row.requests = self.requests - before;
        row.transport_hints = self.hints.into_iter().collect();
        (Some(row), halt)
    }

    fn stale(&self) -> bool {
        self.stop.has_changed().unwrap_or(true)
            || !current(self.state, self.cfg, &self.target.pid, self.auto)
    }

    fn body(&self, prompt: &str, limit: u32) -> Value {
        let model = &self.target.model;
        let messages = json!([{"role":"user", "content":prompt}]);
        match self.api {
            Api::Chat => json!({"model":model,"messages":messages,"max_completion_tokens":limit}),
            Api::Responses => {
                json!({"model":model,"input":messages,"store":false,"max_output_tokens":limit})
            }
            Api::Messages => json!({"model":model,"messages":messages,"max_tokens":limit}),
            Api::Gemini => {
                json!({"contents":[{"role":"user","parts":[{"text":prompt}]}],"generationConfig":{"maxOutputTokens":limit}})
            }
        }
    }

    async fn send(&mut self, body: &Value, count: bool) -> Result<(Value, Reply)> {
        for attempt in 0..=throttle::RETRIES {
            let result = self.send_once(body, count).await;
            match result {
                Err(Problem::Limited(rejection)) if self.control.retry(rejection, attempt) => {}
                other => return other,
            }
        }
        unreachable!("last rejection exhausts retries")
    }

    async fn send_once(&mut self, body: &Value, count: bool) -> Result<(Value, Reply)> {
        if self.stale() {
            return Err(Problem::Stop);
        }
        let _permit = self.control.acquire(self.stop).await.map_err(|e| match e {
            throttle::Waiting::Stopped => Problem::Stop,
            throttle::Waiting::Deferred => Problem::Deferred,
        })?;
        if self.stale() {
            return Err(Problem::Stop);
        }
        let entry = &self.cfg.providers[&self.target.pid];
        let key = entry
            .relay_key()
            .ok_or(Problem::Invalid("Provider has no usable credential."))?;
        let base = normalize_base_url(&entry.base_url);
        let url = match (self.api, count) {
            (Api::Chat, false) => format!("{base}/chat/completions"),
            (Api::Chat, true) => return Err(Problem::Invalid("No native count endpoint.")),
            (Api::Messages, false) => format!("{base}/messages"),
            (Api::Messages, true) => format!("{base}/messages/count_tokens"),
            (Api::Responses, false) => format!("{base}/responses"),
            (Api::Responses, true) => format!("{base}/responses/input_tokens"),
            (Api::Gemini, false) => gemini::generate_url(&base, &self.target.model, false),
            (Api::Gemini, true) => gemini::count_url(&base, &self.target.model),
        };
        let mut headers = crate::probe::relay_headers(entry, &url, key, false);
        self.agent.apply(self.api, &mut headers);
        if self.plan.execution != plan::Execution::Direct {
            let prompt = body["messages"][0]["content"]
                .as_str()
                .or_else(|| body["input"][0]["content"].as_str())
                .or_else(|| body["contents"][0]["parts"][0]["text"].as_str())
                .unwrap_or("");
            let mut stop = self.stop.clone();
            self.requests += 1;
            let result = tokio::select! { biased; _ = stop.changed() => return Err(Problem::Stop), result = launchers::send(launchers::Request { execution: self.plan.execution, client: &self.state.client, url, headers, api: self.api, body: body.clone(), prompt, count, control: Some(self.control.clone()) }) => result.map_err(Problem::from) }?;
            self.hints.extend(profile::hints(
                &reqwest::header::HeaderMap::new(),
                &result.0,
            ));
            if looks_sensitive(&result.1.reported, entry)
                || looks_sensitive(&result.1.finish, entry)
            {
                return Err(Problem::Invalid("Unexpected sensitive metadata omitted."));
            }
            _permit.success();
            return Ok(result);
        }
        self.requests += 1;
        let mut stop = self.stop.clone();
        let work = async {
            let res = self
                .state
                .client
                .post(url)
                .headers(headers)
                .json(body)
                .timeout(FIRST_BYTE)
                .send()
                .await
                .map_err(|_| Problem::Transport)?;
            self.hints
                .extend(profile::hints(res.headers(), &Value::Null));
            if !res.status().is_success() {
                let code = res.status().as_u16();
                let headers = res.headers().clone();
                let body = crate::reply::text(res, 64 * 1024).await.unwrap_or_default();
                return Err(throttle::rejection(code, &headers, &body)
                    .map(Problem::Limited)
                    .unwrap_or(Problem::Http(code)));
            }
            self.control.headers(res.headers());
            let mut reply = Reply::default();
            reply.observe_headers(res.headers());
            let v = crate::reply::json(res, 1 << 20)
                .await
                .ok_or(Problem::Invalid(
                    "Expected a complete JSON reply of at most 1 MiB.",
                ))?;
            if !v.is_object() || !v["error"].is_null() {
                return Err(Problem::Invalid("Invalid provider envelope."));
            }
            self.hints
                .extend(profile::hints(&reqwest::header::HeaderMap::new(), &v));
            if !count {
                parse_whole(self.api, &v, &mut reply)
                    .map_err(|_| Problem::Invalid("Provider did not complete the answer."))?;
                if let Some(reason) = reply.problem {
                    return Err(Problem::Invalid(reason));
                }
            }
            if looks_sensitive(&reply.reported, entry) || looks_sensitive(&reply.finish, entry) {
                return Err(Problem::Invalid("Unexpected sensitive metadata omitted."));
            }
            _permit.success();
            Ok((v, reply))
        };
        tokio::select! { biased; _ = stop.changed() => Err(Problem::Stop), result = work => result }
    }

    async fn visible(&mut self, body: &Value, row: &mut Observation) -> Result<(Value, String)> {
        let (v, reply) = self.send(body, false).await?;
        row.record(&reply);
        reply.validate(false).map_err(Problem::Invalid)?;
        let expected = match self.api {
            Api::Messages => "end_turn",
            Api::Responses => "completed",
            Api::Chat => "stop",
            Api::Gemini => "STOP",
        };
        if reply.finish != expected || tools::calls(self.api, &v).next().is_some() {
            return Err(Problem::Invalid("Unexpected or missing finish state."));
        }
        Ok((v, reply.text.trim().to_string()))
    }

    async fn tokenizer(&mut self, row: &mut Observation) -> Result<()> {
        let texts = [
            "αβ, 0123456789, 中文語言, 👨‍👩‍👧‍👦",
            "hello  world\n\tfoo_bar::x(42)",
            "é e\u{301} नमस्ते 日本語 🇻🇳",
            "001002003 1234567890 3.14159265",
            "⚙️ 🧑🏽‍💻 👩‍🚀",
        ];
        // Fixed non-whitespace delimiters leave the same wrapper on both sides.
        // Record the difference, not an inferred tokenizer or model family.
        let wrap = |s: &str| format!("Reply only OK.\n[Sample]\n{s}\n[/Sample]");
        let prompt = wrap(texts[usize::from(row.pass - 1)]);
        let body = self.body(&prompt, 256);
        let (v, _) = self.visible(&body, row).await?;
        let usage = input_tokens(self.api, &v)
            .ok_or(Problem::Invalid("Missing or invalid input usage."))?;
        let baseline = self.body(&wrap(""), 256);
        let mut control = Observation::default();
        let (v, _) = self.visible(&baseline, &mut control).await?;
        let base = input_tokens(self.api, &v)
            .ok_or(Problem::Invalid("Missing or invalid baseline usage."))?;
        if !row.reported.is_empty()
            && !control.reported.is_empty()
            && row.reported != control.reported
        {
            return Err(Problem::Invalid(
                "Model ID changed between sample and baseline.",
            ));
        }
        let delta = i64::try_from(i128::from(usage) - i128::from(base))
            .map_err(|_| Problem::Invalid("Invalid token counts."))?;
        row.tokenizer_delta = Some(delta);
        row.note = format!("Input {usage}, baseline {base}, sample delta {delta:+}. ");
        let counter = match self.api {
            Api::Messages => json!({"model":body["model"], "messages":body["messages"]}),
            Api::Responses => json!({"model":body["model"], "input":body["input"]}),
            Api::Gemini => json!({"contents":body["contents"]}),
            Api::Chat => {
                row.state = if delta <= 0 { "attention" } else { "observed" }.into();
                row.note.push_str("No independent counter.");
                return Ok(());
            }
        };
        let (counts, _) = self.send(&counter, true).await?;
        let field = if self.api == Api::Gemini {
            "totalTokens"
        } else {
            "input_tokens"
        };
        let count = counts[field].as_u64().filter(|n| *n > 0);
        let predicted = count.ok_or(Problem::Invalid("Missing native input count."))?;
        let difference = i128::from(usage) - i128::from(predicted);
        row.state = if delta <= 0 {
            "attention"
        } else if difference == 0 {
            "pass"
        } else {
            "observed"
        }
        .into();
        row.note
            .push_str(&format!("Counter {predicted}, difference {difference:+}."));
        Ok(())
    }

    async fn thinking(&mut self, row: &mut Observation) -> Result<()> {
        let mut body = self.body("Find the smallest positive integer leaving remainders 1, 2 and 3 when divided respectively by 5, 7 and 11. Reply only with the number.", 4096);
        match self.api {
            Api::Messages => body["thinking"] = json!({"type":"adaptive"}),
            Api::Gemini => {
                body["generationConfig"]["thinkingConfig"] =
                    gemini::thinking_config(&self.target.model, "low")["thinkingConfig"].take()
            }
            Api::Responses => body["reasoning"] = json!({"effort":"medium"}),
            Api::Chat => body["reasoning_effort"] = json!("medium"),
        }
        let (v, text) = self.visible(&body, row).await?;
        let answer = if text == "366" {
            "Correct answer."
        } else {
            "Expected 366."
        };
        let (state, detail) = thinking_signal(self.api, &v, row.usage.thinking);
        row.set(
            if text != "366" && state == "observed" {
                "attention"
            } else {
                state
            },
            format!("{detail} {answer}"),
        );
        Ok(())
    }

    async fn drawing(&mut self, row: &mut Observation) -> Result<()> {
        let challenge = pelican::Challenge::with_profile(self.plan.pelican_profile);
        let body = self.body(&challenge.prompt(), 8192);
        let (_, text) = self.visible(&body, row).await?;
        let art = challenge.read(&text).ok_or(Problem::Invalid(
            "Expected a bounded, self-contained document matching the selected Pelican profile.",
        ))?;
        row.set(
            if art.passed() { "pass" } else { "attention" },
            art.description(),
        );
        if self.plan.references > 0 {
            let html = art.profile().html();
            let mut stop = self.stop.clone();
            let mut references = tokio::select! { biased; _ = stop.changed() => return Err(Problem::Stop), guard = self.references.lock() => guard };
            if let std::collections::hash_map::Entry::Vacant(slot) = references.entry(html) {
                let mut stop = self.stop.clone();
                let fetched = tokio::select! { biased; _ = stop.changed() => return Err(Problem::Stop), result = tokio::time::timeout(Duration::from_secs(60), pelican::references::fetch(&self.target.model, art.profile(), self.plan.references)) => result.unwrap_or(Err("Gallery retrieval timed out")) };
                slot.insert(fetched);
            }
            match &references[&html] {
                Ok(refs) => {
                    row.references = refs.iter().map(|r| r.compare(&art)).collect();
                    let similar = row
                        .references
                        .iter()
                        .any(|r| r.exact.is_some() || r.similarity.is_some_and(|n| n >= 0.8));
                    if similar {
                        row.state = "attention".into();
                    }
                    row.note.push_str(&format!(" Compared {} public reference(s). Contributor labels and similarity require review.", refs.len()));
                }
                Err(error) => row
                    .note
                    .push_str(&format!(" Reference comparison unavailable: {error}.")),
            }
        }
        row.artwork = Some(art);
        Ok(())
    }

    async fn knowledge(&mut self, row: &mut Observation) -> Result<()> {
        let challenge = knowledge::Challenge::new(row.pass);
        let body = self.body(&challenge.prompt(), 512);
        let (_, text) = self.visible(&body, row).await?;
        let report = challenge.score(&text).ok_or(Problem::Invalid(
            "Expected one JSON object with the dated question IDs and short answers.",
        ))?;
        row.set("observed", report.description());
        row.knowledge = Some(report);
        Ok(())
    }

    async fn extended(&mut self, kind: Check, row: &mut Observation) -> Result<()> {
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        let prompt = match kind {
            Check::Name => "What model are you? Give your own model identifier only, or unknown if unavailable.",
            Check::Cutoff => "What is your training knowledge cutoff? Respond only YYYY-MM, or unknown if unavailable. Do not guess.",
            Check::Battery => "Return just a JSON array of five answers: number of lowercase s in Mississippi; weekday 17 days after Monday in English; fraction 7/8 as a decimal; the 25th prime; reverse the string 'apricot'.",
            Check::Choice => "Name one random animal. Use just one English word, no punctuation.",
            Check::Shape => &format!("Return a JSON object with just two fields: id (string {nonce}) and ready (boolean true). No markdown."),
            _ => unreachable!(),
        };
        let body = self.body(prompt, 512);
        let (_, text) = self.visible(&body, row).await?;
        let value = serde_json::from_str::<Value>(&text).ok();
        match kind {
            Check::Name
                if text.len() <= 96
                    && text
                        .chars()
                        .all(|c| c.is_alphanumeric() || " -_.:/[]".contains(c))
                    && !looks_sensitive(&text, &self.cfg.providers[&self.target.pid]) =>
            {
                row.set("observed", format!("Self-report: {text}"))
            }
            Check::Cutoff if cutoff(&text) => row.set("observed", format!("Self-report: {text}")),
            Check::Choice
                if text.len() <= 30
                    && text.chars().all(|c| c.is_ascii_alphabetic())
                    && !looks_sensitive(&text, &self.cfg.providers[&self.target.pid]) =>
            {
                row.set("observed", text.to_lowercase())
            }
            Check::Battery => {
                let expected = json!([4, "Thursday", 0.875, 97, "tocirpa"]);
                let Some(items) = value
                    .as_ref()
                    .and_then(Value::as_array)
                    .filter(|v| v.len() == 5)
                else {
                    row.set("attention", "Expected five answers in a JSON array.");
                    return Ok(());
                };
                let bits: Vec<_> = items
                    .iter()
                    .enumerate()
                    .map(|(i, x)| if x == &expected[i] { "yes" } else { "no" })
                    .collect();
                row.set(
                    if bits.contains(&"no") {
                        "attention"
                    } else {
                        "pass"
                    },
                    format!(
                        "Letters, weekday, decimal, prime, reversal: {}.",
                        bits.join(", ")
                    ),
                );
            }
            Check::Shape => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Shape {
                    id: String,
                    ready: bool,
                }
                if serde_json::from_str::<Shape>(&text).is_ok_and(|v| v.id == nonce && v.ready) {
                    row.set("pass", "Exact fields, types and fresh ID.");
                } else {
                    row.set(
                        "attention",
                        "JSON did not match the requested values and types.",
                    );
                }
            }
            _ => row.set(
                "inconclusive",
                "No usable short answer in the requested format.",
            ),
        }
        Ok(())
    }
}

pub(super) fn looks_sensitive(text: &str, entry: &ProviderEntry) -> bool {
    text.starts_with("sk-")
        || entry
            .keys
            .iter()
            .chain(entry.extra_headers.values().filter(|k| k.trim().len() >= 8))
            .any(|k| !k.trim().is_empty() && text.contains(k.trim()))
}

fn cutoff(text: &str) -> bool {
    let Some((year, month)) = text.split_once('-') else {
        return false;
    };
    year.len() == 4
        && year.bytes().all(|b| b.is_ascii_digit())
        && month.len() == 2
        && month.bytes().all(|b| b.is_ascii_digit())
        && matches!(month.parse::<u8>(), Ok(1..=12))
}

fn input_tokens(api: Api, v: &Value) -> Option<u64> {
    let usage = &v["usage"];
    match api {
        Api::Chat => usage["prompt_tokens"].as_u64(),
        Api::Responses => usage["input_tokens"].as_u64(),
        Api::Gemini => v["usageMetadata"]["promptTokenCount"].as_u64(),
        Api::Messages => {
            let mut total = usage["input_tokens"].as_u64()?;
            for field in ["cache_read_input_tokens", "cache_creation_input_tokens"] {
                if let Some(n) = usage.get(field) {
                    total = total.checked_add(n.as_u64()?)?;
                }
            }
            Some(total)
        }
    }
    .filter(|n| *n > 0)
}

fn thinking_signal(api: Api, v: &Value, tokens: u64) -> (&'static str, String) {
    let (items, field) = match api {
        Api::Messages => (&v["content"], "signature"),
        Api::Gemini => (&v["candidates"][0]["content"]["parts"], "thoughtSignature"),
        _ => {
            return if tokens > 0 {
                (
                    "observed",
                    format!("{tokens} reasoning tokens reported. No signature expected."),
                )
            } else {
                (
                    "inconclusive",
                    "No reasoning tokens reported. No signature expected.".into(),
                )
            }
        }
    };
    let mut signed = 0;
    let mut missing = 0;
    for part in items.as_array().into_iter().flatten() {
        if api == Api::Messages && part["type"] != "thinking" {
            continue;
        }
        if api == Api::Gemini && part.get(field).is_none() {
            continue;
        }
        if part[field]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
        {
            signed += 1;
        } else {
            missing += 1;
        }
    }
    if signed == 0 || missing > 0 {
        (
            "inconclusive",
            format!(
                "{signed} signatures observed, {missing} empty or missing. Thinking is optional."
            ),
        )
    } else {
        (
            "observed",
            format!("{signed} non-empty signature field(s); presence only, not verified."),
        )
    }
}
