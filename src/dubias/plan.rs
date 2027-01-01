//! Settings for a single audit. Legacy schedules enable no optional checks.
use super::pelican::Profile;
use super::*;
use reqwest::header::{HeaderMap, HeaderValue, USER_AGENT};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub(super) enum Execution {
    #[default]
    Direct,
    Chromium,
    Codex,
    Claude,
    Curl,
}

impl Execution {
    pub(super) fn harness(self) -> bool {
        matches!(self, Self::Codex | Self::Claude)
    }
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Direct => "Direct HTTP",
            Self::Chromium => "Chromium headless",
            Self::Codex => "Codex headless",
            Self::Claude => "Claude Code headless",
            Self::Curl => "curl executable",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Agent {
    #[default]
    Provider,
    Harness,
    Web,
    Curl,
}

impl Agent {
    pub(super) fn apply(self, api: Api, headers: &mut HeaderMap) {
        let ua = match self {
            Self::Provider => return,
            Self::Harness => match api {
                Api::Messages => crate::proxy::last_claude_ua(),
                Api::Gemini => "GeminiCLI/1.0 (headless)".into(),
                _ => crate::proxy::last_codex_ua(),
            },
            Self::Web => "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) HeadlessChrome/131.0.0.0 Safari/537.36".into(),
            Self::Curl => "curl/8.12.1".into(),
        };
        if let Ok(v) = HeaderValue::from_str(&ua) {
            headers.insert(USER_AGENT, v);
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub(super) struct AuditPlan {
    /// Zero is dynamic; a positive cap is still lowered on provider throttles.
    pub(super) concurrency: u8,
    /// Zero learns from rejection/reset headers; otherwise space request starts.
    pub(super) rpm: u16,
    pub(super) wrapper: u8,
    pub(super) behavior: u8,
    pub(super) safety: u8,
    pub(super) wrapper_expected: u64,
    pub(super) wrapper_tolerance: u16,
    pub(super) weighted: bool,
    pub(super) weights: weighted::Weights,
    /// Percentages, compared without rounding. Agreement is over planned rounds.
    pub(super) threshold: u8,
    pub(super) agreement: u8,
    pub(super) extend_to: usize,
    pub(super) trigger: u8,
    pub(super) agent: Agent,
    pub(super) execution: Execution,
    pub(super) pelican_profile: Profile,
    /// Public gallery access and full tokenizer data downloads are independent opt-ins.
    pub(super) references: u8,
    pub(super) classify: u8,
    pub(super) knowledge: u8,
    pub(super) only: bool,
    pub(super) tools: u8,
    pub(super) tokenizer: u8,
    pub(super) thinking: u8,
    pub(super) pelican: u8,
    pub(super) extended: u8,
}

impl Default for AuditPlan {
    fn default() -> Self {
        Self {
            concurrency: 0,
            rpm: 0,
            wrapper: 0,
            behavior: 0,
            safety: 0,
            wrapper_expected: 0,
            wrapper_tolerance: 16,
            weighted: false,
            weights: weighted::Weights::default(),
            threshold: 90,
            agreement: 51,
            extend_to: 0,
            trigger: 50,
            agent: Agent::Provider,
            execution: Execution::Direct,
            pelican_profile: Profile::Legacy,
            references: 0,
            classify: 0,
            knowledge: 0,
            only: false,
            tools: 0,
            tokenizer: 0,
            thinking: 0,
            pelican: 0,
            extended: 0,
        }
    }
}

impl AuditPlan {
    pub(super) fn valid(self, prompts: usize, rounds: usize) -> bool {
        let passes = [
            self.wrapper,
            self.behavior,
            self.safety,
            self.tools,
            self.tokenizer,
            self.thinking,
            self.pelican,
            self.extended,
            self.knowledge,
        ];
        (1..=PROMPTS).contains(&prompts)
            && usize::from(self.concurrency) <= throttle::MAX
            && self.rpm <= 6000
            && self.wrapper_expected <= 100_000_000
            && self.wrapper_tolerance <= 1000
            && self.weights.valid()
            && (1..=10).contains(&rounds)
            && (prompts == PROMPTS || rounds == 1)
            && (50..=100).contains(&self.threshold)
            && (51..=100).contains(&self.agreement)
            && (1..=100).contains(&self.trigger)
            && (self.extend_to == 0
                || (!self.only
                    && prompts == PROMPTS
                    && self.extend_to > rounds
                    && self.extend_to <= 10))
            && passes.iter().all(|n| *n <= 5)
            && self.references <= 5
            && (self.references == 0 || self.pelican > 0)
            && (self.classify == 0 || (4..=20).contains(&self.classify))
            && (!self.only || self.classify > 0 || passes.iter().any(|n| *n > 0))
    }

    pub(super) fn cutoff(self) -> f64 {
        f64::from(self.threshold) / 100.0
    }

    pub(super) fn extend(self, rounds: &[Round]) -> bool {
        if self.extend_to <= rounds.len() || rounds.iter().any(|r| r.verdict == "failed") {
            return false;
        }
        let yes = rounds.iter().filter(|r| r.verdict == "real").count();
        let no = rounds.iter().filter(|r| r.verdict == "fake").count();
        no > 0 && no * 100 >= (yes + no) * usize::from(self.trigger)
    }
}

impl AutoVerify {
    pub(crate) fn valid(&self) -> bool {
        self.watch.len() <= 20 && self.audit.valid(PROMPTS, self.rounds)
    }

    pub(super) fn pace(&self) -> Option<Pace> {
        (self.enabled && self.valid()).then_some(Pace {
            rounds: self.rounds,
            audit: self.audit,
            ..Pace::default()
        })
    }
}
