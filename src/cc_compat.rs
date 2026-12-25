use crate::config::{
    home_dir, normalize_base_url, save_config, ProviderEntry, ProxyConfig,
};
use crate::features::DailyTokenBucket;
use crate::proxy::AppState;
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;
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
    pub endpoints_merged: usize,
    pub failover_added: usize,
    pub usage_days_imported: usize,
    pub usage_requests_imported: u64,
}

impl CcImportSummary {
    pub fn to_json(&self, source: &str) -> Value {
        let msg = format!(
            "CC Switch import ({}): {} added, {} updated, {} mirrors, {} failover, {} usage days ({} reqs).",
            source,
            self.imported_providers,
            self.updated_providers,
            self.endpoints_merged,
            self.failover_added,
            self.usage_days_imported,
            self.usage_requests_imported
        );
        json!({
            "ok": true,
            "source": source,
            "imported_providers": self.imported_providers,
            "updated_providers": self.updated_providers,
            "skipped_providers": self.skipped_providers,
            "endpoints_merged": self.endpoints_merged,
            "failover_added": self.failover_added,
            "usage_days_imported": self.usage_days_imported,
            "usage_requests_imported": self.usage_requests_imported,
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

fn first_nonempty<'a>(vals: &[Option<&'a str>]) -> String {
    for v in vals.iter().flatten() {
        let t = v.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    String::new()
}

fn extract_toml_field(toml_str: &str, keys: &[&str]) -> String {
    let Ok(val) = toml_str.trim_start_matches('\u{feff}').parse::<toml::Value>() else {
        return String::new();
    };
    for key in keys {
        if let Some(s) = val.get(*key).and_then(|v| v.as_str()) {
            let t = s.trim();
            if !t.is_empty() {
                return t.to_string();
            }
        }
    }
    // Look inside [model_providers.*]
    if let Some(mp) = val.get("model_providers").and_then(|v| v.as_table()) {
        for (_, tbl) in mp {
            for key in keys {
                if let Some(s) = tbl.get(*key).and_then(|v| v.as_str()) {
                    let t = s.trim();
                    if !t.is_empty() {
                        return t.to_string();
                    }
                }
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
    if at == "codex" || cfg_val.get("config").and_then(|v| v.as_str()).is_some() {
        let auth = cfg_val.get("auth");
        let toml_cfg = cfg_val
            .get("config")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        out.base_url = extract_toml_field(toml_cfg, &["base_url"]);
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
        if !out.base_url.is_empty() {
            out.protocol = "responses".to_string();
        }
    }

    // 2. Claude / Gemini / env-map format: { env: { ... } }
    if let Some(env) = cfg_val.get("env").and_then(|v| v.as_object()) {
        if out.base_url.is_empty() {
            out.base_url = first_nonempty(&[
                env.get("ANTHROPIC_BASE_URL").and_then(|v| v.as_str()),
                env.get("GOOGLE_GEMINI_BASE_URL").and_then(|v| v.as_str()),
                env.get("OPENAI_BASE_URL").and_then(|v| v.as_str()),
                env.get("OPENAI_API_BASE").and_then(|v| v.as_str()),
            ]);
        }
        if out.api_key.is_empty() {
            out.api_key = first_nonempty(&[
                env.get("ANTHROPIC_AUTH_TOKEN").and_then(|v| v.as_str()),
                env.get("ANTHROPIC_API_KEY").and_then(|v| v.as_str()),
                env.get("GEMINI_API_KEY").and_then(|v| v.as_str()),
                env.get("OPENAI_API_KEY").and_then(|v| v.as_str()),
            ]);
        }
        if out.default_model.is_empty() {
            out.default_model = first_nonempty(&[
                env.get("ANTHROPIC_MODEL").and_then(|v| v.as_str()),
                env.get("ANTHROPIC_DEFAULT_SONNET_MODEL")
                    .and_then(|v| v.as_str()),
                env.get("ANTHROPIC_DEFAULT_OPUS_MODEL")
                    .and_then(|v| v.as_str()),
                env.get("GEMINI_MODEL").and_then(|v| v.as_str()),
                env.get("OPENAI_MODEL").and_then(|v| v.as_str()),
            ]);
        }
    }

    // 3. OpenCode / MCode / generic nested options: { options: { baseURL, apiKey }, ... }
    if let Some(opts) = cfg_val.get("options").and_then(|v| v.as_object()) {
        if out.base_url.is_empty() {
            out.base_url = first_nonempty(&[
                opts.get("baseURL").and_then(|v| v.as_str()),
                opts.get("base_url").and_then(|v| v.as_str()),
                opts.get("url").and_then(|v| v.as_str()),
            ]);
        }
        if out.api_key.is_empty() {
            out.api_key = first_nonempty(&[
                opts.get("apiKey").and_then(|v| v.as_str()),
                opts.get("api_key").and_then(|v| v.as_str()),
                opts.get("token").and_then(|v| v.as_str()),
            ]);
        }
        if let Some(hdrs) = opts.get("headers").and_then(|v| v.as_object()) {
            for (k, v) in hdrs {
                if let Some(sv) = v.as_str() {
                    out.extra_headers.insert(k.clone(), sv.to_string());
                }
            }
        }
    }

    // 4. Direct flat fields (OpenClaw, Hermes, Pi, OMP, Kimi, Copilot, Qoder, ZCode, Agy, WorkBuddy)
    if let Some(obj) = cfg_val.as_object() {
        if out.base_url.is_empty() {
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
        if out.api_key.is_empty() {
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
                out.extra_headers.entry(k.clone()).or_insert_with(|| sv.to_string());
            }
        }
    }

    // Skip CC Switch internal loopback proxy URLs if a user already had CC Switch proxying
    let low_url = out.base_url.to_ascii_lowercase();
    if low_url.contains("127.0.0.1:15721") || low_url.contains("localhost:15721") {
        out.base_url.clear();
    }

    out.base_url = normalize_base_url(&out.base_url);
    out
}

/// Which Exo provider an imported entry belongs to. CC Switch reuses one id (often
/// `default`) for different apps, so an id alone is not enough: the address must match
/// too, or a key would be sent to another provider.
fn pick_pid(cfg: &ProxyConfig, raw_id: &str, app_type: &str, base_url: &str) -> Option<String> {
    let pid = sanitize_pid(raw_id);
    let same = |id: &str| {
        cfg.providers.get(id).map(|e| {
            let ours = normalize_base_url(&e.base_url);
            ours.is_empty()
                || ours.eq_ignore_ascii_case(base_url)
                || e.mirror_urls.iter().any(|m| normalize_base_url(m).eq_ignore_ascii_case(base_url))
        })
    };
    if base_url.is_empty() {
        // Without an address there is no telling whose key it is.
        return None;
    }
    let app = sanitize_pid(if app_type.trim().is_empty() { "import" } else { app_type });
    std::iter::once(pid.clone())
        .chain(std::iter::once(format!("{pid}_{app}")))
        .chain((2..100).map(|n| format!("{pid}_{app}_{n}")))
        .find(|id| same(id).unwrap_or(true))
}

fn upsert_provider(
    cfg: &mut ProxyConfig,
    summary: &mut CcImportSummary,
    raw_id: &str,
    app_type: &str,
    name: &str,
    notes: &str,
    accent: &str,
    in_failover: bool,
    extracted: ExtractedCcProvider,
    mirror_urls: Vec<String>,
) {
    let Some(pid) = pick_pid(cfg, raw_id, app_type, &extracted.base_url) else {
        summary.skipped_providers += 1;
        return;
    };

    let safe_accent = {
        let a = accent.trim();
        if a.starts_with('#') && (a.len() == 4 || a.len() == 7) {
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
            if !existing.extra_headers.contains_key(&k) {
                existing.extra_headers.insert(k, v);
                changed = true;
            }
        }
        for m in mirror_urls {
            let norm = normalize_base_url(&m);
            if !norm.is_empty()
                && norm != existing.base_url
                && !existing.mirror_urls.iter().any(|x| x == &norm)
            {
                existing.mirror_urls.push(norm);
                summary.endpoints_merged += 1;
                changed = true;
            }
        }
        if changed {
            summary.updated_providers += 1;
        } else {
            summary.skipped_providers += 1;
        }
    } else {
        if extracted.base_url.is_empty() {
            summary.skipped_providers += 1;
            return;
        }
        let mut clean_mirrors = Vec::new();
        for m in mirror_urls {
            let norm = normalize_base_url(&m);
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
                stealth_mode: true,
            },
        );
        summary.imported_providers += 1;
    }

    if in_failover && !cfg.failover_queue.contains(&pid) && cfg.providers.contains_key(&pid) {
        cfg.failover_queue.push(pid);
        summary.failover_added += 1;
    }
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
                endpoints_map
                    .entry((row.0, row.1))
                    .or_default()
                    .push(row.2);
            }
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
    }

    let mut raw_rows = Vec::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT id, app_type, name, settings_config, COALESCE(notes, ''), COALESCE(icon_color, ''), in_failover_queue
                 FROM providers
                 ORDER BY COALESCE(sort_index, 999999) ASC, id ASC",
            )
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
                })
            })
            .map_err(|e| format!("Failed to read CC Switch provider rows: {}", e))?;
        for row in rows.flatten() {
            raw_rows.push(row);
        }
    }

    let mut summary = CcImportSummary::default();
    state.update_config(|cfg| {
        for row in raw_rows {
            let cfg_val: Value =
                serde_json::from_str(&row.settings_config).unwrap_or(Value::Null);
            let extracted = extract_from_settings_config(&row.app_type, &cfg_val);
            let mirrors = endpoints_map
                .remove(&(row.id.clone(), row.app_type.clone()))
                .unwrap_or_default();
            upsert_provider(
                cfg,
                &mut summary,
                &row.id,
                &row.app_type,
                &row.name,
                &row.notes,
                &row.icon_color,
                row.in_failover,
                extracted,
                mirrors,
            );
        }
        let _ = save_config(cfg);
    });

    // Optional usage history migration (skips dates that already have data in Exo Switch)
    if import_usage {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT date, SUM(request_count), SUM(success_count), SUM(input_tokens), SUM(output_tokens), SUM(cache_read_tokens)
             FROM usage_daily_rollups
             GROUP BY date
             ORDER BY date ASC",
        ) {
            let mut imported_days: Vec<(String, u64, u64, u64, u64, u64)> = Vec::new();
            if let Ok(rows) = stmt.query_map([], |r| {
                let reqs = r.get::<_, i64>(1).unwrap_or(0).max(0) as u64;
                let ok_cnt = r.get::<_, i64>(2).unwrap_or(0).max(0) as u64;
                let failed = reqs.saturating_sub(ok_cnt);
                Ok((
                    r.get::<_, String>(0)?,
                    reqs,
                    failed,
                    r.get::<_, i64>(3).unwrap_or(0).max(0) as u64,
                    r.get::<_, i64>(4).unwrap_or(0).max(0) as u64,
                    r.get::<_, i64>(5).unwrap_or(0).max(0) as u64,
                ))
            }) {
                for row in rows.flatten() {
                    if !row.0.trim().is_empty() {
                        imported_days.push(row);
                    }
                }
            }
            if !imported_days.is_empty() {
                if let Ok(mut buckets) = state.daily_buckets.lock() {
                    let mut add_req = 0u64;
                    let mut add_fail = 0u64;
                    let mut add_in = 0u64;
                    let mut add_out = 0u64;
                    let mut add_cache = 0u64;
                    for (date, reqs, failed, inp, outp, cached) in imported_days {
                        if !buckets.contains_key(&date) {
                            buckets.insert(
                                date.clone(),
                                DailyTokenBucket {
                                    date,
                                    requests: reqs,
                                    failed,
                                    input_tokens: inp,
                                    output_tokens: outp,
                                    cached_tokens: cached,
                                },
                            );
                            add_req += reqs;
                            add_fail += failed;
                            add_in += inp;
                            add_out += outp;
                            add_cache += cached;
                            summary.usage_days_imported += 1;
                            summary.usage_requests_imported += reqs;
                        }
                    }
                    if add_req > 0 || add_in > 0 || add_out > 0 {
                        state.total_requests.fetch_add(add_req, Ordering::Relaxed);
                        state.failed_requests.fetch_add(add_fail, Ordering::Relaxed);
                        state.total_input_tokens.fetch_add(add_in, Ordering::Relaxed);
                        state.total_output_tokens.fetch_add(add_out, Ordering::Relaxed);
                        state.total_cached_tokens.fetch_add(add_cache, Ordering::Relaxed);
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

#[derive(Debug, Deserialize)]
struct CcJsonProvider {
    #[serde(default)]
    id: String,
    #[serde(default)]
    app_type: String,
    #[serde(default)]
    name: String,
    #[serde(rename = "settingsConfig", alias = "settings_config", default)]
    settings_config: Value,
    #[serde(default)]
    notes: Option<String>,
    #[serde(rename = "iconColor", alias = "icon_color", default)]
    icon_color: Option<String>,
    #[serde(rename = "inFailoverQueue", alias = "in_failover_queue", default)]
    in_failover_queue: bool,
    #[serde(default)]
    endpoints: Vec<String>,
    #[serde(default)]
    mirror_urls: Vec<String>,
}

pub fn import_from_cc_switch_json(
    state: &AppState,
    payload: &Value,
) -> Result<CcImportSummary, String> {
    let arr: Vec<Value> = if let Some(list) = payload.as_array() {
        list.clone()
    } else if let Some(list) = payload.get("providers").and_then(|v| v.as_array()) {
        list.clone()
    } else if let Some(obj) = payload.get("providers").and_then(|v| v.as_object()) {
        // Also support map-style { providers: { id: { ... } } }
        obj.iter()
            .map(|(k, v)| {
                let mut cloned = v.clone();
                if let Some(m) = cloned.as_object_mut() {
                    m.entry("id".to_string())
                        .or_insert_with(|| Value::String(k.clone()));
                }
                cloned
            })
            .collect()
    } else {
        return Err("Unrecognized CC Switch JSON format (expected a providers array or object)."
            .to_string());
    };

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
                        sanitize_pid(pid),
                        ep.get("app_type").or_else(|| ep.get("appType")).and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    ))
                    .or_default()
                    .push(url.to_string());
            }
        }
    }

    let mut summary = CcImportSummary::default();
    state.update_config(|cfg| {
        for item in arr {
            let Ok(p) = serde_json::from_value::<CcJsonProvider>(item.clone()) else {
                summary.skipped_providers += 1;
                continue;
            };
            let raw_id = if !p.id.trim().is_empty() {
                p.id.clone()
            } else {
                p.name.clone()
            };
            let extracted = if !p.settings_config.is_null() {
                extract_from_settings_config(&p.app_type, &p.settings_config)
            } else {
                extract_from_settings_config(&p.app_type, &item)
            };
            let mut mirrors = p.endpoints;
            mirrors.extend(p.mirror_urls);
            // Mirrors get this provider's key, so only take those of the same app.
            let id = sanitize_pid(&raw_id);
            for app in [p.app_type.as_str(), ""] {
                mirrors.extend(ep_map.remove(&(id.clone(), app.to_string())).unwrap_or_default());
            }
            upsert_provider(
                cfg,
                &mut summary,
                &raw_id,
                &p.app_type,
                &p.name,
                p.notes.as_deref().unwrap_or(""),
                p.icon_color.as_deref().unwrap_or(""),
                p.in_failover_queue,
                extracted,
                mirrors,
            );
        }
        let _ = save_config(cfg);
    });

    Ok(summary)
}

pub fn export_cc_switch_json(cfg: &ProxyConfig, include_keys: bool) -> Value {
    let failover_set: HashSet<&str> = cfg.failover_queue.iter().map(|s| s.as_str()).collect();
    let mut ids: Vec<&String> = cfg.providers.keys().collect();
    ids.sort();

    let mut providers_out = Vec::new();
    let mut endpoints_out = Vec::new();

    for (idx, pid) in ids.iter().enumerate() {
        let entry = &cfg.providers[*pid];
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
        let is_claude = entry.default_model.to_ascii_lowercase().contains("claude");
        let app_type = if is_claude { "claude" } else { "codex" };
        let settings_config = if is_claude {
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": entry.base_url,
                    "ANTHROPIC_AUTH_TOKEN": api_key,
                    "ANTHROPIC_MODEL": entry.default_model,
                }
            })
        } else {
            let mut toml_lines = vec![
                format!("base_url = \"{}\"", entry.base_url.replace('"', "\\\"")),
            ];
            if !entry.default_model.trim().is_empty() {
                toml_lines.push(format!(
                    "model = \"{}\"",
                    entry.default_model.replace('"', "\\\"")
                ));
            }
            json!({
                "auth": {
                    "OPENAI_API_KEY": api_key,
                },
                "config": toml_lines.join("\n"),
            })
        };

        providers_out.push(json!({
            "id": pid,
            "app_type": app_type,
            "name": entry.name,
            "settingsConfig": settings_config,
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
    use super::*;

    fn add(cfg: &mut ProxyConfig, id: &str, app: &str, base: &str, key: &str) {
        let e = ExtractedCcProvider { base_url: normalize_base_url(base), api_key: key.into(), ..Default::default() };
        upsert_provider(cfg, &mut CcImportSummary::default(), id, app, id, "", "", false, e, Vec::new());
    }

    #[test]
    fn a_shared_id_never_mixes_keys() {
        let mut cfg = ProxyConfig::default();
        cfg.providers.clear();
        for _ in 0..2 {
            add(&mut cfg, "default", "claude", "https://claude.example", "k-claude");
            add(&mut cfg, "default", "codex", "https://codex.example/v1", "k-codex");
            add(&mut cfg, "default", "codex", "https://other.example/v1", "k-other");
            add(&mut cfg, "default", "gemini", "", "k-nowhere");
        }
        let got: Vec<_> = ["default", "default_codex", "default_codex_2"].iter().map(|p| (cfg.providers[*p].base_url.as_str(), cfg.providers[*p].keys.clone())).collect();
        assert_eq!(cfg.providers.len(), 3);
        assert_eq!(got[0], ("https://claude.example/v1", vec!["k-claude".to_string()]));
        assert_eq!(got[1], ("https://codex.example/v1", vec!["k-codex".to_string()]));
        assert_eq!(got[2], ("https://other.example/v1", vec!["k-other".to_string()]));
        // The same address still collects a second key.
        add(&mut cfg, "default", "claude", "https://claude.example/v1", "k-claude-2");
        assert_eq!(cfg.providers["default"].keys, ["k-claude", "k-claude-2"]);
    }
}
