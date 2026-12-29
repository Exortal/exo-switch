//! What each model costs. The built-in list is adapted from CC Switch (see
//! THIRD_PARTY_NOTICES.md); a person's own prices are kept apart and win.

use crate::config::data_dir;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;

const BUILT_IN: &str = include_str!("prices.json");
const MAX_PRICE: f64 = 100_000.0;

/// US dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(from = "[f64; 4]", into = "[f64; 4]")]
pub struct Price {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

impl From<[f64; 4]> for Price {
    fn from([input, output, cache_read, cache_write]: [f64; 4]) -> Self {
        Price {
            input,
            output,
            cache_read,
            cache_write,
        }
    }
}

impl From<Price> for [f64; 4] {
    fn from(p: Price) -> Self {
        [p.input, p.output, p.cache_read, p.cache_write]
    }
}

pub struct Tokens {
    /// New input, including what was written to the cache.
    pub fresh: u64,
    pub written: u64,
    pub cached: u64,
    pub output: u64,
}

impl Price {
    pub fn micros(&self, t: &Tokens) -> u64 {
        self.parts(t).iter().sum::<f64>().round() as u64
    }

    /// Millionths of a dollar for new input, writing to the cache, cached input and output.
    pub fn parts(&self, t: &Tokens) -> [f64; 4] {
        let written = t.written.min(t.fresh);
        // Most vendors don't charge extra for writing to the cache and list no price.
        let write_price = if self.cache_write > 0.0 {
            self.cache_write
        } else {
            self.input
        };
        [
            (t.fresh - written) as f64 * self.input,
            written as f64 * write_price,
            t.cached as f64 * self.cache_read,
            t.output as f64 * self.output,
        ]
    }
}

fn key(model: &str) -> String {
    model.trim().to_lowercase().replace('.', "-")
}

/// The names to look a model up by, most exact first: `exo/one/openai/gpt-5.5-high`
/// is priced as `gpt-5-5`.
fn names(model: &str) -> Vec<String> {
    let base = model.trim().trim_end_matches("[1m]");
    let base = crate::aggregation::parse(base).map_or(base, |(_, model)| model);
    let mut out = vec![key(base)];
    let mut name = key(base.rsplit('/').next().unwrap_or(base));
    out.push(name.clone());
    if let Some((front, _)) = name.split_once([':', '@']) {
        name = front.to_string();
        out.push(name.clone());
    }
    loop {
        let shorter = without_date(&name).or_else(|| {
            [
                "-latest",
                "-preview",
                "-thinking",
                "-minimal",
                "-low",
                "-medium",
                "-high",
                "-xhigh",
            ]
            .iter()
            .find_map(|end| name.strip_suffix(end).map(str::to_string))
        });
        let Some(shorter) = shorter.filter(|s| !s.is_empty()) else {
            break;
        };
        name = shorter;
        out.push(name.clone());
    }
    out
}

fn without_date(name: &str) -> Option<String> {
    let digits = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
    let (front, last) = name.rsplit_once('-')?;
    if digits(last, 8) && last.starts_with("20") {
        return Some(front.to_string());
    }
    let (front, month) = front.rsplit_once('-')?;
    let (front, year) = front.rsplit_once('-')?;
    (digits(last, 2) && digits(month, 2) && digits(year, 4) && year.starts_with("20"))
        .then(|| front.to_string())
}

fn built_in() -> &'static HashMap<String, Price> {
    static LIST: OnceLock<HashMap<String, Price>> = OnceLock::new();
    LIST.get_or_init(|| {
        let list: BTreeMap<String, Price> = serde_json::from_str(BUILT_IN).unwrap_or_default();
        list.into_iter()
            .map(|(model, price)| (key(&model), price))
            .collect()
    })
}

fn path() -> PathBuf {
    data_dir().join("prices.json")
}

/// The person's own prices. A damaged file is an error, so saving can't wipe it.
pub fn own() -> Result<BTreeMap<String, Price>, String> {
    match fs::read_to_string(path()) {
        Ok(text) => serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("Can't read your prices in {}: {e}", path().display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(format!("Can't read {}: {e}", path().display())),
    }
}

/// Saves a price, or with `None` goes back to the built-in one.
pub fn set(model: &str, price: Option<Price>) -> Result<(), String> {
    let model = model.trim();
    let model = crate::aggregation::parse(model).map_or(model, |(_, model)| model);
    if model.is_empty() || model.len() > 200 || model.chars().any(char::is_control) {
        return Err("Enter a model name.".into());
    }
    if let Some(p) = price {
        let all: [f64; 4] = p.into();
        if all.iter().any(|v| !(0.0..=MAX_PRICE).contains(v)) {
            return Err("Prices are dollars per million tokens, from 0 up.".into());
        }
    }
    let mut prices = own()?;
    prices.retain(|name, _| key(name) != key(model));
    if let Some(price) = price {
        prices.insert(model.to_string(), price);
    }
    let text = serde_json::to_string_pretty(&prices).map_err(|e| e.to_string())?;
    crate::config::atomic_write_file(&path(), text.as_bytes())
}

/// Prices as they are now, for one pass over the events.
pub struct Book {
    own: HashMap<String, Price>,
}

impl Book {
    pub fn open() -> Self {
        let own = own().unwrap_or_default();
        Book {
            own: own
                .into_iter()
                .map(|(model, price)| (key(&model), price))
                .collect(),
        }
    }

    /// The price and whether the person set it. `None` when nobody knows it.
    pub fn find(&self, model: &str) -> Option<(Price, bool)> {
        let names = names(model);
        let own = names
            .iter()
            .find_map(|n| self.own.get(n))
            .map(|p| (*p, true));
        own.or_else(|| {
            names
                .iter()
                .find_map(|n| built_in().get(n))
                .map(|p| (*p, false))
        })
        .or_else(|| {
            names
                .iter()
                .any(|n| n.ends_with("-free"))
                .then(|| ([0.0; 4].into(), false))
        })
    }
}
