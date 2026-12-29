use crate::config::{home_dir, normalize_base_url, save_config, ProviderEntry, ProxyConfig};
use crate::features::DailyTokenBucket;
use crate::proxy::AppState;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

pub fn cc_switch_dir() -> PathBuf {
    home_dir().join(".cc-switch")
}

pub fn cc_switch_db_path() -> PathBuf {
    cc_switch_dir().join("cc-switch.db")
}

#[derive(Debug, Default)]
pub struct CcImportSummary {
    pub imported_providers: usize,
    pub updated_providers: usize,
    pub skipped_providers: usize,
    pub unchanged_providers: usize,
    pub need_credentials: usize,
    pub endpoints_merged: usize,
    pub failover_added: usize,
    pub usage_days_imported: usize,
    pub usage_requests_imported: u64,
    /// Requests in the copy the Usage page reads, and why it is missing if it is.
    pub usage_history_requests: u64,
    pub usage_problem: Option<String>,
}

impl CcImportSummary {
    pub fn to_json(&self, source: &str) -> Value {
        let msg = format!(
            "CC Switch import ({}): {} added, {} updated, {} unchanged, {} skipped (invalid or no usable address), {} need credentials, {} mirrors, {} failover, {} usage days ({} reqs).",
            source,
            self.imported_providers,
            self.updated_providers,
            self.unchanged_providers,
            self.skipped_providers,
            self.need_credentials,
            self.endpoints_merged,
            self.failover_added,
            self.usage_days_imported,
            self.usage_requests_imported
        );
        let msg = match (&self.usage_problem, self.usage_history_requests) {
            (Some(problem), _) => format!("{msg} The Usage page got nothing: {problem}"),
            (None, 0) => msg,
            (None, n) => format!("{msg} The Usage page now includes {n} requests from CC Switch."),
        };
        json!({
            "ok": true,
            "source": source,
            "imported_providers": self.imported_providers,
            "updated_providers": self.updated_providers,
            "unchanged_providers": self.unchanged_providers,
            "need_credentials": self.need_credentials,
            "skipped_providers": self.skipped_providers,
            "endpoints_merged": self.endpoints_merged,
            "failover_added": self.failover_added,
            "usage_days_imported": self.usage_days_imported,
            "usage_requests_imported": self.usage_requests_imported,
            "usage_history_requests": self.usage_history_requests,
            "usage_problem": self.usage_problem,
            "message": msg,
        })
    }
}

pub fn detect_cc_switch_status() -> Value {
    let db_path = cc_switch_db_path();
    if !db_path.is_file() {
        return json!({
            "found": false,
            "db_path": db_path.to_string_lossy(),
            "size_bytes": 0,
            "provider_count": 0,
            "endpoint_count": 0,
            "usage_rows": 0,
        });
    }
    let size_bytes = fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let Ok(conn) = Connection::open_with_flags(&db_path, flags) else {
        return json!({
            "found": true,
            "readable": false,
            "db_path": db_path.to_string_lossy(),
            "size_bytes": size_bytes,
            "provider_count": 0,
            "endpoint_count": 0,
            "usage_rows": 0,
        });
    };
    let count_table = |tbl: &str| -> u64 {
        let q = format!("SELECT COUNT(*) FROM {}", tbl);
        conn.query_row(&q, [], |r| r.get::<_, i64>(0))
            .ok()
            .filter(|n| *n > 0)
            .unwrap_or(0) as u64
    };
    json!({
        "found": true,
        "readable": true,
        "db_path": db_path.to_string_lossy(),
        "size_bytes": size_bytes,
        "provider_count": count_table("providers"),
        "endpoint_count": count_table("provider_endpoints"),
        "usage_rows": count_table("usage_daily_rollups"),
    })
}

fn sanitize_pid(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.trim().to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
        } else if ch == ' ' || ch == '.' {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches(|c| c == '_' || c == '-').to_string();
    if trimmed.is_empty() {
        "cc_provider".to_string()
    } else {
        trimmed
    }
}

fn first_nonempty(vals: &[Option<&str>]) -> String {
    for v in vals.iter().flatten() {
        let t = v.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    String::new()
}

fn extract_toml_field(toml_str: &str, keys: &[&str]) -> String {
    let Ok(val) = toml_str
        .trim_start_matches('\u{feff}')
        .parse::<toml::Value>()
    else {
        return String::new();
    };
    let tables = val.get("model_providers").and_then(toml::Value::as_table);
    let selected =
        tables.and_then(
            |t| match val.get("model_provider").and_then(toml::Value::as_str) {
                Some(id) => t.get(id),
                None if t.len() == 1 => t.values().next(),
                _ => None,
            },
        );
    // Never fall through to an unrelated provider's URL or auth fields.
    for scope in selected.into_iter().chain(std::iter::once(&val)) {
        for key in keys {
            if let Some(s) = scope
                .get(*key)
                .and_then(toml::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return s.to_owned();
            }
        }
    }
    String::new()
}

#[derive(Default)]
struct ExtractedCcProvider {
    base_url: String,
    api_key: String,
    default_model: String,
    extra_headers: BTreeMap<String, String>,
    protocol: String,
}

fn extract_from_settings_config(app_type: &str, cfg_val: &Value) -> ExtractedCcProvider {
    let mut out = ExtractedCcProvider {
        protocol: "auto".to_string(),
        ..Default::default()
    };

    let at = app_type.trim().to_ascii_lowercase();

    // 1. Codex format: { auth: { OPENAI_API_KEY }, config: "<toml>" }
    if let Some(toml_cfg) = cfg_val.get("config").and_then(Value::as_str) {
        let auth = cfg_val.get("auth");
        out.base_url = extract_toml_field(toml_cfg, &["base_url"]);
        if out.base_url.is_empty() {
            return out;
        }
        out.default_model = extract_toml_field(toml_cfg, &["model"]);
        out.api_key = first_nonempty(&[
            auth.and_then(|a| a.get("OPENAI_API_KEY"))
                .and_then(|v| v.as_str()),
            auth.and_then(|a| a.get("apiKey")).and_then(|v| v.as_str()),
            Some(&extract_toml_field(
                toml_cfg,
                &["experimental_bearer_token", "api_key"],
            )),
        ]);
        out.protocol = match extract_toml_field(toml_cfg, &["wire_api"]).as_str() {
            "chat" | "chat_completions" => "chat_completions",
            _ => "responses",
        }
        .to_owned();
    }

    // Keep an address, credential and model in the same configuration family.
    // Some exports contain environment variables for several installed tools.
    if let Some(env) = cfg_val.get("env").and_then(|v| v.as_object()) {
        if out.base_url.is_empty() {
            let first = |keys: &[&str]| {
                keys.iter()
                    .find_map(|k| {
                        env.get(*k)?
                            .as_str()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or("")
                    .to_owned()
            };
            let families = [
                (
                    "claude",
                    first(&["ANTHROPIC_BASE_URL"]),
                    first(&["ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY"]),
                    first(&[
                        "ANTHROPIC_MODEL",
                        "ANTHROPIC_DEFAULT_SONNET_MODEL",
                        "ANTHROPIC_DEFAULT_OPUS_MODEL",
                    ]),
                ),
                (
                    "gemini",
                    first(&["GOOGLE_GEMINI_BASE_URL"]),
                    first(&["GEMINI_API_KEY", "GOOGLE_API_KEY"]),
                    first(&["GEMINI_MODEL"]),
                ),
                (
                    "codex",
                    first(&["OPENAI_BASE_URL", "OPENAI_API_BASE"]),
                    first(&["OPENAI_API_KEY"]),
                    first(&["OPENAI_MODEL"]),
                ),
            ];
            let app = if at == "claude-desktop" {
                "claude"
            } else {
                at.as_str()
            };
            let known = matches!(app, "claude" | "gemini" | "codex");
            let mut candidates = families
                .into_iter()
                .filter(|(family, url, _, _)| !url.is_empty() && (!known || *family == app));
            if let Some((_, url, key, model)) = candidates.next() {
                if candidates.next().is_some() {
                    return ExtractedCcProvider::default();
                }
                out.base_url = url;
                out.api_key = key;
                out.default_model = model;
            }
        }
    }

    // 3. OpenCode / MCode / generic nested options: { options: { baseURL, apiKey }, ... }
    if let Some(opts) = cfg_val
        .get("options")
        .and_then(|v| v.as_object())
        .filter(|_| out.base_url.is_empty())
    {
        out.base_url = first_nonempty(&[
            opts.get("baseURL").and_then(|v| v.as_str()),
            opts.get("base_url").and_then(|v| v.as_str()),
            opts.get("url").and_then(|v| v.as_str()),
        ]);
        if !out.base_url.is_empty() {
            out.api_key = first_nonempty(&[
                opts.get("apiKey").and_then(|v| v.as_str()),
                opts.get("api_key").and_then(|v| v.as_str()),
                opts.get("token").and_then(|v| v.as_str()),
            ]);
        }
        if let Some(hdrs) = opts
            .get("headers")
            .and_then(|v| v.as_object())
            .filter(|_| !out.base_url.is_empty())
        {
            for (k, v) in hdrs {
                if let Some(sv) = v.as_str() {
                    out.extra_headers.insert(k.clone(), sv.to_string());
                }
            }
        }
    }

    // 4. Direct flat fields (OpenClaw, Hermes, Pi, OMP, Kimi, Copilot, Qoder, ZCode, Agy, WorkBuddy)
    if let Some(obj) = cfg_val.as_object() {
        let flat = out.base_url.is_empty();
        if flat {
            out.base_url = first_nonempty(&[
                obj.get("baseUrl").and_then(|v| v.as_str()),
                obj.get("base_url").and_then(|v| v.as_str()),
                obj.get("baseURL").and_then(|v| v.as_str()),
                obj.get("url").and_then(|v| v.as_str()),
                obj.get("endpoint").and_then(|v| v.as_str()),
                obj.get("api")
                    .and_then(|a| a.get("baseUrl"))
                    .and_then(|v| v.as_str()),
                obj.get("gateway")
                    .and_then(|g| g.get("url"))
                    .and_then(|v| v.as_str()),
            ]);
        }
        if flat {
            out.api_key = first_nonempty(&[
                obj.get("apiKey").and_then(|v| v.as_str()),
                obj.get("api_key").and_then(|v| v.as_str()),
                obj.get("token").and_then(|v| v.as_str()),
                obj.get("bearerToken").and_then(|v| v.as_str()),
                obj.get("access")
                    .and_then(|a| a.get("apiKey"))
                    .and_then(|v| v.as_str()),
                obj.get("gateway")
                    .and_then(|g| g.get("apiKey"))
                    .and_then(|v| v.as_str()),
            ]);
        }
        if out.default_model.is_empty() {
            out.default_model = first_nonempty(&[
                obj.get("defaultModel").and_then(|v| v.as_str()),
                obj.get("default_model").and_then(|v| v.as_str()),
                obj.get("model").and_then(|v| v.as_str()),
                obj.get("primary").and_then(|v| v.as_str()),
            ]);
        }
        if out.default_model.is_empty() {
            if let Some(arr) = obj.get("models").and_then(|v| v.as_array()) {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        if !s.trim().is_empty() {
                            out.default_model = s.trim().to_string();
                            break;
                        }
                    } else if let Some(s) = item
                        .get("id")
                        .or_else(|| item.get("model"))
                        .and_then(|v| v.as_str())
                    {
                        if !s.trim().is_empty() {
                            out.default_model = s.trim().to_string();
                            break;
                        }
                    }
                }
            }
        }
    }

    // 5. Fallback header extraction
    if let Some(hdrs) = cfg_val.get("headers").and_then(|v| v.as_object()) {
        for (k, v) in hdrs {
            if let Some(sv) = v.as_str() {
                out.extra_headers
                    .entry(k.clone())
                    .or_insert_with(|| sv.to_string());
            }
        }
    }

    if out.protocol == "auto" {
        out.protocol = match at.as_str() {
            "gemini" => "gemini",
            "claude" | "claude-desktop" => "anthropic",
            _ => "auto",
        }
        .to_owned();
    }

    // Skip CC Switch internal loopback proxy URLs if a user already had CC Switch proxying
    let low_url = out.base_url.to_ascii_lowercase();
    if low_url.contains("127.0.0.1:15721") || low_url.contains("localhost:15721") {
        out.base_url.clear();
    }

    out.base_url = import_base(&out.base_url).unwrap_or_default();
    out
}

fn import_base(raw: &str) -> Option<String> {
    if raw.split_once("://").is_some_and(|(scheme, _)| {
        !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http")
    }) {
        return None;
    }
    let base = normalize_base_url(raw);
    let url = reqwest::Url::parse(&base).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some(base)
}

/// Which Exo provider an imported entry belongs to. CC Switch reuses one id (often
/// `default`) for different apps, so an id alone is not enough: the address must match
/// too, or a key would be sent to another provider.
fn pick_pid(cfg: &ProxyConfig, raw_id: &str, app_type: &str, base_url: &str) -> Option<String> {
    let pid = sanitize_pid(raw_id);
    let same = |id: &str| {
        cfg.providers.get(id).map(|e| {
            let ours = normalize_base_url(&e.base_url);
            let same_url = |url: &str| {
                reqwest::Url::parse(url)
                    .ok()
                    .is_some_and(|u| Some(u) == reqwest::Url::parse(base_url).ok())
            };
            same_url(&ours)
        })
    };
    if base_url.is_empty() {
        // Without an address there is no telling whose key it is.
        return None;
    }
    let app = sanitize_pid(if app_type.trim().is_empty() {
        "import"
    } else {
        app_type
    });
    std::iter::once(pid.clone())
        .chain(std::iter::once(format!("{pid}_{app}")))
        .chain((2..100).map(|n| format!("{pid}_{app}_{n}")))
        .find(|id| same(id).unwrap_or(true))
}

struct ProviderLabels<'a> {
    raw_id: &'a str,
    app_type: &'a str,
    name: &'a str,
    notes: &'a str,
    accent: &'a str,
    in_failover: bool,
}

fn upsert_provider(
    cfg: &mut ProxyConfig,
    summary: &mut CcImportSummary,
    labels: ProviderLabels<'_>,
    extracted: ExtractedCcProvider,
    mirror_urls: Vec<String>,
) {
    let ProviderLabels {
        raw_id,
        app_type,
        name,
        notes,
        accent,
        in_failover,
    } = labels;
    let Some(pid) = pick_pid(cfg, raw_id, app_type, &extracted.base_url) else {
        summary.skipped_providers += 1;
        return;
    };

    let safe_accent = {
        let a = accent.trim();
        if a.starts_with('#')
            && (a.len() == 4 || a.len() == 7)
            && a[1..].bytes().all(|c| c.is_ascii_hexdigit())
        {
            a.to_string()
        } else {
            "#E86A33".to_string()
        }
    };

    if let Some(existing) = cfg.providers.get_mut(&pid) {
        let mut changed = false;
        if existing.base_url.trim().is_empty() && !extracted.base_url.is_empty() {
            existing.base_url = extracted.base_url;
            changed = true;
        }
        if !extracted.api_key.is_empty()
            && !existing.keys.iter().any(|k| k.trim() == extracted.api_key)
        {
            existing.keys.push(extracted.api_key);
            changed = true;
        }
        if existing.default_model.trim().is_empty() && !extracted.default_model.is_empty() {
            existing.default_model = extracted.default_model;
            changed = true;
        }
        for (k, v) in extracted.extra_headers {
            if let std::collections::btree_map::Entry::Vacant(e) = existing.extra_headers.entry(k) {
                e.insert(v);
                changed = true;
            }
        }
        for m in mirror_urls {
            let Some(norm) = import_base(&m) else {
                continue;
            };
            if !norm.is_empty()
                && norm != existing.base_url
                && !existing.mirror_urls.iter().any(|x| x == &norm)
            {
                existing.mirror_urls.push(norm);
                summary.endpoints_merged += 1;
                changed = true;
            }
        }
        if existing.relay_key().is_none() {
            summary.need_credentials += 1;
        }
        if changed {
            summary.updated_providers += 1;
        } else {
            summary.unchanged_providers += 1;
        }
    } else {
        if extracted.base_url.is_empty() {
            summary.skipped_providers += 1;
            return;
        }
        let mut clean_mirrors = Vec::new();
        for m in mirror_urls {
            let Some(norm) = import_base(&m) else {
                continue;
            };
            if !norm.is_empty() && norm != extracted.base_url && !clean_mirrors.contains(&norm) {
                clean_mirrors.push(norm);
                summary.endpoints_merged += 1;
            }
        }
        let keys = if extracted.api_key.is_empty() {
            Vec::new()
        } else {
            vec![extracted.api_key]
        };
        if keys.is_empty() && !crate::config::loopback_base(&extracted.base_url) {
            summary.need_credentials += 1;
        }
        let display = if name.trim().is_empty() {
            pid.clone()
        } else {
            name.trim().to_string()
        };
        cfg.providers.insert(
            pid.clone(),
            ProviderEntry {
                name: display,
                sub: notes.trim().to_string(),
                base_url: extracted.base_url,
                env_key: format!("{}_API_KEY", pid.to_ascii_uppercase()),
                accent: safe_accent,
                keys,
                default_model: extracted.default_model,
                fallback_model: String::new(),
                extra_headers: extracted.extra_headers,
                protocol: extracted.protocol,
                mirror_urls: clean_mirrors,
                agents_md: Default::default(),
                model_agents_md: Default::default(),
                user_agent: String::new(),
                stealth_mode: true,
                session_filter_mode: String::new(),
                decacher_mode: String::new(),
                stealth_pin_key: true,
                stealth_skip_probes: true,
                stealth_protocol_retry: false,
            },
        );
        summary.imported_providers += 1;
    }

    if in_failover && !cfg.failover_queue.contains(&pid) && cfg.providers.contains_key(&pid) {
        cfg.failover_queue.push(pid);
        summary.failover_added += 1;
    }
}

struct RawCcRow {
    id: String,
    app_type: String,
    name: String,
    settings_config: String,
    notes: String,
    icon_color: String,
    in_failover: bool,
    meta: String,
}

fn read_db_providers(conn: &Connection) -> Result<Vec<RawCcRow>, String> {
    let mut raw_rows = Vec::new();
    {
        let mut schema = conn
            .prepare("PRAGMA table_info(providers)")
            .map_err(|e| e.to_string())?;
        let columns = schema
            .query_map([], |r| r.get::<_, String>(1))
            .map_err(|e| e.to_string())?
            .collect::<Result<HashSet<_>, _>>()
            .map_err(|e| e.to_string())?;
        let optional = |column: &str, fallback: &str| {
            if columns.contains(column) {
                format!("COALESCE({column}, {fallback})")
            } else {
                fallback.to_owned()
            }
        };
        let sql = format!("SELECT id, app_type, name, settings_config, {}, {}, {}, {} FROM providers ORDER BY {}, id",
            optional("notes", "''"), optional("icon_color", "''"), optional("in_failover_queue", "0"),
            optional("meta", "'{}'"), optional("sort_index", "CAST(999999 AS INTEGER)"));
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("Failed to query CC Switch providers table: {}", e))?;
        let rows = stmt
            .query_map([], |r| {
                Ok(RawCcRow {
                    id: r.get(0)?,
                    app_type: r.get(1)?,
                    name: r.get(2)?,
                    settings_config: r.get(3)?,
                    notes: r.get(4)?,
                    icon_color: r.get(5)?,
                    in_failover: r.get::<_, i64>(6).unwrap_or(0) != 0,
                    meta: r.get(7)?,
                })
            })
            .map_err(|e| format!("Failed to read CC Switch provider rows: {}", e))?;
        for row in rows {
            raw_rows.push(row.map_err(|_| "Invalid CC Switch provider row; nothing imported.")?);
        }
    }

    Ok(raw_rows)
}

/// Daily totals with Exo's meaning of input: everything the model read, cached or not.
/// CC Switch says per row what its own number holds (`sql_helpers.rs` there): 2 is new
/// input only, 1 is everything, and 0 (older rows) depends on the app.
/// The last 30 days or so are only in the request log, older ones only as totals.
fn read_usage_days(conn: &Connection) -> rusqlite::Result<Vec<DailyTokenBucket>> {
    let mut days: BTreeMap<String, DailyTokenBucket> = BTreeMap::new();
    for (table, date, requests, good) in [
        (
            "usage_daily_rollups",
            "date",
            "request_count",
            "success_count",
        ),
        (
            "proxy_request_logs",
            "date(created_at, 'unixepoch', 'localtime')",
            "1",
            "status_code BETWEEN 200 AND 299",
        ),
    ] {
        let there = conn
            .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1")?
            .exists([table])?;
        if !there {
            continue;
        }
        for day in read_days_from(conn, table, date, requests, good)? {
            let sum = days.entry(day.date.clone()).or_default();
            sum.date = day.date;
            sum.requests += day.requests;
            sum.failed += day.failed;
            sum.input_tokens += day.input_tokens;
            sum.output_tokens += day.output_tokens;
            sum.cached_tokens += day.cached_tokens;
        }
    }
    Ok(days.into_values().collect())
}

fn read_days_from(
    conn: &Connection,
    table: &str,
    date: &str,
    requests: &str,
    good: &str,
) -> rusqlite::Result<Vec<DailyTokenBucket>> {
    let has = |column: &str| {
        conn.prepare("SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2")?
            .exists([table, column])
    };
    let or_zero = |column: &'static str| has(column).map(|yes| if yes { column } else { "0" });
    let kind = or_zero("input_token_semantics")?;
    let written = or_zero("cache_creation_tokens")?;
    let app = if has("app_type")? { "app_type" } else { "''" };
    let input = format!(
        "input_tokens + CASE
            WHEN {kind} = 1 THEN 0
            WHEN {kind} = 0 AND {app} IN ('codex','gemini','grokbuild','agy') THEN {written}
            ELSE cache_read_tokens + {written} END"
    );
    let mut stmt = conn.prepare(&format!(
        "SELECT {date} AS day, SUM({requests}), SUM({good}), SUM({input}), SUM(output_tokens), SUM(cache_read_tokens)
         FROM {table} WHERE TRIM(day) <> '' GROUP BY day ORDER BY day"
    ))?;
    let days = stmt.query_map([], |r| {
        let n = |i: usize| r.get::<_, i64>(i).map(|v| v.max(0) as u64);
        let requests = n(1)?;
        Ok(DailyTokenBucket {
            date: r.get(0)?,
            requests,
            failed: requests.saturating_sub(n(2)?),
            input_tokens: n(3)?,
            output_tokens: n(4)?,
            cached_tokens: n(5)?,
        })
    })?;
    days.collect()
}

pub fn import_from_cc_switch_db(
    state: &AppState,
    custom_path: Option<&str>,
    import_usage: bool,
) -> Result<CcImportSummary, String> {
    let db_path = custom_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(cc_switch_db_path);

    if !db_path.is_file() {
        return Err(format!(
            "CC Switch database not found at {}.",
            db_path.display()
        ));
    }

    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(&db_path, flags)
        .map_err(|e| format!("Failed to open {}: {}", db_path.display(), e))?;

    // Collect extra endpoints per (provider_id, app_type)
    let mut endpoints_map: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    if let Ok(mut stmt) =
        conn.prepare("SELECT provider_id, app_type, url FROM provider_endpoints ORDER BY id ASC")
    {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        }) {
            for row in rows.flatten() {
                endpoints_map.entry((row.0, row.1)).or_default().push(row.2);
            }
        }
    }

    let raw_rows = read_db_providers(&conn)?;

    let mut summary = CcImportSummary::default();
    state.update_config(|current| {
        let mut staged = current.clone();
        let cfg = &mut staged;
        for row in raw_rows {
            let cfg_val: Value = serde_json::from_str(&row.settings_config).unwrap_or(Value::Null);
            let mut extracted = extract_from_settings_config(&row.app_type, &cfg_val);
            let meta = serde_json::from_str(&row.meta).unwrap_or(Value::Null);
            protocol_from_meta(&mut extracted, &meta);
            let mut mirrors = endpoints_map
                .remove(&(row.id.clone(), row.app_type.clone()))
                .unwrap_or_default();
            mirrors.extend(meta_mirrors(&meta));
            upsert_provider(
                cfg,
                &mut summary,
                ProviderLabels {
                    raw_id: &row.id,
                    app_type: &row.app_type,
                    name: &row.name,
                    notes: &row.notes,
                    accent: &row.icon_color,
                    in_failover: row.in_failover,
                },
                extracted,
                mirrors,
            );
        }
        save_config(cfg)?;
        *current = staged;
        Ok::<_, String>(())
    })?;

    // Optional usage history migration (skips dates that already have data in Exo Switch)
    if import_usage {
        match crate::usage_sync::import_cc_history(&conn) {
            Ok(requests) => summary.usage_history_requests = requests,
            Err(e) => summary.usage_problem = Some(e),
        }
        // Exo is still counting today itself.
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        if let Ok(imported_days) = read_usage_days(&conn) {
            if !imported_days.is_empty() {
                if let Ok(mut buckets) = state.daily_buckets.lock() {
                    let mut add_req = 0u64;
                    let mut add_fail = 0u64;
                    let mut add_in = 0u64;
                    let mut add_out = 0u64;
                    let mut add_cache = 0u64;
                    for day in imported_days {
                        if day.date == today || buckets.contains_key(&day.date) {
                            continue;
                        }
                        add_req += day.requests;
                        add_fail += day.failed;
                        add_in += day.input_tokens;
                        add_out += day.output_tokens;
                        add_cache += day.cached_tokens;
                        summary.usage_days_imported += 1;
                        summary.usage_requests_imported += day.requests;
                        buckets.insert(day.date.clone(), day);
                    }
                    if add_req > 0 || add_in > 0 || add_out > 0 {
                        state.total_requests.fetch_add(add_req, Ordering::Relaxed);
                        state.failed_requests.fetch_add(add_fail, Ordering::Relaxed);
                        state
                            .total_input_tokens
                            .fetch_add(add_in, Ordering::Relaxed);
                        state
                            .total_output_tokens
                            .fetch_add(add_out, Ordering::Relaxed);
                        state
                            .total_cached_tokens
                            .fetch_add(add_cache, Ordering::Relaxed);
                        state.usage_dirty.store(true, Ordering::Relaxed);
                    }
                }
                state.flush_usage_stats();
                state.emit_usage_snapshot();
            }
        }
    }

    Ok(summary)
}

struct CcJsonProvider {
    id: String,
    app_type: String,
    name: String,
    settings_config: Value,
    notes: String,
    icon_color: String,
    in_failover_queue: bool,
    endpoints: Vec<String>,
    mirror_urls: Vec<String>,
}

fn parse_cc_json_provider(item: &Value) -> Option<CcJsonProvider> {
    let obj = item.as_object()?;
    let get_str = |keys: &[&str]| -> String {
        keys.iter()
            .find_map(|k| obj.get(*k).and_then(Value::as_str))
            .unwrap_or("")
            .to_string()
    };
    let get_bool = |keys: &[&str]| -> bool {
        keys.iter()
            .find_map(|k| {
                let v = obj.get(*k)?;
                v.as_bool()
                    .or_else(|| v.as_i64().map(|n| n != 0))
                    .or_else(|| v.as_u64().map(|n| n != 0))
            })
            .unwrap_or(false)
    };
    let get_urls = |key: &str| -> Vec<String> {
        let Some(arr) = obj.get(key).and_then(Value::as_array) else {
            return Vec::new();
        };
        arr.iter()
            .filter_map(|v| {
                v.as_str()
                    .or_else(|| v.get("url").and_then(Value::as_str))
                    .map(|s| s.to_string())
            })
            .collect()
    };
    let raw_settings = obj
        .get("settingsConfig")
        .or_else(|| obj.get("settings_config"))
        .cloned()
        .unwrap_or(Value::Null);
    let settings_config = match raw_settings {
        Value::String(ref s) => serde_json::from_str::<Value>(s).unwrap_or(Value::Null),
        other => other,
    };
    Some(CcJsonProvider {
        id: get_str(&["id"]),
        app_type: get_str(&["app_type", "appType"]),
        name: get_str(&["name"]),
        settings_config,
        notes: get_str(&["notes"]),
        icon_color: get_str(&["iconColor", "icon_color"]),
        in_failover_queue: get_bool(&["inFailoverQueue", "in_failover_queue"]),
        endpoints: get_urls("endpoints"),
        mirror_urls: get_urls("mirror_urls"),
    })
}

// CC Switch v2 serializes each app's ProviderManager at the top level;
// older / exchange files use an ungrouped providers array or ID map.
fn json_rows(payload: &Value) -> Result<Vec<Value>, String> {
    fn group(v: &Value, app: Option<&str>) -> Option<Vec<Value>> {
        let mut rows = if let Some(list) = v.as_array() {
            list.clone()
        } else {
            v.as_object()?
                .iter()
                .map(|(id, row)| {
                    let mut row = row.clone();
                    if let Some(obj) = row.as_object_mut() {
                        obj.entry("id").or_insert(json!(id));
                    }
                    row
                })
                .collect()
        };
        if let Some(app) = app {
            for row in &mut rows {
                if let Some(obj) = row.as_object_mut() {
                    obj.remove("appType");
                    obj.insert("app_type".into(), json!(app));
                }
            }
        }
        rows.sort_by_key(|r| {
            r.get("sortIndex")
                .or(r.get("sort_index"))
                .and_then(Value::as_u64)
                .unwrap_or(u64::MAX)
        });
        Some(rows)
    }
    if payload.is_array() {
        return Ok(group(payload, None).unwrap_or_default());
    }
    if let Some(rows) = payload.get("providers").and_then(|p| group(p, None)) {
        return Ok(rows);
    }
    let mut all = Vec::new();
    let mut recognized = false;
    if let Some(apps) = payload.get("apps").unwrap_or(payload).as_object() {
        for (app, manager) in apps {
            if let Some(rows) = manager.get("providers").and_then(|p| group(p, Some(app))) {
                recognized = true;
                all.extend(rows);
            }
        }
    }
    if recognized {
        Ok(all)
    } else {
        Err("Expected CC Switch providers or per-app provider managers.".into())
    }
}

fn protocol_from_meta(extracted: &mut ExtractedCcProvider, meta: &Value) {
    if let Some(mode) = meta.get("apiFormat").and_then(Value::as_str) {
        match mode {
            "openai_chat" => extracted.protocol = "chat_completions".into(),
            "openai_responses" => extracted.protocol = "responses".into(),
            "gemini" | "anthropic" | "auto" => extracted.protocol = mode.into(),
            _ => {}
        }
    }
    // A full endpoint cannot be used as a base verbatim (e.g. /messages/messages).
    if meta.get("isFullUrl").and_then(Value::as_bool) == Some(true) {
        let address = &extracted.base_url;
        let mut base = ["/chat/completions", "/messages", "/responses"]
            .iter()
            .find_map(|suffix| address.strip_suffix(suffix));
        if let Some((prefix, resource)) = address.rsplit_once("/models/") {
            if let Some(call) = crate::wire::gemini::parse_call(&format!("models/{resource}")) {
                base = Some(prefix);
                extracted.protocol = "gemini".into();
                if extracted.default_model.is_empty() {
                    extracted.default_model = call.model;
                }
            }
        }
        // Host-only bases acquire /v1 during normal routing. Do not silently
        // send a full endpoint's keys down a different path.
        extracted.base_url = base
            .filter(|base| normalize_base_url(base) == *base)
            .unwrap_or("")
            .to_owned();
    }
}

fn meta_mirrors(meta: &Value) -> impl Iterator<Item = String> + '_ {
    meta["custom_endpoints"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.values())
        .filter_map(|v| v["url"].as_str())
        .filter_map(import_base)
}

pub fn import_from_cc_switch_json(
    state: &AppState,
    payload: &Value,
) -> Result<CcImportSummary, String> {
    let arr = json_rows(payload)?;

    // Optional top-level provider_endpoints array
    let mut ep_map: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    if let Some(eps) = payload.get("provider_endpoints").and_then(|v| v.as_array()) {
        for ep in eps {
            if let (Some(pid), Some(url)) = (
                ep.get("provider_id")
                    .or_else(|| ep.get("providerId"))
                    .and_then(|v| v.as_str()),
                ep.get("url").and_then(|v| v.as_str()),
            ) {
                ep_map
                    .entry((
                        pid.trim().to_owned(),
                        ep.get("app_type")
                            .or_else(|| ep.get("appType"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                    ))
                    .or_default()
                    .push(url.to_string());
            }
        }
    }

    let mut summary = CcImportSummary::default();
    state.update_config(|current| {
        let mut staged = current.clone();
        let cfg = &mut staged;
        for item in arr {
            let Some(p) = parse_cc_json_provider(&item) else {
                summary.skipped_providers += 1;
                continue;
            };
            let raw_id = if !p.id.trim().is_empty() {
                p.id.clone()
            } else {
                p.name.clone()
            };
            let mut extracted = if !p.settings_config.is_null() {
                extract_from_settings_config(&p.app_type, &p.settings_config)
            } else {
                extract_from_settings_config(&p.app_type, &item)
            };
            protocol_from_meta(&mut extracted, &item["meta"]);
            let mut mirrors = p.endpoints;
            mirrors.extend(p.mirror_urls);
            mirrors.extend(meta_mirrors(&item["meta"]));
            // Mirrors get this provider's key, so only take those of the same app.
            let id = raw_id.trim().to_owned();
            mirrors.extend(ep_map.remove(&(id, p.app_type.clone())).unwrap_or_default());
            upsert_provider(
                cfg,
                &mut summary,
                ProviderLabels {
                    raw_id: &raw_id,
                    app_type: &p.app_type,
                    name: &p.name,
                    notes: &p.notes,
                    accent: &p.icon_color,
                    in_failover: p.in_failover_queue,
                },
                extracted,
                mirrors,
            );
        }
        save_config(cfg)?;
        *current = staged;
        Ok::<_, String>(())
    })?;

    Ok(summary)
}

/// Native 9Router Settings/Database and OmniRoute legacy JSON exports.
pub fn import_from_router_json(cfg: &mut ProxyConfig, payload: &Value) -> Result<Value, String> {
    let nodes = payload["providerNodes"]
        .as_array()
        .ok_or("Expected a providerNodes array.")?;
    let connections = payload["providerConnections"]
        .as_array()
        .ok_or("Expected a providerConnections array.")?;
    if nodes.len() > 1000 || connections.len() > 10000 {
        return Err("Router export is too large.".into());
    }
    let mut imported = 0;
    let mut skipped = 0;
    let mut keys_added = 0;
    let mut unmatched = connections.len();
    let mut ids = HashSet::new();
    for node in nodes {
        let Some(raw_id) = node["id"].as_str().filter(|s| !s.trim().is_empty()) else {
            skipped += 1;
            continue;
        };
        if !ids.insert(raw_id) {
            return Err("Duplicate provider node ID. Nothing imported.".into());
        }
        let Some(base) = node["baseUrl"].as_str().and_then(import_base) else {
            skipped += 1;
            continue;
        };
        let protocol = match (node["type"].as_str(), node["apiType"].as_str()) {
            (Some("openai-compatible"), Some("chat")) => "chat_completions",
            (Some("openai-compatible"), Some("responses")) => "responses",
            (Some("anthropic-compatible"), _) => "anthropic",
            _ => {
                skipped += 1;
                continue;
            }
        };
        let id = format!("router-{}", sanitize_pid(raw_id));
        if cfg.providers.contains_key(&id) {
            skipped += 1;
            continue;
        }
        let mut keys = Vec::new();
        for conn in connections
            .iter()
            .filter(|c| c["provider"].as_str() == Some(raw_id))
        {
            if conn["isActive"] == false || conn["authType"] != "apikey" {
                continue;
            }
            if let Some(key) = conn["apiKey"]
                .as_str()
                .map(str::trim)
                .filter(|k| !k.is_empty())
            {
                if !keys.iter().any(|k| k == key) {
                    keys.push(key.to_owned());
                }
                unmatched -= 1;
            }
        }
        keys_added += keys.len();
        let entry = serde_json::from_value(json!({
            "name":node["name"].as_str().unwrap_or(raw_id), "base_url":base,
            "protocol":protocol, "keys":keys, "sub":"Router JSON import"
        }))
        .map_err(|_| "Invalid provider node.")?;
        cfg.providers.insert(id, entry);
        imported += 1;
    }
    Ok(
        json!({"ok":true,"imported":imported,"skipped":skipped,"keys":keys_added,"unmatched":unmatched}),
    )
}

pub fn export_cc_switch_json(cfg: &ProxyConfig, include_keys: bool) -> Value {
    let failover_set: HashSet<&str> = cfg.failover_queue.iter().map(|s| s.as_str()).collect();
    let mut ids: Vec<&String> = cfg.providers.keys().collect();
    ids.sort();

    let mut providers_out = Vec::new();
    let mut endpoints_out = Vec::new();

    for (idx, pid) in ids.iter().enumerate() {
        let mut entry = cfg.providers[*pid].clone();
        if !include_keys {
            entry.omit_credentials();
        }
        let api_key = if include_keys {
            entry
                .keys
                .iter()
                .map(|k| k.trim())
                .find(|k| !k.is_empty())
                .unwrap_or("")
                .to_string()
        } else {
            String::new()
        };
        let proto = entry.protocol.trim().to_ascii_lowercase();
        let is_claude_model = entry.default_model.to_ascii_lowercase().contains("claude");
        let is_gemini_model = entry.default_model.to_ascii_lowercase().contains("gemini");
        let (app_type, api_format) = match proto.as_str() {
            "anthropic" => ("claude", "anthropic"),
            "gemini" => ("gemini", "gemini"),
            "chat_completions" => ("codex", "openai_chat"),
            "responses" => ("codex", "openai_responses"),
            _ if is_claude_model => ("claude", "auto"),
            _ if is_gemini_model => ("gemini", "auto"),
            _ => ("codex", "auto"),
        };
        let settings_config = match app_type {
            "claude" => json!({
                "env": {
                    "ANTHROPIC_BASE_URL": entry.base_url,
                    "ANTHROPIC_AUTH_TOKEN": api_key,
                    "ANTHROPIC_MODEL": entry.default_model,
                }
            }),
            "gemini" => json!({
                "env": {
                    "GOOGLE_GEMINI_BASE_URL": entry.base_url,
                    "GEMINI_API_KEY": api_key,
                    "GEMINI_MODEL": entry.default_model,
                }
            }),
            _ => {
                let mut toml_lines = vec![format!(
                    "base_url = \"{}\"",
                    entry.base_url.replace('\\', "\\\\").replace('"', "\\\"")
                )];
                if proto == "chat_completions" {
                    toml_lines.push("wire_api = \"chat\"".to_string());
                } else if proto == "responses" {
                    toml_lines.push("wire_api = \"responses\"".to_string());
                }
                if !entry.default_model.trim().is_empty() {
                    toml_lines.push(format!(
                        "model = \"{}\"",
                        entry
                            .default_model
                            .replace('\\', "\\\\")
                            .replace('"', "\\\"")
                    ));
                }
                json!({
                    "auth": {
                        "OPENAI_API_KEY": api_key,
                    },
                    "config": toml_lines.join("\n"),
                })
            }
        };

        providers_out.push(json!({
            "id": pid,
            "app_type": app_type,
            "name": entry.name,
            "settingsConfig": settings_config,
            "meta": {
                "apiFormat": api_format,
            },
            "notes": entry.sub,
            "iconColor": entry.accent,
            "sortIndex": idx,
            "inFailoverQueue": failover_set.contains(pid.as_str()),
            "mirror_urls": entry.mirror_urls,
        }));

        for url in &entry.mirror_urls {
            endpoints_out.push(json!({
                "provider_id": pid,
                "app_type": app_type,
                "url": url,
            }));
        }
    }

    json!({
        "format": "cc-switch-compat",
        "version": 1,
        "source": "exo-switch",
        "include_keys": include_keys,
        "providers": providers_out,
        "provider_endpoints": endpoints_out,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn imported_input_always_includes_cached_tokens() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE usage_daily_rollups(date TEXT, app_type TEXT, request_count INTEGER, success_count INTEGER,
                input_tokens INTEGER, output_tokens INTEGER, cache_read_tokens INTEGER, cache_creation_tokens INTEGER,
                input_token_semantics INTEGER);
             INSERT INTO usage_daily_rollups VALUES
                ('fresh','codex',1,1,70,5,10,20,2),
                ('total','codex',1,1,100,5,10,20,1),
                ('legacy','codex',1,1,80,5,10,20,0),
                ('claude','claude',1,1,70,5,10,20,0),
                ('mixed','codex',2,1,70,5,10,20,2),
                ('mixed','claude',1,1,70,5,10,20,0);",
        )
        .unwrap();
        let days = read_usage_days(&db).unwrap();
        for d in ["fresh", "total", "legacy", "claude"] {
            let day = days.iter().find(|b| b.date == d).unwrap();
            assert_eq!((day.input_tokens, day.cached_tokens), (100, 10), "{d}");
        }
        let mixed = days.iter().find(|b| b.date == "mixed").unwrap();
        assert_eq!(
            (mixed.requests, mixed.failed, mixed.input_tokens),
            (3, 1, 200)
        );
    }

    #[test]
    fn usage_import_accepts_databases_from_before_these_columns() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE usage_daily_rollups(date TEXT, app_type TEXT, request_count INTEGER, success_count INTEGER,
                input_tokens INTEGER, output_tokens INTEGER, cache_read_tokens INTEGER);
             INSERT INTO usage_daily_rollups VALUES('codex','codex',1,1,90,5,10),('claude','claude',1,1,80,5,10);",
        )
        .unwrap();
        let days = read_usage_days(&db).unwrap();
        assert!(days
            .iter()
            .all(|d| d.input_tokens == 90 && d.cached_tokens == 10));
        assert!(read_usage_days(&Connection::open_in_memory().unwrap())
            .unwrap()
            .is_empty());
    }

    use super::*;

    fn add(cfg: &mut ProxyConfig, id: &str, app: &str, base: &str, key: &str) {
        let e = ExtractedCcProvider {
            base_url: normalize_base_url(base),
            api_key: key.into(),
            ..Default::default()
        };
        upsert_provider(
            cfg,
            &mut CcImportSummary::default(),
            ProviderLabels {
                raw_id: id,
                app_type: app,
                name: id,
                notes: "",
                accent: "",
                in_failover: false,
            },
            e,
            Vec::new(),
        );
    }

    #[test]
    fn app_managers_preserve_ids_order_and_selected_codex_route() {
        let payload = json!({"version":2,"codex":{"current":"z","providers":{
            "a":{"sortIndex":2}, "z":{"sortIndex":1}}}, "gemini":{"providers":{"a":{"name":"Gemini"}}},
            "mcp":{"servers":{}}, "prompts":{}});
        let rows = json_rows(&payload).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["id"], "z");
        assert_eq!(rows[0]["app_type"], "codex");
        assert_eq!(rows[2]["app_type"], "gemini");
        assert!(json_rows(&json!({"prompts":{}})).is_err());
        let settings = json!({"auth":{"OPENAI_API_KEY":"synthetic-fixture"}, "config":
            "model_provider='z'\nmodel='fixture'\n[model_providers.a]\nbase_url='https://wrong.example/v1'\n[model_providers.z]\nbase_url='https://right.example/plan/v3'\nwire_api='chat'"});
        let imported = extract_from_settings_config("codex", &settings);
        assert_eq!(imported.base_url, "https://right.example/plan/v3");
        assert_eq!(imported.protocol, "chat_completions");
        assert_eq!(imported.default_model, "fixture");
        let mut gem = extract_from_settings_config(
            "gemini",
            &json!({"env":{
            "GOOGLE_GEMINI_BASE_URL":"https://relay.example/v1beta","GEMINI_MODEL":"synthetic"}}),
        );
        assert_eq!(gem.protocol, "gemini");
        protocol_from_meta(&mut gem, &json!({"isFullUrl":true}));
        assert!(
            gem.base_url.is_empty(),
            "never append a path to an unrecognized full URL"
        );
        let mut endpoint = extract_from_settings_config(
            "gemini",
            &json!({"baseUrl":"https://relay.example/plan/v1beta/models/native:generateContent"}),
        );
        protocol_from_meta(&mut endpoint, &json!({"isFullUrl":true}));
        assert_eq!(endpoint.base_url, "https://relay.example/plan/v1beta");
        assert_eq!(endpoint.default_model, "native");
    }

    #[test]
    fn mixed_environments_never_pair_a_key_with_a_different_relay() {
        let input = json!({"env":{"ANTHROPIC_BASE_URL":"https://a.example",
            "GOOGLE_GEMINI_BASE_URL":"https://b.example/v1beta","GEMINI_API_KEY":"gemini-only"},
            "options":{"baseURL":"https://c.example","apiKey":"another-provider"}});
        let claude = extract_from_settings_config("claude", &input);
        assert_eq!(claude.base_url, "https://a.example/v1");
        assert!(claude.api_key.is_empty());
        let gem = extract_from_settings_config("gemini", &input);
        assert_eq!(
            (gem.base_url.as_str(), gem.api_key.as_str()),
            ("https://b.example/v1beta", "gemini-only")
        );
        assert!(extract_from_settings_config("", &input).base_url.is_empty());
        let mut cfg = ProxyConfig::default();
        add(
            &mut cfg,
            "same",
            "codex",
            "https://primary.example",
            "primary-only",
        );
        cfg.providers
            .get_mut("same")
            .unwrap()
            .mirror_urls
            .push("https://mirror.example/v1".into());
        add(
            &mut cfg,
            "same",
            "codex",
            "https://mirror.example",
            "mirror-only",
        );
        assert_eq!(cfg.providers["same"].keys, ["primary-only"]);
        assert_eq!(cfg.providers["same_codex"].keys, ["mirror-only"]);
        let meta = json!({"custom_endpoints":{"a":{"url":"https://one.example/v2"},
            "b":{"url":"https://bad.example/?key=fixture"}, "c":{"url":"ftp://wrong.example"}}});
        assert_eq!(
            meta_mirrors(&meta).collect::<Vec<_>>(),
            ["https://one.example/v2"]
        );
    }

    #[test]
    fn case_sensitive_paths_are_distinct_and_reimport_does_not_shuffle_keys() {
        let mut cfg = ProxyConfig::default();
        add(
            &mut cfg,
            "same",
            "codex",
            "https://relay.example/A",
            "fixture-A",
        );
        add(
            &mut cfg,
            "same",
            "codex",
            "https://relay.example/a",
            "fixture-b",
        );
        assert_eq!(cfg.providers["same"].keys, ["fixture-A"]);
        assert_eq!(cfg.providers["same_codex"].keys, ["fixture-b"]);
    }

    #[test]
    fn old_and_current_cc_databases_load_without_touching_source() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE providers(id TEXT, app_type TEXT, name TEXT, settings_config TEXT);
            INSERT INTO providers VALUES('one','gemini','One','{}'),('two','claude','Two','{}')",
        )
        .unwrap();
        let old = read_db_providers(&db).unwrap();
        assert_eq!(old.len(), 2);
        assert!(!old[0].in_failover);
        db.execute_batch("ALTER TABLE providers ADD sort_index INTEGER; ALTER TABLE providers ADD in_failover_queue INTEGER;
            ALTER TABLE providers ADD meta TEXT; UPDATE providers SET sort_index=0, in_failover_queue=1 WHERE id='two'").unwrap();
        let rows = read_db_providers(&db).unwrap();
        assert_eq!(rows[0].id, "two");
        assert!(rows[0].in_failover);
    }

    #[test]
    fn router_backup_joins_only_explicit_active_api_connections() {
        let mut cfg = ProxyConfig::default();
        let data = json!({"providerNodes":[{"id":"custom","type":"openai-compatible","apiType":"responses","baseUrl":"https://example.test/relay","name":"Example"}],
            "providerConnections":[{"provider":"custom","authType":"apikey","apiKey":"fixture-only"},{"provider":"other","authType":"apikey","apiKey":"other-key"},{"provider":"custom","authType":"oauth","accessToken":"private-session"}],
            "apiKeys":[{"key":"downstream-only"}]});
        let report = import_from_router_json(&mut cfg, &data).unwrap();
        assert_eq!(
            (report["imported"].as_u64(), report["unmatched"].as_u64()),
            (Some(1), Some(2))
        );
        let entry = &cfg.providers["router-custom"];
        assert_eq!(entry.keys, ["fixture-only"]);
        assert_eq!(entry.base_url, "https://example.test/relay");
        assert_eq!(entry.protocol, "responses");
        assert_eq!(
            import_from_router_json(&mut cfg, &data).unwrap()["imported"],
            0
        );
    }

    #[test]
    fn a_shared_id_never_mixes_keys() {
        let mut cfg = ProxyConfig::default();
        cfg.providers.clear();
        for _ in 0..2 {
            add(
                &mut cfg,
                "default",
                "claude",
                "https://claude.example",
                "k-claude",
            );
            add(
                &mut cfg,
                "default",
                "codex",
                "https://codex.example/v1",
                "k-codex",
            );
            add(
                &mut cfg,
                "default",
                "codex",
                "https://other.example/v1",
                "k-other",
            );
            add(&mut cfg, "default", "gemini", "", "k-nowhere");
        }
        let got: Vec<_> = ["default", "default_codex", "default_codex_2"]
            .iter()
            .map(|p| {
                (
                    cfg.providers[*p].base_url.as_str(),
                    cfg.providers[*p].keys.clone(),
                )
            })
            .collect();
        assert_eq!(cfg.providers.len(), 3);
        assert_eq!(
            got[0],
            ("https://claude.example/v1", vec!["k-claude".to_string()])
        );
        assert_eq!(
            got[1],
            ("https://codex.example/v1", vec!["k-codex".to_string()])
        );
        assert_eq!(
            got[2],
            ("https://other.example/v1", vec!["k-other".to_string()])
        );
        // The same address still collects a second key.
        add(
            &mut cfg,
            "default",
            "claude",
            "https://claude.example/v1",
            "k-claude-2",
        );
        assert_eq!(cfg.providers["default"].keys, ["k-claude", "k-claude-2"]);
    }

    #[test]
    fn forgiving_json_provider_handles_nulls_int_bools_and_stringified_settings() {
        let row = json!({
            "id": "p1",
            "appType": "claude",
            "name": null,
            "notes": null,
            "iconColor": null,
            "inFailoverQueue": 1,
            "endpoints": [
                { "url": "https://mirror1.example/v1" },
                "https://mirror2.example/v1"
            ],
            "mirror_urls": null,
            "settingsConfig": "{\"env\":{\"ANTHROPIC_BASE_URL\":\"https://api.example/v1\",\"ANTHROPIC_AUTH_TOKEN\":\"k-test\",\"ANTHROPIC_MODEL\":\"claude-sonnet-4-6\"}}"
        });
        let p = parse_cc_json_provider(&row).expect("should parse forgivingly");
        assert_eq!(p.id, "p1");
        assert_eq!(p.app_type, "claude");
        assert!(p.in_failover_queue);
        assert_eq!(
            p.endpoints,
            vec!["https://mirror1.example/v1", "https://mirror2.example/v1"]
        );
        let ex = extract_from_settings_config(&p.app_type, &p.settings_config);
        assert_eq!(ex.base_url, "https://api.example/v1");
        assert_eq!(ex.api_key, "k-test");
        assert_eq!(ex.default_model, "claude-sonnet-4-6");
        assert_eq!(ex.protocol, "anthropic");
    }

    #[test]
    fn export_preserves_all_protocols_on_round_trip() {
        let mut cfg = ProxyConfig::default();
        cfg.providers.clear();
        for (pid, proto, model, url) in [
            ("p_auto", "auto", "gpt-5.4", "https://auto.example/v1"),
            ("p_resp", "responses", "gpt-5.4", "https://resp.example/v1"),
            (
                "p_chat",
                "chat_completions",
                "deepseek-v3",
                "https://chat.example/v1",
            ),
            (
                "p_anth",
                "anthropic",
                "claude-sonnet-4-6",
                "https://anth.example/v1",
            ),
            (
                "p_gem",
                "gemini",
                "gemini-2.5-pro",
                "https://gem.example/v1beta",
            ),
        ] {
            cfg.providers.insert(
                pid.to_string(),
                ProviderEntry {
                    name: pid.to_string(),
                    sub: String::new(),
                    base_url: url.to_string(),
                    env_key: format!("{}_API_KEY", pid.to_ascii_uppercase()),
                    accent: "#38bdf8".to_string(),
                    keys: vec![format!("k-{pid}")],
                    default_model: model.to_string(),
                    fallback_model: String::new(),
                    extra_headers: BTreeMap::new(),
                    protocol: proto.to_string(),
                    mirror_urls: Vec::new(),
                    agents_md: Default::default(),
                    model_agents_md: Default::default(),
                    user_agent: String::new(),
                    stealth_mode: true,
                    session_filter_mode: String::new(),
                    decacher_mode: String::new(),
                    stealth_pin_key: true,
                    stealth_skip_probes: true,
                    stealth_protocol_retry: false,
                },
            );
        }
        let exported = export_cc_switch_json(&cfg, true);
        let rows = json_rows(&exported).unwrap();
        let mut round = ProxyConfig::default();
        round.providers.clear();
        let mut summary = CcImportSummary::default();
        for item in rows {
            let p = parse_cc_json_provider(&item).unwrap();
            let mut ex = extract_from_settings_config(&p.app_type, &p.settings_config);
            protocol_from_meta(&mut ex, &item["meta"]);
            upsert_provider(
                &mut round,
                &mut summary,
                ProviderLabels {
                    raw_id: &p.id,
                    app_type: &p.app_type,
                    name: &p.name,
                    notes: &p.notes,
                    accent: &p.icon_color,
                    in_failover: p.in_failover_queue,
                },
                ex,
                p.mirror_urls,
            );
        }
        assert_eq!(round.providers["p_auto"].protocol, "auto");
        assert_eq!(round.providers["p_resp"].protocol, "responses");
        assert_eq!(round.providers["p_chat"].protocol, "chat_completions");
        assert_eq!(round.providers["p_anth"].protocol, "anthropic");
        assert_eq!(round.providers["p_gem"].protocol, "gemini");
    }
}
