//! Counts each request once, however many logs it is in.

use super::{CompactEvent, StringInterner, PROXY};
use chrono::{Local, NaiveDate, TimeZone};
use std::collections::{HashMap, HashSet};

/// An app may write its log long after the answer, for example once its tools ran.
const SAME_REQUEST_SECONDS: u64 = 600;
/// Exo's older log lines lack the cached part, so only the output can be compared.
const OLD_LINE_SECONDS: u64 = 4;

pub fn without_repeats(events: Vec<CompactEvent>, models: &StringInterner) -> Vec<CompactEvent> {
    let (daily, rest): (Vec<_>, Vec<_>) = events.into_iter().partition(|e| e.daily);
    let (proxy, rest): (Vec<_>, Vec<_>) = rest.into_iter().partition(|e| e.source_id == PROXY);
    let (imported, own): (Vec<_>, Vec<_>) = rest.into_iter().partition(|e| e.imported);

    let proxy = one_per_id(proxy);
    let own = one_per_id(own);
    let mut left = Days::new(&own);

    let mut seen = Requests::default();
    for (i, e) in proxy.iter().enumerate() {
        seen.add(i, e, models);
    }
    let turns = Turns::new(&proxy, models);
    let mut out = proxy;
    let mut unmatched: Vec<_> = own
        .iter()
        .copied()
        .filter(|e| !seen.take(e, models) && !turns.covers(e, models))
        .collect();

    // CC Switch reads the same logs, so its copies are compared with all of them.
    let mut seen = Requests::default();
    for (i, e) in own.iter().chain(&out).enumerate() {
        seen.add(i, e, models);
    }
    let kept: Vec<_> = one_per_id(imported)
        .into_iter()
        .filter(|e| !seen.take(e, models))
        .collect();
    left.add(&kept);
    unmatched.extend(kept);
    out.extend(unmatched);
    out.extend(daily.into_iter().filter_map(|e| left.rest_of(e)));
    out
}

/// Keeps the most complete copy of each request: a streamed answer is logged as it
/// grows, and forked or resumed chats copy their history into a new file.
fn one_per_id(events: Vec<CompactEvent>) -> Vec<CompactEvent> {
    let known: HashSet<(u8, u64)> = events
        .iter()
        .filter(|e| e.id != 0)
        .map(|e| (e.source_id, e.id))
        .collect();
    let mut place: HashMap<(u8, u64), usize> = HashMap::new();
    let mut out: Vec<CompactEvent> = Vec::with_capacity(events.len());
    for e in events {
        if e.copy_of != 0 && known.contains(&(e.source_id, e.copy_of)) {
            continue;
        }
        if e.id == 0 {
            out.push(e);
            continue;
        }
        match place.get(&(e.source_id, e.id)) {
            Some(&i) if size(&e) > size(&out[i]) => {
                out[i] = CompactEvent {
                    ts: out[i].ts.min(e.ts),
                    ..e
                }
            }
            Some(&i) => out[i].ts = out[i].ts.min(e.ts),
            None => {
                place.insert((e.source_id, e.id), out.len());
                out.push(e);
            }
        }
    }
    out
}

fn size(e: &CompactEvent) -> (u64, u64) {
    (e.output_tokens, input(e))
}

fn input(e: &CompactEvent) -> u64 {
    e.fresh_input.saturating_add(e.cached_input)
}

/// Requests that can each stand for one line in another log.
struct Candidate {
    index: usize,
    time: i64,
    input: u64,
    legacy: bool,
}

#[derive(Default)]
struct Requests {
    by_output: HashMap<(String, u64), Vec<Candidate>>,
    used: HashSet<usize>,
}

impl Requests {
    fn add(&mut self, index: usize, e: &CompactEvent, models: &StringInterner) {
        if e.output_tokens > 0 || input(e) > 0 {
            self.by_output
                .entry((bare(models.resolve(e.model_id)), e.output_tokens))
                .or_default()
                .push(Candidate {
                    index,
                    time: e.ts,
                    input: input(e),
                    // Early Exo logs could report zero fresh input on a cache
                    // hit. Do not apply that heuristic to new or harness logs.
                    legacy: e.source_id == PROXY && e.id == 0 && e.fresh_input == 0,
                });
        }
    }

    /// Prefer an exact token match and consume each candidate at most once.
    fn take(&mut self, e: &CompactEvent, models: &StringInterner) -> bool {
        let Some(candidates) = self
            .by_output
            .get(&(bare(models.resolve(e.model_id)), e.output_tokens))
        else {
            return false;
        };
        let best = candidates
            .iter()
            .filter(|c| {
                let apart = c.time.abs_diff(e.ts);
                let old_line = c.legacy
                    && e.output_tokens > 0
                    && c.input < input(e)
                    && apart <= OLD_LINE_SECONDS;
                !self.used.contains(&c.index)
                    && (c.input == input(e) && apart <= SAME_REQUEST_SECONDS || old_line)
            })
            .min_by_key(|c| (c.input != input(e), c.time.abs_diff(e.ts)));
        let Some(best) = best else { return false };
        self.used.insert(best.index)
    }
}

/// Grok Build logs one total per turn, which no single request can match. If Exo
/// handled that model during the turn, Exo has already counted it.
struct Turns(HashMap<String, Vec<i64>>);

impl Turns {
    fn new(proxy: &[CompactEvent], models: &StringInterner) -> Self {
        let mut by_model: HashMap<String, Vec<i64>> = HashMap::new();
        for e in proxy {
            by_model
                .entry(bare(models.resolve(e.model_id)))
                .or_default()
                .push(e.ts);
        }
        Turns(by_model)
    }

    fn covers(&self, e: &CompactEvent, models: &StringInterner) -> bool {
        e.source_id == super::GROK
            && self
                .0
                .get(&bare(models.resolve(e.model_id)))
                .is_some_and(|times| {
                    times.iter().any(|ts| {
                        (e.ts.saturating_sub(SAME_REQUEST_SECONDS as i64)..=e.ts.saturating_add(5))
                            .contains(ts)
                    })
                })
    }
}

fn bare(model: &str) -> String {
    let model = crate::aggregation::parse(model).map_or(model, |(_, model)| model);
    model.rsplit('/').next().unwrap_or(model).to_lowercase()
}

/// What was already counted per day and app, to take off CC Switch's daily totals.
struct Days(HashMap<(NaiveDate, u8), [u64; 5]>);

impl Days {
    fn new(events: &[CompactEvent]) -> Self {
        let mut days = Days(HashMap::new());
        days.add(events);
        days
    }

    fn add(&mut self, events: &[CompactEvent]) {
        for e in events {
            let Some(at) = Local.timestamp_opt(e.ts, 0).single() else {
                continue;
            };
            let sum = self.0.entry((at.date_naive(), e.source_id)).or_default();
            for (sum, n) in sum.iter_mut().zip(numbers(e)) {
                *sum += n;
            }
        }
    }

    fn rest_of(&mut self, mut e: CompactEvent) -> Option<CompactEvent> {
        let day = Local.timestamp_opt(e.ts, 0).single()?.date_naive();
        let mut rest = numbers(&e);
        if let Some(counted) = self.0.get_mut(&(day, e.source_id)) {
            for (rest, counted) in rest.iter_mut().zip(counted) {
                let off = (*rest).min(*counted);
                *rest -= off;
                *counted -= off;
            }
        }
        let [requests, fresh, written, cached, output] = rest;
        if fresh + cached + output == 0 && requests == 0 {
            return None;
        }
        e.requests = requests as u32;
        e.failed = e.failed.min(e.requests);
        e.fresh_input = fresh;
        e.written = written.min(fresh);
        e.cached_input = cached;
        e.output_tokens = output;
        Some(e)
    }
}

fn numbers(e: &CompactEvent) -> [u64; 5] {
    [
        e.requests as u64,
        e.fresh_input,
        e.written,
        e.cached_input,
        e.output_tokens,
    ]
}
