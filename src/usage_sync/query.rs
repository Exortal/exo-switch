//! Answers what the Usage page asks: one period, narrowed by app, provider, model and status.

use super::*;

const PAGE_SIZE: usize = 50;
const PAGE_SIZES: std::ops::RangeInclusive<usize> = 10..=200;

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct UsageQuery {
    pub range: String,
    pub start: String,
    pub end: String,
    /// The app, by the name shown on the page.
    pub source: String,
    pub provider: String,
    pub model: String,
    /// `ok`, `failed` or a status code.
    pub status: String,
    /// Which page of requests, from 0.
    pub page: usize,
    pub page_size: usize,
}

struct Period {
    range: String,
    start_ts: i64,
    end_ts: i64,
    chart: &'static str,
    start: NaiveDate,
    end: NaiveDate,
}

impl Period {
    fn of(q: &UsageQuery, now: DateTime<Local>) -> Period {
        let today = now.date_naive();
        let until_now = now.timestamp() + 60;
        let range = match q.range.trim() {
            "" => "today",
            range => range,
        };
        let days = |count: i64| {
            let start = today - ChronoDuration::days(count - 1);
            (local_start_of_day(start), until_now, "daily", start, today)
        };
        let (start_ts, end_ts, chart, start, end) = match range {
            "24h" => {
                let start = (now - ChronoDuration::hours(23)).timestamp();
                (
                    start,
                    until_now,
                    "hourly",
                    today - ChronoDuration::days(1),
                    today,
                )
            }
            "7d" => days(7),
            "14d" => days(14),
            "30d" => days(30),
            "all" => (
                0,
                until_now,
                "heatmap",
                today - ChronoDuration::days(370),
                today,
            ),
            "custom" => {
                let a = parse_date_param(&q.start).unwrap_or(today);
                let b = parse_date_param(&q.end).unwrap_or(today);
                let (start, end) = (a.min(b), a.max(b));
                let chart = match (end - start).num_days() {
                    0 => "hourly",
                    1..=45 => "daily",
                    _ => "heatmap",
                };
                (
                    local_start_of_day(start),
                    local_end_of_day(end),
                    chart,
                    start,
                    end,
                )
            }
            _ => (local_start_of_day(today), until_now, "hourly", today, today),
        };
        Period {
            range: range.to_string(),
            start_ts,
            end_ts,
            chart,
            start,
            end,
        }
    }
}

/// Everything counted at one moment, with its names and prices.
struct Snapshot {
    events: Arc<Vec<CompactEvent>>,
    providers: StringInterner,
    models: StringInterner,
    prices: Vec<Option<(Price, bool)>>,
}

/// The events that match, with what each cost, and what else could be picked.
#[derive(Default)]
struct Selection<'a> {
    rows: Vec<(&'a CompactEvent, u64)>,
    sources: BTreeMap<&'a str, u64>,
    providers: BTreeMap<&'a str, u64>,
    models: BTreeMap<&'a str, u64>,
    statuses: BTreeMap<u16, u64>,
}

impl Snapshot {
    fn price(&self, ev: &CompactEvent) -> Option<(Price, bool)> {
        self.prices.get(ev.model_id as usize).copied().flatten()
    }

    fn select(&self, q: &UsageQuery, period: &Period) -> Selection<'_> {
        let same = |wanted: &str, name: &str| {
            wanted.trim().is_empty() || wanted.trim().eq_ignore_ascii_case(name)
        };
        let mut found = Selection::default();
        for ev in self
            .events
            .iter()
            .filter(|ev| (period.start_ts..=period.end_ts).contains(&ev.ts))
        {
            let requests = ev.requests as u64;
            // Each choice only offers what the one before it left.
            let source = source_name(ev.source_id);
            *found.sources.entry(source).or_default() += requests;
            if !same(&q.source, source) {
                continue;
            }
            let provider = self.providers.resolve(ev.provider_id);
            *found.providers.entry(provider).or_default() += requests;
            if !same(&q.provider, provider) {
                continue;
            }
            let model = self.models.resolve(ev.model_id);
            *found.models.entry(model).or_default() += requests;
            if !same(&q.model, model) {
                continue;
            }
            if !ev.daily {
                *found.statuses.entry(ev.status).or_default() += requests;
            }
            if has_status(ev, q.status.trim()) {
                let cost = self
                    .price(ev)
                    .map_or(0, |(price, _)| price.micros(&ev.tokens()));
                found.rows.push((ev, cost));
            }
        }
        found
    }

    fn log_row(&self, ev: &CompactEvent, cost: u64) -> Value {
        let at = local_time(ev.ts);
        let parts = self.price(ev).map(|(price, _)| {
            price
                .parts(&ev.tokens())
                .map(|micros| dollars(micros.round() as u64))
        });
        json!({
            "ts": ev.ts,
            "time": at.format("%H:%M:%S").to_string(),
            "date": at.format("%Y-%m-%d").to_string(),
            "source": source_name(ev.source_id),
            "provider": self.providers.resolve(ev.provider_id),
            "model": self.models.resolve(ev.model_id),
            "cost": dollars(cost),
            "cost_parts": parts,
            "fresh_input": ev.fresh_input,
            "cache_written": ev.written.min(ev.fresh_input),
            "cached_input": ev.cached_input,
            "output_tokens": ev.output_tokens,
            "ttft_ms": ev.ttft_ms,
            "status": ev.status,
        })
    }

    fn csv_row(&self, ev: &CompactEvent, cost: u64) -> String {
        let at = local_time(ev.ts);
        let or_blank = |known: bool, text: String| if known { text } else { String::new() };
        [
            at.format("%Y-%m-%d").to_string(),
            or_blank(!ev.daily, at.format("%H:%M:%S").to_string()),
            csv_text(source_name(ev.source_id)),
            csv_text(self.providers.resolve(ev.provider_id)),
            csv_text(self.models.resolve(ev.model_id)),
            or_blank(!ev.daily, ev.status.to_string()),
            ev.requests.to_string(),
            ev.failed.to_string(),
            ev.fresh_input.to_string(),
            ev.written.min(ev.fresh_input).to_string(),
            ev.cached_input.to_string(),
            ev.output_tokens.to_string(),
            (ev.fresh_input + ev.cached_input + ev.output_tokens).to_string(),
            or_blank(ev.ttft_ms > 0, ev.ttft_ms.to_string()),
            or_blank(
                self.price(ev).is_some(),
                format!("{:.6}", cost as f64 / 1e6),
            ),
        ]
        .join(",")
    }
}

impl UsageSyncStore {
    fn snapshot(&self) -> Snapshot {
        let guard = self.inner.lock().unwrap();
        let book = Book::open();
        Snapshot {
            events: Arc::clone(&guard.all_events),
            providers: guard.providers.clone(),
            models: guard.models.clone(),
            prices: guard
                .models
                .items
                .iter()
                .map(|model| book.find(model))
                .collect(),
        }
    }

    pub fn query(&self, q: &UsageQuery) -> Value {
        let (files_scanned, total_events, synced_at) = self.sync_if_needed(false);
        let snapshot = self.snapshot();
        let now = Local::now();
        let period = Period::of(q, now);
        let found = snapshot.select(q, &period);

        let mut answer = json!({
            "ok": true,
            "range": period.range,
            "start_date": period.start.format("%Y-%m-%d").to_string(),
            "end_date": period.end.format("%Y-%m-%d").to_string(),
            "chart_mode": period.chart,
            "summary": summary(&snapshot, &found.rows),
            "buckets": build_buckets(&found.rows, period.chart, &period.range, period.start, period.end, now),
            "filter_options": {
                "sources": options(&found.sources),
                "providers": options(&found.providers),
                "models": options(&found.models),
                "statuses": found.statuses.iter().map(|(code, requests)| json!({"code": code, "requests": requests})).collect::<Vec<_>>(),
            },
            "sync": {
                "synced_at": synced_at,
                "files_scanned": files_scanned,
                "total_events": total_events,
            }
        });
        add_groups(&mut answer, &snapshot, &found.rows);
        add_page(&mut answer, &snapshot, &found.rows, q);
        answer
    }

    /// Everything the page is showing, for a spreadsheet. CC Switch's old days are
    /// one line per day and model.
    pub fn export_csv(&self, q: &UsageQuery) -> String {
        self.sync_if_needed(false);
        let snapshot = self.snapshot();
        let found = snapshot.select(q, &Period::of(q, Local::now()));
        let mut out = String::from("\u{feff}Date,Time,App,Provider,Model,Status,Requests,Failed,New input,Written to cache,Cached input,Output,Total tokens,First token (ms),Estimated cost (USD)\r\n");
        for (ev, cost) in &found.rows {
            out.push_str(&snapshot.csv_row(ev, *cost));
            out.push_str("\r\n");
        }
        out
    }
}

fn has_status(ev: &CompactEvent, wanted: &str) -> bool {
    match wanted {
        "" => true,
        "ok" => ev.failed < ev.requests,
        "failed" => ev.failed > 0,
        code => !ev.daily && code.parse() == Ok(ev.status),
    }
}

fn summary(snapshot: &Snapshot, rows: &[(&CompactEvent, u64)]) -> Value {
    let mut all = Totals::default();
    let (mut unpriced, mut wait_total, mut waits) = (0u64, 0u64, 0u64);
    for (ev, cost) in rows {
        all.add(ev, *cost);
        if ev.ttft_ms > 0 {
            wait_total += ev.ttft_ms as u64;
            waits += 1;
        }
        if snapshot.price(ev).is_none() {
            unpriced += ev.fresh_input + ev.cached_input + ev.output_tokens;
        }
    }
    let success_rate = if all.requests > 0 {
        percent(all.requests - all.failed, all.requests)
    } else {
        100.0
    };
    json!({
        "total_cost": (all.cost_micros as f64 / 10_000.0).round() / 100.0,
        "total_requests": all.requests,
        "failed_requests": all.failed,
        "total_tokens": all.fresh + all.cached + all.output,
        "fresh_input": all.fresh,
        "cached_input": all.cached,
        "output_tokens": all.output,
        "cache_hit_rate": percent(all.cached, all.fresh + all.cached),
        "avg_ttft_ms": wait_total.checked_div(waits).unwrap_or(0),
        "success_rate": success_rate,
        "unpriced_tokens": unpriced,
    })
}

fn add_groups(answer: &mut Value, snapshot: &Snapshot, rows: &[(&CompactEvent, u64)]) {
    let mut sources: HashMap<u8, Totals> = HashMap::new();
    let mut providers: HashMap<u16, Totals> = HashMap::new();
    let mut models: HashMap<(u16, u16), Totals> = HashMap::new();
    for (ev, cost) in rows {
        sources.entry(ev.source_id).or_default().add(ev, *cost);
        providers.entry(ev.provider_id).or_default().add(ev, *cost);
        models
            .entry((ev.provider_id, ev.model_id))
            .or_default()
            .add(ev, *cost);
    }
    answer["sources"] = largest_first(
        sources
            .into_iter()
            .map(|(id, totals)| totals.row(json!({ "source": source_name(id) }))),
    );
    answer["providers"] = largest_first(
        providers
            .into_iter()
            .map(|(id, totals)| totals.row(json!({ "provider": snapshot.providers.resolve(id) }))),
    );
    answer["models"] = largest_first(models.into_iter().map(|((provider, model), totals)| {
        let price = snapshot.prices.get(model as usize).copied().flatten();
        totals.row(json!({
            "provider": snapshot.providers.resolve(provider),
            "model": snapshot.models.resolve(model),
            "price": price.map(|(price, _)| price),
            "own_price": price.is_some_and(|(_, own)| own),
        }))
    }));
}

fn add_page(
    answer: &mut Value,
    snapshot: &Snapshot,
    rows: &[(&CompactEvent, u64)],
    q: &UsageQuery,
) {
    let size = match q.page_size {
        0 => PAGE_SIZE,
        size => size.clamp(*PAGE_SIZES.start(), *PAGE_SIZES.end()),
    };
    let total = rows.iter().filter(|(ev, _)| !ev.daily).count();
    let pages = total.div_ceil(size).max(1);
    let page = q.page.min(pages - 1);
    let logs = rows
        .iter()
        .filter(|(ev, _)| !ev.daily)
        .skip(page * size)
        .take(size);
    answer["logs"] = logs.map(|(ev, cost)| snapshot.log_row(ev, *cost)).collect();
    answer["log_total"] = json!(total);
    answer["log_pages"] = json!(pages);
    answer["log_page"] = json!(page);
    answer["log_page_size"] = json!(size);
}

/// Most used first.
fn options(counts: &BTreeMap<&str, u64>) -> Vec<Value> {
    let mut counts: Vec<_> = counts.iter().collect();
    counts.sort_by_key(|(_, requests)| std::cmp::Reverse(**requests));
    counts
        .into_iter()
        .map(|(name, requests)| json!({ "name": name, "requests": requests }))
        .collect()
}

/// Names come from logs, so they are quoted, and never start a formula.
fn csv_text(text: &str) -> String {
    let safe = if text.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{text}")
    } else {
        text.to_string()
    };
    if safe.contains([',', '"', '\n', '\r']) {
        return format!("\"{}\"", safe.replace('"', "\"\""));
    }
    safe
}

fn local_time(ts: i64) -> DateTime<Local> {
    Local
        .timestamp_opt(ts, 0)
        .single()
        .unwrap_or_else(Local::now)
}

fn dollars(micros: u64) -> f64 {
    (micros as f64 / 100.0).round() / 10_000.0
}

fn percent(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        return 0.0;
    }
    (part as f64 / whole as f64 * 1000.0).round() / 10.0
}

#[derive(Default)]
struct Totals {
    requests: u64,
    failed: u64,
    fresh: u64,
    cached: u64,
    output: u64,
    cost_micros: u64,
}

impl Totals {
    fn add(&mut self, ev: &CompactEvent, cost: u64) {
        self.requests += ev.requests as u64;
        self.failed += ev.failed as u64;
        self.fresh += ev.fresh_input;
        self.cached += ev.cached_input;
        self.output += ev.output_tokens;
        self.cost_micros += cost;
    }

    /// `row` with these numbers added.
    fn row(&self, mut row: Value) -> Value {
        let input = self.fresh + self.cached;
        row["requests"] = json!(self.requests);
        row["failed"] = json!(self.failed);
        row["fresh_input"] = json!(self.fresh);
        row["cached_input"] = json!(self.cached);
        row["output_tokens"] = json!(self.output);
        row["tokens"] = json!(input + self.output);
        row["cost"] = json!(dollars(self.cost_micros));
        row["cache_hit_rate"] = json!(percent(self.cached, input));
        row
    }
}

fn largest_first(rows: impl Iterator<Item = Value>) -> Value {
    let mut rows: Vec<Value> = rows.collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row["tokens"].as_u64()));
    rows.into()
}

pub(super) fn local_start_of_day(d: NaiveDate) -> i64 {
    let ndt = d.and_hms_opt(0, 0, 0).unwrap();
    Local
        .from_local_datetime(&ndt)
        .earliest()
        .map(|dt| dt.timestamp())
        .unwrap_or(0)
}

fn local_end_of_day(d: NaiveDate) -> i64 {
    let ndt = d.and_hms_opt(23, 59, 59).unwrap();
    Local
        .from_local_datetime(&ndt)
        .latest()
        .map(|dt| dt.timestamp())
        .unwrap_or(i64::MAX)
}

fn parse_date_param(s: &str) -> Option<NaiveDate> {
    let t = s.trim();
    if t.len() >= 10 {
        if let Ok(d) = NaiveDate::parse_from_str(&t[..10], "%Y-%m-%d") {
            return Some(d);
        }
    }
    if let Ok(ndt) = NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M") {
        return Some(ndt.date());
    }
    None
}
