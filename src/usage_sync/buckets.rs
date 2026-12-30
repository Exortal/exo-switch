//! The bars of the usage chart: per hour, or per day.

use super::*;

#[derive(Default)]
struct BucketAcc {
    reqs: u64,
    fresh: u64,
    cached: u64,
    out_t: u64,
    cost_micros: u64,
}

pub fn build_buckets(
    events: &[(&CompactEvent, u64)],
    chart_mode: &str,
    range: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
    now: DateTime<Local>,
) -> Vec<Value> {
    let mut map: BTreeMap<String, BucketAcc> = BTreeMap::new();

    if chart_mode == "hourly" {
        for (ev, cost) in events {
            let dt = Local.timestamp_opt(ev.ts, 0).single().unwrap_or(now);
            let key = if range == "24h" {
                dt.format("%Y-%m-%d %H:00").to_string()
            } else {
                format!("{:02}:00", dt.hour())
            };
            let b = map.entry(key).or_default();
            b.reqs += ev.requests as u64;
            b.fresh += ev.fresh_input;
            b.cached += ev.cached_input;
            b.out_t += ev.output_tokens;
            b.cost_micros += cost;
        }
        let mut out = Vec::with_capacity(24);
        if range == "24h" {
            for offset in (0..24i64).rev() {
                let dt = now - ChronoDuration::hours(offset);
                let key = dt.format("%Y-%m-%d %H:00").to_string();
                let label = format!("{:02}:00", dt.hour());
                out.push(bucket_to_json(&key, &label, map.get(&key), None, None));
            }
        } else {
            let max_hour = if start_date == now.date_naive() {
                now.hour().max(1)
            } else {
                23
            };
            for h in 0..=max_hour {
                let key = format!("{:02}:00", h);
                out.push(bucket_to_json(&key, &key, map.get(&key), None, None));
            }
        }
        return out;
    }

    for (ev, cost) in events {
        let dt = Local.timestamp_opt(ev.ts, 0).single().unwrap_or(now);
        let key = dt.format("%Y-%m-%d").to_string();
        let b = map.entry(key).or_default();
        b.reqs += ev.requests as u64;
        b.fresh += ev.fresh_input;
        b.cached += ev.cached_input;
        b.out_t += ev.output_tokens;
        b.cost_micros += cost;
    }

    if chart_mode == "heatmap" {
        let today = end_date;
        let wd_today = today.weekday().num_days_from_monday() as i64;
        let this_monday = today - ChronoDuration::days(wd_today);
        let first_monday = this_monday - ChronoDuration::days(52 * 7);
        let mut d = first_monday;
        let mut out = Vec::with_capacity(371);
        while d <= today {
            let key = d.format("%Y-%m-%d").to_string();
            let label = d.format("%b %d, %Y").to_string();
            let wd = d.weekday().num_days_from_monday();
            let month_lbl = if d.day() <= 7 && wd == 0 {
                Some(d.format("%b").to_string())
            } else {
                None
            };
            out.push(bucket_to_json(
                &key,
                &label,
                map.get(&key),
                Some(wd),
                month_lbl,
            ));
            d += ChronoDuration::days(1);
        }
        return out;
    }

    let mut d = start_date;
    let mut out = Vec::new();
    while d <= end_date {
        let key = d.format("%Y-%m-%d").to_string();
        let label = d.format("%m/%d").to_string();
        out.push(bucket_to_json(&key, &label, map.get(&key), None, None));
        d += ChronoDuration::days(1);
    }
    out
}

fn bucket_to_json(
    key: &str,
    label: &str,
    acc: Option<&BucketAcc>,
    weekday: Option<u32>,
    month_label: Option<String>,
) -> Value {
    let (reqs, fresh, cached, out_t, cost_m) = match acc {
        Some(a) => (a.reqs, a.fresh, a.cached, a.out_t, a.cost_micros),
        None => (0, 0, 0, 0, 0),
    };
    let tin = fresh + cached;
    let tokens = tin + out_t;
    let chr = if tin > 0 {
        ((cached as f64 / tin as f64) * 1000.0).round() / 10.0
    } else {
        0.0
    };
    let cost = (cost_m as f64 / 100.0).round() / 10000.0;
    let mut v = json!({
        "key": key,
        "label": label,
        "requests": reqs,
        "fresh_input": fresh,
        "cached_input": cached,
        "output_tokens": out_t,
        "tokens": tokens,
        "cost": cost,
        "cache_hit_rate": chr,
    });
    if let Some(wd) = weekday {
        v["weekday"] = json!(wd);
    }
    if let Some(ml) = month_label {
        v["month"] = json!(ml);
    }
    v
}
