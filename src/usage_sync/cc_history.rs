//! CC Switch's own usage history. It keeps about 30 days request by request and
//! anything older as daily totals, so both have to be read.

use super::apps::{has_table, number};
use super::*;
use rusqlite::{Connection, Row};

pub fn path() -> PathBuf {
    data_dir().join("cc_switch_usage.jsonl")
}

fn source_of(app: &str) -> u8 {
    match app {
        "codex" => CODEX,
        "claude" | "claude-desktop" | "claude_desktop" => CLAUDE,
        "gemini" => GEMINI,
        "opencode" => OPENCODE,
        "dsh" => DEEPSEEK,
        "pi" => PI,
        "omp" => OMP,
        "kimi" => KIMI,
        "grokbuild" => GROK,
        "mcode" => MCODE,
        "agy" => ANTIGRAVITY,
        "zcode" => ZCODE,
        _ => OTHER,
    }
}

#[derive(Serialize, Deserialize)]
struct Saved {
    id: u64,
    ts: i64,
    app: String,
    provider: String,
    model: String,
    fresh: u64,
    written: u64,
    cached: u64,
    output: u64,
    ttft_ms: u32,
    requests: u32,
    failed: u32,
    daily: bool,
}

fn has_column(db: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    db.prepare("SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2")?
        .exists([table, column])
}

/// New input without the cached part. CC Switch says per row what its number holds
/// (`sql_helpers.rs` there): 2 is new input only, 1 is everything, and 0 (older rows)
/// depends on the app.
fn fresh_sql(kind: &str, app: &str, written: &str) -> String {
    format!(
        "MAX(0, u.input_tokens + CASE
            WHEN {kind} = 1 THEN -u.cache_read_tokens
            WHEN {kind} = 0 AND {app} IN ('codex','gemini','grokbuild','agy')
                THEN {written} - u.cache_read_tokens
            ELSE {written} END)"
    )
}

fn select(db: &Connection, table: &str, own_columns: &str) -> Result<Vec<Saved>, String> {
    let failed = |e: rusqlite::Error| format!("Can't read CC Switch's usage: {e}");
    // Older versions of CC Switch lack some of these.
    let or = |column: &str, missing: &str| {
        let there = has_column(db, table, column).map_err(failed)?;
        Ok::<_, String>(if there {
            format!("u.{column}")
        } else {
            missing.to_string()
        })
    };
    let kind = or("input_token_semantics", "0")?;
    let written = or("cache_creation_tokens", "0")?;
    let app = or("app_type", "''")?;
    let model = or("model", "'unknown'")?;
    let linked = app != "''" && !or("provider_id", "")?.is_empty();
    let names = if linked && has_table(db, "providers") == Some(true) {
        "(SELECT p.name FROM providers p WHERE p.id = u.provider_id AND p.app_type = u.app_type)"
    } else {
        "NULL"
    };
    let sql = format!(
        "SELECT {own_columns}, {app}, {names}, {model}, {}, {written},
            u.cache_read_tokens, u.output_tokens FROM {table} u",
        fresh_sql(&kind, &app, &written)
    );
    let daily = table == "usage_daily_rollups";
    let read = |r: &Row| {
        let requests = number(r, 2)? as u32;
        let app: String = r.get(5)?;
        let provider: Option<String> = r.get(6)?;
        let key: String = r.get(0)?;
        Ok(Saved {
            id: if daily { 0 } else { hash(&key) },
            ts: if daily { noon(&key) } else { r.get(1)? },
            requests,
            failed: requests.saturating_sub(number(r, 3)? as u32),
            ttft_ms: number(r, 4)? as u32,
            app,
            provider: provider.unwrap_or_else(|| "CC Switch".into()),
            model: r.get(7)?,
            fresh: number(r, 8)?,
            written: number(r, 9)?,
            cached: number(r, 10)?,
            output: number(r, 11)?,
            daily,
        })
    };
    let mut query = db.prepare(&sql).map_err(failed)?;
    let rows = query
        .query_map([], read)
        .map_err(failed)?
        .collect::<Result<Vec<_>, _>>();
    rows.map_err(failed)
}

fn noon(day: &str) -> i64 {
    NaiveDate::parse_from_str(day.trim(), "%Y-%m-%d")
        .map_or(0, |d| local_start_of_day(d) + 12 * 3600)
}

/// Copies the whole history, replacing the last copy, so importing twice changes
/// nothing. Returns how many requests it holds.
pub fn import(db: &Connection) -> Result<u64, String> {
    let mut all = Vec::new();
    if has_table(db, "proxy_request_logs") == Some(true) {
        let columns =
            "u.request_id, u.created_at, 1, u.status_code BETWEEN 200 AND 299, u.first_token_ms";
        all.extend(select(db, "proxy_request_logs", columns)?);
    }
    if has_table(db, "usage_daily_rollups") == Some(true) {
        all.extend(select(
            db,
            "usage_daily_rollups",
            "u.date, 0, u.request_count, u.success_count, 0",
        )?);
    }
    all.retain(|s| s.ts > 0);
    if all.is_empty() {
        return Ok(0);
    }
    let lines: Result<Vec<String>, _> = all.iter().map(serde_json::to_string).collect();
    let text = lines.map_err(|e| e.to_string())?.join("\n") + "\n";
    crate::config::atomic_write_file(&path(), text.as_bytes())?;
    Ok(all.iter().map(|s| s.requests as u64).sum())
}

pub fn read(path: &Path, _: i64) -> Option<Vec<RawParsedEvent>> {
    let text = fs::read_to_string(path).ok()?;
    let saved = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Saved>(line).ok());
    let events = saved.map(|s| RawParsedEvent {
        ts: s.ts,
        source_id: source_of(&s.app),
        id: s.id,
        provider: s.provider,
        model: s.model,
        fresh_input: s.fresh,
        written: s.written,
        cached_input: s.cached,
        output_tokens: s.output,
        ttft_ms: s.ttft_ms,
        status: if s.failed > 0 && !s.daily { 500 } else { 200 },
        requests: s.requests,
        failed: s.failed,
        imported: true,
        daily: s.daily,
        ..RawParsedEvent::default()
    });
    Some(events.collect())
}
