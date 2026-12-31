//! Open-set tokenizer classification adapted from Dubias (MIT, xqy2006, 2026).
//! See docs/DUBIAS_TOKENIZER.md for provenance and license. Tokenizer lineage
//! does not identify model weights; this evidence never supplies an identity vote.
//!
//! Integration: `load().await` is opt-in, then `bank.wrap("")` is the baseline
//! prompt. `Classifier::new(bank, baseline_tokens, maximum)` accepts 4..=20.
//! `next()` returns `(probe_index, wrapped_prompt)`; feed the *differential*
//! input count to `observe(index, sample_tokens - baseline_tokens)`. Finally
//! repeat the baseline, call `baseline_again(tokens)`, and `report(model)`.
use futures_util::StreamExt;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

const REVISION: &str = "899e778368c7c17dc3631ae3b6c19767683ffe1d";
const URL: &str = "https://raw.githubusercontent.com/Ikaleio/dubias/899e778368c7c17dc3631ae3b6c19767683ffe1d/data/tokenizer_bank.json";
const SHA256: &str = "6dbf15a693deabfc36c4dfab9da64e9cdeee518f54eecf9cc69567ff5af26723";
const LIMIT: usize = 128 * 1024;
const KNOWN_RATES: &[(f64, f64)] = &[(0.02, 0.4), (0.06, 0.4), (0.15, 0.2)];
const RELATED_RATES: &[(f64, f64)] = &[(0.2, 0.3), (0.4, 0.4), (0.7, 0.3)];

#[derive(Debug, Deserialize)]
struct Source {
    tool: String,
    archive_manifest_sha256: String,
    tokenizers: usize,
    candidates: usize,
}

#[derive(Debug, Deserialize)]
struct Wrapper {
    prefix: String,
    suffix: String,
}

#[derive(Debug, Deserialize)]
struct Probe {
    id: String,
    category: String,
    text: String,
}

#[derive(Debug, Deserialize)]
struct Class {
    id: String,
    lab: String,
    lab_name: String,
    series: String,
    members: Vec<String>,
    aliases: Vec<String>,
    counts: Vec<i64>,
    #[serde(default)]
    alternatives: BTreeMap<String, Vec<i64>>,
    #[serde(skip)]
    patterns: Vec<Pattern>,
}

#[derive(Debug, Deserialize)]
struct ApiModel {
    pattern: String,
    vendor: String,
    class: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct Bank {
    schema: String,
    generated_at: String,
    source: Source,
    wrapper: Wrapper,
    probes: Vec<Probe>,
    classes: Vec<Class>,
    api_models: Vec<ApiModel>,
    #[serde(skip)]
    api_patterns: Vec<Pattern>,
    #[serde(skip)]
    values: Vec<Vec<Vec<i64>>>,
    #[serde(skip)]
    alien_scale: Vec<f64>,
}

/// Rust regex deliberately omits look-around. These four pinned aliases have
/// simple prefix exclusions, handled explicitly with the same semantics.
#[derive(Debug)]
struct Pattern {
    positive: Regex,
    forbidden: Option<Regex>,
}

impl Pattern {
    fn new(pattern: &str) -> Result<Self, String> {
        if pattern.len() > 1024 {
            return Err("Tokenizer alias is too large.".into());
        }
        let (positive, forbidden) = match pattern {
            "^deepseek-r1(?!-distill)" => ("^deepseek-r1", Some("^-distill")),
            "^step-?3(?!-?vl)" => ("^step-?3", Some("^-?vl")),
            r"^deepseek-v2(?!\d)" => ("^deepseek-v2", Some("^[0-9]")),
            r"^glm-4(?!\.7-flash)" => ("^glm-4", Some(r"^\.7-flash")),
            _ => (pattern, None),
        };
        let compile = |text| {
            RegexBuilder::new(text)
                .case_insensitive(true)
                .size_limit(512 * 1024)
                .build()
                .map_err(|_| "Unsupported tokenizer alias.".to_string())
        };
        Ok(Self {
            positive: compile(positive)?,
            forbidden: forbidden.map(compile).transpose()?,
        })
    }

    fn matches(&self, id: &str) -> bool {
        self.positive.find(id).is_some_and(|found| {
            !self
                .forbidden
                .as_ref()
                .is_some_and(|pattern| pattern.is_match(&id[found.end()..]))
        })
    }
}

impl Bank {
    fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > LIMIT {
            return Err("Tokenizer bank exceeds its size limit.".into());
        }
        let mut bank: Self =
            serde_json::from_slice(bytes).map_err(|_| "Malformed tokenizer bank.".to_string())?;
        if bank.schema != "tokenizer-bank-v1"
            || !(4..=256).contains(&bank.probes.len())
            || !(2..=256).contains(&bank.classes.len())
            || bank.api_models.len() > 128
            || bank.wrapper.prefix.len() + bank.wrapper.suffix.len() > 4096
            || bank.generated_at.len() != 10
            || bank.source.tool.is_empty()
            || bank.source.archive_manifest_sha256.len() != 64
            || !bank
                .source
                .archive_manifest_sha256
                .bytes()
                .all(|c| c.is_ascii_hexdigit())
            || bank.source.tokenizers == 0
            || bank.source.candidates < bank.probes.len()
        {
            return Err("Unsupported tokenizer bank metadata.".into());
        }
        let valid_name = |name: &str| {
            !name.is_empty()
                && name.len() <= 128
                && name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        };
        let valid_count = |n: &i64| n.unsigned_abs() <= 1_000_000;
        let mut ids = HashSet::new();
        for probe in &bank.probes {
            if !valid_name(&probe.id)
                || !ids.insert(&probe.id)
                || probe.category.is_empty()
                || probe.category.len() > 128
                || probe.text.is_empty()
                || probe.text.len() > 16 * 1024
            {
                return Err("Invalid tokenizer probe.".into());
            }
        }
        let mut classes = HashSet::new();
        for class in &mut bank.classes {
            if !valid_name(&class.id)
                || !classes.insert(class.id.clone())
                || class.lab.is_empty()
                || class.lab_name.is_empty()
                || class.series.is_empty()
                || class.members.is_empty()
                || class.members.len() > 1024
                || class.members.iter().any(|s| s.is_empty() || s.len() > 512)
                || class.aliases.len() > 128
                || class.counts.len() != bank.probes.len()
                || !class.counts.iter().all(valid_count)
            {
                return Err("Invalid tokenizer class.".into());
            }
            for (key, values) in &class.alternatives {
                let index = key
                    .parse::<usize>()
                    .ok()
                    .filter(|j| *j < bank.probes.len())
                    .ok_or("Invalid tokenizer alternative index.")?;
                if key != &index.to_string()
                    || values.is_empty()
                    || values.len() > 64
                    || !values.iter().all(valid_count)
                    || !values.contains(&class.counts[index])
                {
                    return Err("Invalid tokenizer alternative counts.".into());
                }
            }
            class.patterns = class
                .aliases
                .iter()
                .map(|alias| Pattern::new(alias))
                .collect::<Result<_, _>>()?;
        }
        for model in &bank.api_models {
            if model.vendor.is_empty()
                || model.vendor.len() > 128
                || model.class.as_ref().is_some_and(|id| !classes.contains(id))
            {
                return Err("Invalid first-party tokenizer mapping.".into());
            }
            bank.api_patterns.push(Pattern::new(&model.pattern)?);
        }
        bank.values = bank
            .classes
            .iter()
            .map(|class| {
                class
                    .counts
                    .iter()
                    .enumerate()
                    .map(|(j, n)| {
                        class
                            .alternatives
                            .get(&j.to_string())
                            .cloned()
                            .unwrap_or_else(|| vec![*n])
                    })
                    .collect()
            })
            .collect();
        for j in 0..bank.probes.len() {
            let mut values = bank.values.iter().flat_map(|c| c[j].iter()).copied();
            let first = values.next().ok_or("Missing tokenizer counts.")?;
            let (low, high) = values.fold((first, first), |(lo, hi), n| (lo.min(n), hi.max(n)));
            if high - low > 4096 {
                return Err("Tokenizer planning window exceeds its limit.".into());
            }
        }
        bank.alien_scale = (0..bank.probes.len())
            .map(|j| {
                let mut counts = bank.classes.iter().map(|c| c.counts[j]).collect::<Vec<_>>();
                counts.sort_unstable();
                (-1.0 / (0.15 * counts[counts.len() / 2] as f64).max(1.5)).exp()
            })
            .collect();
        Ok(bank)
    }

    pub(super) fn wrap(&self, text: &str) -> String {
        format!("{}{}{}", self.wrapper.prefix, text, self.wrapper.suffix)
    }

    fn expected(&self, model: &str) -> Option<Claim> {
        let id = model.trim().to_lowercase();
        let id = id
            .rsplit('/')
            .next()
            .unwrap_or(&id)
            .split(':')
            .next()
            .unwrap_or("");
        if id.is_empty() {
            return None;
        }
        if let Some((i, _)) = self
            .api_patterns
            .iter()
            .enumerate()
            .find(|(_, p)| p.matches(id))
        {
            let mapping = &self.api_models[i];
            return Some(Claim {
                expected: mapping.class.iter().cloned().collect(),
                vendor: mapping.vendor.clone(),
                first_party: true,
                ..Default::default()
            });
        }
        let classes = self
            .classes
            .iter()
            .filter(|class| class.patterns.iter().any(|p| p.matches(id)))
            .collect::<Vec<_>>();
        classes.first().map(|class| Claim {
            expected: classes.iter().map(|c| c.id.clone()).collect(),
            vendor: class.lab_name.clone(),
            first_party: false,
            ..Default::default()
        })
    }
}

fn pinned(bytes: &[u8]) -> Result<Bank, String> {
    if crate::updater::sha256_hex(bytes) != SHA256 {
        return Err("Tokenizer bank checksum did not match the pinned reference.".into());
    }
    Bank::parse(bytes)
}

/// Called only by an explicitly enabled classification check. The cache and
/// download are public reference data; no provider values enter this request.
pub(super) async fn load() -> Result<Arc<Bank>, String> {
    static CACHE: OnceLock<tokio::sync::Mutex<Option<Arc<Bank>>>> = OnceLock::new();
    let mut cached = CACHE.get_or_init(Default::default).lock().await;
    if let Some(bank) = cached.as_ref() {
        return Ok(bank.clone());
    }
    let dir = crate::config::data_dir().join("dubias");
    let path = dir.join(format!("tokenizer-{}.json", &SHA256[..16]));
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() <= LIMIT as u64 {
            if let Ok(bytes) = std::fs::read(&path) {
                if let Ok(bank) = pinned(&bytes) {
                    let bank = Arc::new(bank);
                    *cached = Some(bank.clone());
                    return Ok(bank);
                }
            }
        }
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|_| "Could not create the tokenizer reference client.")?;
    let reply = client
        .get(URL)
        .send()
        .await
        .map_err(|_| "Could not download the tokenizer reference bank.")?;
    if reply.status() != reqwest::StatusCode::OK
        || reply.content_length().is_some_and(|n| n > LIMIT as u64)
    {
        return Err("Tokenizer reference bank was unavailable or too large.".into());
    }
    let mut stream = reply.bytes_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| "Could not read the tokenizer reference bank.")?;
        if bytes.len() + chunk.len() > LIMIT {
            return Err("Tokenizer reference bank exceeds its size limit.".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let bank = Arc::new(pinned(&bytes)?);
    // A read-only cache directory does not prevent an explicitly requested run.
    if std::fs::create_dir_all(&dir).is_ok() {
        if let Ok(mut file) = tempfile::NamedTempFile::new_in(&dir) {
            use std::io::Write;
            if file.write_all(&bytes).is_ok() {
                let _ = file.persist(&path);
            }
        }
    }
    *cached = Some(bank.clone());
    Ok(bank)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Score {
    id: String,
    exact: f64,
    related: f64,
    matched: usize,
    compared: usize,
    overhead: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct Claim {
    expected: Vec<String>,
    vendor: String,
    first_party: bool,
    probability: f64,
    status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Lab {
    lab: String,
    name: String,
    total: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Sample {
    probe: String,
    category: String,
    delta: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Report {
    revision: String,
    bank_sha256: String,
    generated_at: String,
    archived_tokenizers: usize,
    available_classes: usize,
    available_probes: usize,
    pub(super) baseline: u64,
    baseline_last: Option<u64>,
    pub(super) baseline_drift: bool,
    pub(super) samples: Vec<Sample>,
    pub(super) kind: String,
    pub(super) confidence: f64,
    pub(super) top: Option<Score>,
    pub(super) claim: Option<Claim>,
    unknown: f64,
    alien: f64,
    classes: Vec<Score>,
    labs: Vec<Lab>,
}

impl Report {
    pub(super) fn description(&self) -> String {
        let top = self
            .top
            .as_ref()
            .map(|s| s.id.as_str())
            .unwrap_or("unresolved");
        let claim = self
            .claim
            .as_ref()
            .map(|c| c.status.as_str())
            .unwrap_or("unmapped claim");
        format!(
            "{} probes · {top} · {} {:.1}% · {claim}. {}",
            self.samples.len(),
            self.kind,
            self.confidence * 100.,
            if self.baseline_last.is_none() {
                "Repeated baseline was not completed; claim comparison is uncertain."
            } else if self.baseline_drift {
                "Baseline drift observed; claim comparison is uncertain."
            } else {
                "Tokenizer lineage only; does not establish model identity."
            }
        )
    }

    pub(super) fn attention(&self) -> bool {
        self.baseline_drift
            || self
                .claim
                .as_ref()
                .is_some_and(|c| c.status == "inconsistent")
    }
}

struct Posterior {
    classes: Vec<Score>,
    labs: Vec<Lab>,
    unknown: f64,
    alien: f64,
}

#[derive(Clone, Copy)]
struct Datum {
    probe: Option<usize>,
    tokens: i64,
}

fn log_sum(values: impl IntoIterator<Item = f64>) -> f64 {
    let values = values.into_iter().collect::<Vec<_>>();
    let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if !max.is_finite() {
        return max;
    }
    max + values.iter().map(|v| (v - max).exp()).sum::<f64>().ln()
}

fn geometric(distance: i64, p: f64) -> f64 {
    ((1. - p) / (1. + p)).ln() + distance.abs() as f64 * p.ln()
}

fn residual(distance: i64, rate: f64) -> f64 {
    log_sum([
        (1. - rate).ln() + geometric(distance, 0.02),
        rate.ln() + geometric(distance, 0.85),
        1e-6_f64.ln(),
    ])
}

fn nearest(delta: i64, allowed: &[i64]) -> i64 {
    allowed
        .iter()
        .map(|n| delta - n)
        .min_by_key(|d| d.abs())
        .unwrap_or(delta)
}

impl Bank {
    fn distance(&self, class: usize, row: &Datum, overhead: i64) -> i64 {
        let delta = row.tokens - overhead;
        row.probe
            .map(|j| nearest(delta, &self.values[class][j]))
            .unwrap_or(delta)
    }

    fn class_evidence(
        &self,
        rows: &[Datum],
        class: usize,
        grid: &[(f64, f64)],
        baseline: i64,
    ) -> (f64, i64) {
        let mut terms = Vec::new();
        let mut best = (f64::NEG_INFINITY, baseline);
        for overhead in baseline - 3..=baseline + 3 {
            for &(rate, weight) in grid {
                let log = rows
                    .iter()
                    .map(|row| {
                        residual(
                            self.distance(class, row, overhead),
                            if row.probe.is_none() { 0.02 } else { rate },
                        )
                    })
                    .sum::<f64>();
                terms.push(-7_f64.ln() + weight.ln() + log);
                if log > best.0 {
                    best = (log, overhead);
                }
            }
        }
        (log_sum(terms), best.1)
    }

    fn posterior(&self, rows: &[Datum], baseline: i64) -> Posterior {
        let size = self.classes.len() as f64;
        let known = (0..self.classes.len())
            .map(|c| self.class_evidence(rows, c, KNOWN_RATES, baseline))
            .collect::<Vec<_>>();
        let related = (0..self.classes.len())
            .map(|c| self.class_evidence(rows, c, RELATED_RATES, baseline))
            .collect::<Vec<_>>();
        let known_log = known
            .iter()
            .map(|(n, _)| (0.8 / size).ln() + n)
            .collect::<Vec<_>>();
        let related_log = related
            .iter()
            .map(|(n, _)| (0.1 / size).ln() + n)
            .collect::<Vec<_>>();
        let alien_log = 0.1_f64.ln()
            + log_sum((baseline - 3..=baseline + 3).map(|overhead| {
                -7_f64.ln()
                    + rows
                        .iter()
                        .map(|row| {
                            let Some(j) = row.probe else {
                                return residual(row.tokens - overhead, 0.02);
                            };
                            let density = (0..self.classes.len())
                                .map(|c| {
                                    geometric(self.distance(c, row, overhead), self.alien_scale[j])
                                        .exp()
                                })
                                .sum::<f64>()
                                / size;
                            (density + 1e-6).ln()
                        })
                        .sum::<f64>()
            }));
        let evidence = log_sum(
            known_log
                .iter()
                .chain(&related_log)
                .copied()
                .chain([alien_log]),
        );
        let mut classes = self
            .classes
            .iter()
            .enumerate()
            .map(|(c, class)| Score {
                id: class.id.clone(),
                exact: (known_log[c] - evidence).exp(),
                related: (related_log[c] - evidence).exp(),
                overhead: known[c].1,
                matched: rows
                    .iter()
                    .filter(|r| r.probe.is_some() && self.distance(c, r, known[c].1) == 0)
                    .count(),
                compared: rows.iter().filter(|r| r.probe.is_some()).count(),
            })
            .collect::<Vec<_>>();
        let mut labs = BTreeMap::<String, Lab>::new();
        for (c, class) in self.classes.iter().enumerate() {
            labs.entry(class.lab.clone())
                .or_insert_with(|| Lab {
                    lab: class.lab.clone(),
                    name: class.lab_name.clone(),
                    total: 0.,
                })
                .total += classes[c].exact + classes[c].related;
        }
        let mut labs = labs.into_values().collect::<Vec<_>>();
        labs.sort_by(|a, b| b.total.total_cmp(&a.total));
        classes.sort_by(|a, b| (b.exact + b.related).total_cmp(&(a.exact + a.related)));
        let alien = (alien_log - evidence).exp();
        Posterior {
            unknown: alien + classes.iter().map(|c| c.related).sum::<f64>(),
            classes,
            labs,
            alien,
        }
    }
}

#[derive(Clone, Copy)]
struct Atom {
    class: usize,
    kind: u8, // known 0, related 1, alien 2
    weight: f64,
}

pub(super) struct Classifier {
    bank: Arc<Bank>,
    baseline: i64,
    last: Option<i64>,
    maximum: usize,
    rows: Vec<Datum>,
    asked: HashSet<usize>,
    pending: Option<usize>,
    roots: HashMap<(usize, u8, usize), Arc<Vec<f64>>>,
}

impl Classifier {
    pub(super) fn new(bank: Arc<Bank>, baseline: u64, maximum: u8) -> Result<Self, String> {
        if !(4..=20).contains(&maximum) || baseline > 100_000_000 {
            return Err("Invalid tokenizer baseline or probe budget.".into());
        }
        let baseline = baseline as i64;
        Ok(Self {
            bank,
            baseline,
            last: None,
            maximum: maximum.into(),
            rows: vec![Datum {
                probe: None,
                tokens: baseline,
            }],
            asked: HashSet::new(),
            pending: None,
            roots: HashMap::new(),
        })
    }

    /// Exactly one outstanding probe is permitted so a failed request cannot
    /// silently enter the classifier or be mistaken for a different probe.
    pub(super) fn next(&mut self) -> Option<(usize, String)> {
        if self.pending.is_some() || self.asked.len() >= self.maximum || self.last.is_some() {
            return None;
        }
        let posterior =
            (!self.asked.is_empty()).then(|| self.bank.posterior(&self.rows, self.baseline));
        if self.asked.len() >= 4
            && posterior
                .as_ref()
                .is_some_and(|p| p.classes[0].exact.max(p.unknown) >= 0.99)
        {
            return None;
        }
        let probe = self.plan(posterior.as_ref())?;
        self.pending = Some(probe);
        Some((probe, self.bank.wrap(&self.bank.probes[probe].text)))
    }

    pub(super) fn observe(&mut self, index: usize, differential: i64) -> Result<(), String> {
        let tokens = self
            .baseline
            .checked_add(differential)
            .filter(|n| (0..=100_000_000).contains(n));
        if self.pending != Some(index) || self.asked.contains(&index) || tokens.is_none() {
            return Err("Invalid tokenizer observation.".into());
        }
        self.rows.push(Datum {
            probe: Some(index),
            tokens: tokens.unwrap(),
        });
        self.asked.insert(index);
        self.pending = None;
        Ok(())
    }

    pub(super) fn baseline_again(&mut self, tokens: u64) -> Result<(), String> {
        if self.pending.is_some() || self.last.is_some() || tokens > 100_000_000 {
            return Err("Invalid repeated tokenizer baseline.".into());
        }
        self.last = Some(tokens as i64);
        self.rows.push(Datum {
            probe: None,
            tokens: tokens as i64,
        });
        Ok(())
    }

    pub(super) fn report(&self, model: &str) -> Report {
        let posterior = self.bank.posterior(&self.rows, self.baseline);
        let exact = posterior
            .classes
            .iter()
            .max_by(|a, b| a.exact.total_cmp(&b.exact))
            .unwrap();
        let related = posterior
            .classes
            .iter()
            .max_by(|a, b| a.related.total_cmp(&b.related))
            .unwrap();
        let (kind, top, confidence) = if exact.exact >= posterior.unknown {
            ("exact", exact, exact.exact)
        } else if related.related >= posterior.alien {
            ("related", related, related.related)
        } else {
            ("unknown", &posterior.classes[0], posterior.unknown)
        };
        let drift = self.last.is_some_and(|n| n != self.baseline);
        let claim = self.bank.expected(model).map(|mut claim| {
            claim.probability = if claim.expected.is_empty() {
                posterior.unknown
            } else {
                posterior
                    .classes
                    .iter()
                    .filter(|c| claim.expected.contains(&c.id))
                    .map(|c| c.exact + if claim.first_party { 0. } else { c.related })
                    .sum()
            };
            // An unpublished first-party tokenizer cannot be ruled in or out
            // from an open bank, including one that happens to share a class.
            claim.status = if drift
                || self.last.is_none()
                || claim.expected.is_empty()
                || self.asked.len() < 4
            {
                "uncertain"
            } else if claim.probability >= 0.9 {
                "consistent"
            } else if claim.probability <= 0.1 {
                "inconsistent"
            } else {
                "uncertain"
            }
            .into();
            claim
        });
        Report {
            revision: REVISION.into(),
            bank_sha256: SHA256.into(),
            generated_at: self.bank.generated_at.clone(),
            archived_tokenizers: self.bank.source.tokenizers,
            available_classes: self.bank.classes.len(),
            available_probes: self.bank.probes.len(),
            baseline: self.baseline as u64,
            baseline_last: self.last.map(|n| n as u64),
            baseline_drift: drift,
            samples: self
                .rows
                .iter()
                .filter_map(|row| {
                    row.probe.map(|j| Sample {
                        probe: self.bank.probes[j].id.clone(),
                        category: self.bank.probes[j].category.clone(),
                        delta: row.tokens - self.baseline,
                    })
                })
                .collect(),
            kind: kind.into(),
            confidence,
            top: Some(top.clone()),
            claim,
            unknown: posterior.unknown,
            alien: posterior.alien,
            classes: posterior.classes.into_iter().take(10).collect(),
            labs: posterior.labs.into_iter().take(5).collect(),
        }
    }

    fn roots(&mut self, atom: Atom, j: usize) -> Arc<Vec<f64>> {
        let key = (j, atom.kind, atom.class);
        if let Some(cached) = self.roots.get(&key) {
            return cached.clone();
        }
        let values = self.bank.values.iter().map(|c| c[j][0]).collect::<Vec<_>>();
        let low = values.iter().min().copied().unwrap_or(0) - 24;
        let high = values.iter().max().copied().unwrap_or(0) + 24;
        let mut roots = (low..=high)
            .map(|y| {
                if atom.kind == 2 {
                    self.bank
                        .values
                        .iter()
                        .map(|c| geometric(y - c[j][0], self.bank.alien_scale[j]).exp())
                        .sum()
                } else {
                    residual(
                        y - self.bank.values[atom.class][j][0],
                        if atom.kind == 0 { 0.06 } else { 0.4 },
                    )
                    .exp()
                }
            })
            .collect::<Vec<f64>>();
        let norm = roots.iter().sum::<f64>();
        for value in &mut roots {
            *value = (*value / norm).sqrt();
        }
        let roots = Arc::new(roots);
        self.roots.insert(key, roots.clone());
        roots
    }

    fn plan(&mut self, posterior: Option<&Posterior>) -> Option<usize> {
        let mut atoms = Vec::new();
        if let Some(p) = posterior {
            for score in p.classes.iter().take(24) {
                let class = self.bank.classes.iter().position(|c| c.id == score.id)?;
                atoms.push(Atom {
                    class,
                    kind: 0,
                    weight: score.exact,
                });
                if score.related > 0. {
                    atoms.push(Atom {
                        class,
                        kind: 1,
                        weight: score.related,
                    });
                }
            }
            if p.alien > 0. {
                atoms.push(Atom {
                    class: 0,
                    kind: 2,
                    weight: p.alien,
                });
            }
        } else {
            atoms.extend((0..self.bank.classes.len()).map(|class| Atom {
                class,
                kind: 0,
                weight: 1.,
            }));
        }
        let total = atoms
            .iter()
            .map(|a| a.weight)
            .sum::<f64>()
            .max(f64::MIN_POSITIVE);
        let mut pairs = Vec::new();
        for (a, left) in atoms.iter().enumerate() {
            for (b, right) in atoms.iter().enumerate().skip(a + 1) {
                if (left.kind == 0 || right.kind == 0)
                    && !(left.kind == 0 && right.kind == 0 && left.class == right.class)
                {
                    pairs.push((a, b, (left.weight * right.weight).sqrt() / total));
                }
            }
        }
        let mut best = (None, 0.);
        for j in 0..self.bank.probes.len() {
            if self.asked.contains(&j) {
                continue;
            }
            let roots = atoms.iter().map(|a| self.roots(*a, j)).collect::<Vec<_>>();
            let gain = pairs
                .iter()
                .map(|(a, b, weight)| {
                    let coefficient = roots[*a]
                        .iter()
                        .zip(roots[*b].iter())
                        .map(|(x, y)| x * y)
                        .sum::<f64>();
                    weight * (1. - coefficient)
                })
                .sum::<f64>();
            if gain > best.1 {
                best = (Some(j), gain);
            }
        }
        if best.1 < 1e-4 {
            None
        } else {
            best.0
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn fixture() -> Value {
        let probes = (0..8)
            .map(|j| {
                json!({
                    "id": format!("p{j}"), "category": "synthetic", "text": format!("probe {j}")
                })
            })
            .collect::<Vec<_>>();
        json!({
            "schema": "tokenizer-bank-v1", "generated_at": "2026-09-30",
            "source": { "tool": "fixture", "archive_manifest_sha256": "0".repeat(64), "tokenizers":3, "candidates":8 },
            "wrapper": {"prefix":"Reply OK.\n<", "suffix":">"}, "probes": probes,
            "classes": [
                { "id":"alpha","lab":"a","lab_name":"A","series":"a","members":["a/x"],"aliases":["^alpha"],"counts":[10,20,30,40,50,60,70,80] },
                { "id":"beta","lab":"b","lab_name":"B","series":"b","members":["b/x"],"aliases":["^beta"],"counts":[30,40,50,60,70,80,90,100] },
                { "id":"gamma","lab":"c","lab_name":"C","series":"c","members":["c/x"],"aliases":["^gamma"],"counts":[80,50,90,70,40,20,100,30] }
            ],
            "api_models":[{"pattern":"^vendor-alpha","vendor":"A","class":"alpha"},{"pattern":"^private","vendor":"Private","class":null}]
        })
    }

    pub(in crate::dubias) fn bank() -> Arc<Bank> {
        Arc::new(Bank::parse(&serde_json::to_vec(&fixture()).unwrap()).unwrap())
    }

    #[test]
    fn adaptive_probes_classify_lineage_and_repeated_baseline_marks_drift() {
        let bank = bank();
        for c in 0..bank.classes.len() {
            let mut session = Classifier::new(bank.clone(), 23, 8).unwrap();
            while let Some((j, prompt)) = session.next() {
                assert_eq!(prompt, bank.wrap(&bank.probes[j].text));
                session.observe(j, bank.classes[c].counts[j]).unwrap();
            }
            assert!((4..=8).contains(&session.asked.len()));
            session.baseline_again(23).unwrap();
            let report = session.report(&bank.classes[c].id);
            assert_eq!(report.top.as_ref().unwrap().id, bank.classes[c].id);
            assert_eq!(report.kind, "exact");
            assert!((report.confidence - 0.9869382293314126).abs() < 1e-10);
            assert_eq!(report.claim.unwrap().status, "consistent");
        }
        let mut session = Classifier::new(bank.clone(), 23, 8).unwrap();
        while let Some((j, _)) = session.next() {
            session.observe(j, bank.classes[0].counts[j]).unwrap();
        }
        session.baseline_again(24).unwrap();
        let report = session.report("vendor-alpha");
        assert!(report.baseline_drift);
        assert!(report.attention());
        assert_eq!(report.claim.unwrap().status, "uncertain");
    }

    #[test]
    fn unrelated_counts_do_not_force_a_known_match_or_identify_unpublished_tokenizers() {
        let bank = bank();
        let mut session = Classifier::new(bank, 12, 8).unwrap();
        while let Some((j, _)) = session.next() {
            let delta = session.bank.classes[0].counts[j] + 50;
            session.observe(j, delta).unwrap();
        }
        session.baseline_again(12).unwrap();
        let report = session.report("private-model");
        assert_eq!(report.kind, "unknown");
        assert!(report.unknown > 0.99);
        assert_eq!(report.claim.unwrap().status, "uncertain");
    }

    #[test]
    fn alternatives_and_offset_fit_do_not_turn_noise_into_a_new_tokenizer() {
        let mut value = fixture();
        value["classes"][0]["alternatives"] = json!({"0":[10,11]});
        let bank = Bank::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
        let rows = vec![
            Datum {
                probe: None,
                tokens: 20,
            },
            Datum {
                probe: Some(0),
                tokens: 31,
            },
            Datum {
                probe: Some(1),
                tokens: 40,
            },
            Datum {
                probe: Some(2),
                tokens: 50,
            },
            Datum {
                probe: Some(3),
                tokens: 60,
            },
        ];
        let p = bank.posterior(&rows, 20);
        assert_eq!(p.classes[0].id, "alpha");
        assert_eq!(p.classes[0].matched, 4);
        assert!(p.classes[0].exact > 0.95);
        let sum = p.alien + p.classes.iter().map(|s| s.exact + s.related).sum::<f64>();
        assert!((sum - 1.).abs() < 1e-10);
    }

    #[test]
    fn negative_lookahead_aliases_match_the_upstream_exclusions() {
        for (alias, yes, no) in [
            (
                "^deepseek-r1(?!-distill)",
                "deepseek-r1-0528",
                "deepseek-r1-distill-qwen",
            ),
            ("^step-?3(?!-?vl)", "step-3.5", "step-3-vl"),
            (r"^deepseek-v2(?!\d)", "deepseek-v2.5", "deepseek-v20"),
            (r"^glm-4(?!\.7-flash)", "glm-4.7", "glm-4.7-flash"),
        ] {
            let pattern = Pattern::new(alias).unwrap();
            assert!(pattern.matches(yes));
            assert!(pattern.matches(&yes.to_uppercase()));
            assert!(!pattern.matches(no));
        }
    }

    #[test]
    fn reject_truncation_bad_schema_counts_references_and_malformed_patterns() {
        let valid = fixture();
        for (path, replacement) in [
            (vec!["schema"], json!("old")),
            (vec!["wrapper", "prefix"], json!(null)),
        ] {
            let mut value = valid.clone();
            let mut target = &mut value;
            for field in path {
                target = &mut target[field];
            }
            *target = replacement;
            assert!(Bank::parse(&serde_json::to_vec(&value).unwrap()).is_err());
        }
        for corrupt in 0..6 {
            let mut value = valid.clone();
            match corrupt {
                0 => value["classes"][1]["id"] = json!("alpha"),
                1 => value["classes"][0]["counts"] = json!([1]),
                2 => value["classes"][0]["counts"][0] = json!(i64::MIN),
                3 => value["api_models"][0]["class"] = json!("missing"),
                4 => value["classes"][0]["aliases"] = json!(["[bad"]),
                _ => value["classes"][0]["alternatives"] = json!({"9000":[1]}),
            }
            assert!(
                Bank::parse(&serde_json::to_vec(&value).unwrap()).is_err(),
                "corrupt case {corrupt}"
            );
        }
        assert!(Bank::parse(b"{").is_err());
        assert!(pinned(&serde_json::to_vec(&valid).unwrap()).is_err());
        let mut session = Classifier::new(bank(), 1, 4).unwrap();
        assert!(session.observe(0, 1).is_err());
        let (j, _) = session.next().unwrap();
        assert!(session.next().is_none());
        assert!(session.baseline_again(1).is_err());
        assert!(session.observe(j + 1, 1).is_err());
        session.observe(j, 10).unwrap();
        assert!(session.observe(j, 10).is_err());
    }

    #[test]
    #[ignore = "requires EXO_DUBIAS_TOKENIZER_BANK pointing to the pinned public bank"]
    fn full_bank_replays_every_archived_class_without_provider_requests() {
        let path =
            std::env::var_os("EXO_DUBIAS_TOKENIZER_BANK").expect("set EXO_DUBIAS_TOKENIZER_BANK");
        let bank = Arc::new(pinned(&std::fs::read(path).unwrap()).unwrap());
        assert_eq!(bank.probes.len(), 72);
        assert_eq!(bank.classes.len(), 62);
        assert_eq!(bank.source.tokenizers, 290);
        let mut exact = 0;
        let mut confident = 0;
        let mut mismatches = Vec::new();
        for c in 0..bank.classes.len() {
            let mut session = Classifier::new(bank.clone(), 37, 20).unwrap();
            while let Some((j, _)) = session.next() {
                session.observe(j, bank.classes[c].counts[j]).unwrap();
            }
            session.baseline_again(37).unwrap();
            let report = session.report("");
            let top = report.top.unwrap();
            if top.id == bank.classes[c].id {
                exact += 1;
            } else {
                mismatches.push(format!("{} -> {}", bank.classes[c].id, top.id));
            }
            if top.exact >= 0.99 {
                confident += 1;
            }
            assert!(report.samples.len() <= 20);
        }
        eprintln!(
            "Full tokenizer bank: {exact}/62 first-ranked, {confident}/62 >=99%; {mismatches:?}"
        );
        assert_eq!(exact, 62, "{mismatches:?}");
        assert!(confident >= 60);
    }
}
