use crate::aggregation::{connection_name, for_claude_code, is_qualified, label as model_label};
use crate::config::{
    base_local_url, claude_desktop_dirs, claude_settings_path, codex_backup_path,
    codex_config_path, deepseek_config_path, dsh_home_dir, extract_host, gemini_env_path,
    get_user_env_var, opencode_config_path, resolve_active_provider, save_config, set_user_env_var,
    trace_line, ProviderEntry, ProxyConfig, EXO_CLAUDE_DESKTOP_PROFILE_ID,
    EXO_CLAUDE_DESKTOP_PROFILE_NAME,
};
use axum::http::HeaderMap;
use regex::Regex;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;

pub const CLAUDE_MODEL_DISCOVERY: &str = "CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY";
pub const CODEX_MODEL_PROVIDER_ID: &str = "custom";

pub fn resolve_target_model(
    entry: &ProviderEntry,
    requested_model: Option<&str>,
) -> Option<String> {
    if let Some(m) = requested_model {
        let trimmed = m.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if !entry.default_model.trim().is_empty() {
        return Some(entry.default_model.trim().to_string());
    }
    if !entry.fallback_model.trim().is_empty() {
        return Some(entry.fallback_model.trim().to_string());
    }
    None
}

fn is_chat_capable_model(id: &str) -> bool {
    let m = id.trim().to_lowercase();
    if m.is_empty() {
        return false;
    }
    const EXCLUDE: &[&str] = &[
        "embedding",
        "text-embedding",
        "whisper",
        "tts-",
        "/tts-",
        "dall-e",
        "dalle",
        "moderation",
        "sora",
        "imagen",
        "veo-",
        "suno",
        "kling",
        "vidu",
        "midjourney",
        "flux",
        "stable-diffusion",
        "sdxl",
        "cogview",
        "cogvideo",
    ];
    !EXCLUDE.iter().any(|bad| m.contains(bad))
}

pub fn matches_harness_family(kind: &str, id: &str) -> bool {
    let m = id.to_lowercase();
    match kind {
        "codex" => {
            m.contains("gpt")
                || m.contains("codex")
                || m.contains("astra")
                || m.contains("sol")
                || m.contains("chatgpt")
                || m.starts_with("o1")
                || m.starts_with("o3")
                || m.starts_with("o4")
                || m.contains("/o1")
                || m.contains("/o3")
                || m.contains("/o4")
        }
        "claude" => m.contains("claude") || m.contains("anthropic"),
        "deepseek" => m.contains("deepseek"),
        "gemini" | "agy" => m.contains("gemini") || m.contains("gemma"),
        "grok" => m.contains("grok"),
        "kimi" => m.contains("kimi") || m.contains("moonshot"),
        "mcode" => m.contains("minimax") || m.contains("abab") || m.contains("m2"),
        _ => true,
    }
}

/// Builds the exact ordered list of models that a harness should display and use
/// when activating a provider, overwriting any previous provider's models.
pub fn filter_harness_models(
    kind: &str,
    entry: &ProviderEntry,
    available_models: &[String],
    requested_model: Option<&str>,
) -> Vec<String> {
    // A list the user put together is written as it is.
    if available_models.iter().any(|m| is_qualified(m)) {
        return available_models.to_vec();
    }
    let mut usable: Vec<String> = Vec::new();
    for m in available_models {
        let t = m.trim();
        if !t.is_empty() && is_chat_capable_model(t) && !usable.iter().any(|x| x == t) {
            usable.push(t.to_string());
        }
    }

    let family_matches: Vec<String> = usable
        .iter()
        .filter(|m| matches_harness_family(kind, m))
        .cloned()
        .collect();

    let mut out = if !family_matches.is_empty() {
        family_matches
    } else {
        usable
    };

    // Ensure an explicitly requested model is always first in the list
    if let Some(req) = requested_model.map(|s| s.trim()).filter(|s| !s.is_empty()) {
        out.retain(|x| x != req);
        out.insert(0, req.to_string());
    }

    // Fallback to provider's default/fallback model if catalog hasn't been scanned yet
    if out.is_empty() {
        for cand in [entry.default_model.trim(), entry.fallback_model.trim()] {
            if !cand.is_empty() && !out.iter().any(|x| x == cand) {
                out.push(cand.to_string());
            }
        }
    }
    out
}

/// The models a Codex program knows by itself.
fn codex_bundled_models(exe: &str) -> Option<Vec<Value>> {
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["debug", "models", "--bundled"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let val: Value = serde_json::from_slice(&out.stdout).ok()?;
    let models: Vec<Value> = val["models"]
        .as_array()?
        .iter()
        .filter(|m| m.is_object())
        .cloned()
        .collect();
    (!models.is_empty()).then_some(models)
}

/// What Codex should know about a model. Codex talks to its newest models in a
/// way no other model understands, so only the same model gets that description.
fn codex_template(known: &[Value], slug: &str) -> Value {
    let name = slug.rsplit('/').next().unwrap_or(slug);
    if let Some(own) = known.iter().find(|m| m["slug"] == name) {
        return own.clone();
    }
    let is_plain = |m: &&Value| m["use_responses_lite"] != true && m["tool_mode"].is_null();
    let is_offered = |m: &&Value| m["visibility"] == "list" && m["supported_in_api"] == true;
    let found = known
        .iter()
        .find(|m| is_offered(m) && is_plain(m))
        .or_else(|| known.iter().find(is_offered))
        .or_else(|| known.first());
    let mut plain = found.cloned().unwrap_or_default();
    if let Some(about) = plain.as_object_mut() {
        about.remove("tool_mode");
        for special in ["use_responses_lite", "supports_search_tool"] {
            if about.contains_key(special) {
                about.insert(special.to_string(), json!(false));
            }
        }
    }
    plain
}

fn find_windows_codex_msix_cli() -> Option<String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        let ps = r#"
$pkgs = @(Get-AppxPackage -Name '*Codex*' -ErrorAction SilentlyContinue)
foreach ($p in $pkgs) {
  if (-not $p.InstallLocation) { continue }
  foreach ($rel in @('app\resources\codex.exe', 'resources\codex.exe', 'codex.exe')) {
    $cand = Join-Path $p.InstallLocation $rel
    if (Test-Path -LiteralPath $cand) { Write-Output $cand; exit 0 }
  }
  $hit = Get-ChildItem -Path $p.InstallLocation -Recurse -Filter 'codex.exe' -ErrorAction SilentlyContinue | Select-Object -First 1
  if ($hit) { Write-Output $hit.FullName; exit 0 }
}
"#;
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", ps])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        let found = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !found.is_empty() && Path::new(&found).exists() {
            return Some(found);
        }
    }
    None
}

fn load_codex_bundled_models() -> Option<Vec<Value>> {
    // Cache both positive and negative results so missing Codex CLI never blocks
    // Tokio worker threads repeatedly on every `wire_codex` call.
    static CACHED: OnceLock<Option<Vec<Value>>> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            let mut candidates: Vec<String> = vec!["codex".to_string()];
            if let Ok(env_cli) = std::env::var("CODEX_CLI_PATH") {
                let t = env_cli.trim().to_string();
                if !t.is_empty() && Path::new(&t).exists() {
                    candidates.push(t);
                }
            }
            if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
                let cand = Path::new(&local_app)
                    .join("OpenAI")
                    .join("Codex")
                    .join("bin")
                    .join("codex.exe");
                if cand.exists() {
                    candidates.push(cand.to_string_lossy().to_string());
                }
            }
            #[cfg(unix)]
            {
                let home = crate::config::home_dir();
                for cand in [
                    home.join(".local/bin/codex"),
                    home.join(".npm-global/bin/codex"),
                    home.join(".bun/bin/codex"),
                    PathBuf::from("/usr/local/bin/codex"),
                    PathBuf::from("/usr/bin/codex"),
                    PathBuf::from("/opt/Codex/resources/codex"),
                    PathBuf::from("/opt/codex/codex"),
                ] {
                    if cand.exists() {
                        candidates.push(cand.to_string_lossy().to_string());
                    }
                }
            }
            if let Some(msix_cli) = find_windows_codex_msix_cli() {
                candidates.push(msix_cli);
            }

            for exe in candidates {
                if let Some(models) = codex_bundled_models(&exe) {
                    return Some(models);
                }
            }

            trace_line(
                "CODEX_CATALOG   | bundled codex template unavailable; omitting model_catalog_json",
            );
            None
        })
        .clone()
}

fn build_codex_model_entry(
    template: &Value,
    slug: &str,
    provider_name: &str,
    priority: usize,
) -> Value {
    let mut obj = template.as_object().cloned().unwrap_or_default();
    obj.insert("slug".to_string(), json!(slug));
    obj.insert("display_name".to_string(), json!(model_label(slug)));
    obj.insert(
        "description".to_string(),
        json!(format!("{} ({})", slug, provider_name)),
    );
    obj.insert("visibility".to_string(), json!("list"));
    obj.insert("supported_in_api".to_string(), json!(true));
    obj.insert("priority".to_string(), json!(priority));
    Value::Object(obj)
}

fn write_codex_model_catalog(
    models: &[String],
    provider_name: &str,
) -> Result<Option<String>, String> {
    let codex_dir = codex_config_path()
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| crate::config::home_dir().join(".codex"));
    fs::create_dir_all(&codex_dir).map_err(|e| format!("create .codex dir failed: {}", e))?;

    // Always clear stale models_cache.json so Codex reloads the active provider's models
    let cache_path = codex_dir.join("models_cache.json");
    if cache_path.exists() {
        let _ = fs::remove_file(&cache_path);
    }

    let catalog_path = codex_dir.join("exo_model_catalog.json");
    let Some(known) = (!models.is_empty())
        .then(load_codex_bundled_models)
        .flatten()
    else {
        // Never write a guessed fallback schema; remove any stale catalog file so Codex always boots cleanly.
        if catalog_path.exists() {
            let _ = fs::remove_file(&catalog_path);
        }
        return Ok(None);
    };

    let entries: Vec<Value> = models
        .iter()
        .enumerate()
        .map(|(i, slug)| {
            build_codex_model_entry(&codex_template(&known, slug), slug, provider_name, i + 1)
        })
        .collect();

    let body = serde_json::to_string_pretty(&json!({ "models": entries }))
        .map_err(|e| format!("serialize codex model catalog failed: {}", e))?;
    crate::config::atomic_write_file(&catalog_path, format!("{}\n", body).as_bytes())
        .map_err(|e| format!("write exo_model_catalog.json failed: {}", e))?;

    // Use forward slashes for clean cross-platform TOML path strings on Windows
    let path_str = catalog_path.to_string_lossy().replace('\\', "/");
    Ok(Some(path_str))
}

pub fn read_codex_root_value(key: &str, default_val: &str) -> String {
    let path = codex_config_path();
    let Ok(raw) = fs::read_to_string(&path) else {
        return default_val.to_string();
    };
    let clean = raw.trim_start_matches('\u{feff}');
    if let Ok(parsed) = clean.parse::<toml::Value>() {
        if let Some(v) = parsed.get(key).and_then(|v| v.as_str()) {
            let s = v.trim();
            if !s.is_empty() {
                return s.to_string();
            }
        }
    }
    default_val.to_string()
}

fn set_toml_root_key(head: &str, key: &str, formatted_value: &str) -> String {
    let mut lines: Vec<String> = head.lines().map(|l| l.to_string()).collect();
    let pat = format!(r"^[ \t]*{}[ \t]*=", regex::escape(key));
    let re = Regex::new(&pat).expect("valid root key regex");
    let mut replaced = false;
    for line in &mut lines {
        if re.is_match(line) {
            *line = format!("{} = {}", key, formatted_value);
            replaced = true;
            break;
        }
    }
    if !replaced {
        lines.push(format!("{} = {}", key, formatted_value));
    }
    lines.join("\n")
}

fn remove_toml_root_key(head: &str, key: &str) -> String {
    let pat = format!(r"^[ \t]*{}[ \t]*=", regex::escape(key));
    let re = Regex::new(&pat).expect("valid root key regex");
    head.lines()
        .filter(|line| !re.is_match(line))
        .collect::<Vec<_>>()
        .join("\n")
}

fn escape_toml_basic_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub fn reject_session_only(
    cfg: &ProxyConfig,
    pid: &str,
    entry: &ProviderEntry,
    harness: &str,
) -> Result<(), String> {
    if pid == crate::auth_import::CODEX
        || (!entry.keys.iter().any(|k| !k.trim().is_empty())
            && cfg.sessions.slots(pid, entry).is_some())
    {
        return Err(format!(
            "{} is a Codex session account and cannot be wired to {}. Wire it to Codex via Exo Proxy instead.",
            entry.name, harness
        ));
    }
    Ok(())
}

pub fn wire_codex(
    cfg: &mut ProxyConfig,
    target_pid: Option<&str>,
    via_proxy: bool,
    restart_app: bool,
    requested_model: Option<&str>,
    available_models: &[String],
) -> Result<String, String> {
    let Some((pid, entry_ref, display_name)) = resolve_active_provider(cfg, target_pid) else {
        return Err("Add a provider with an API key first.".to_string());
    };
    let entry = entry_ref.clone();
    let display_name = connection_name(display_name, available_models);
    if !via_proxy && cfg.sessions.slots(&pid, &entry).is_some() {
        return Err("Session credentials require the Exo Switch proxy.".into());
    }

    // Always use a fixed "custom" provider ID (matches cc-switch convention) so switching
    // upstream providers never invalidates existing Codex chat sessions with
    // "This chat uses <old_provider>, which is no longer configured."
    let codex_pid = CODEX_MODEL_PROVIDER_ID.to_string();

    let target_url = if via_proxy {
        format!("{}/p/{}/v1", base_local_url(), pid)
    } else {
        entry.base_url.clone()
    };

    let env_key_name = if via_proxy {
        "EXO_PROXY_KEY".to_string()
    } else if !entry.env_key.trim().is_empty() {
        entry.env_key.trim().to_string()
    } else {
        format!("{}_API_KEY", pid.to_uppercase())
    };

    if via_proxy {
        if get_user_env_var("EXO_PROXY_KEY").is_empty() {
            set_user_env_var("EXO_PROXY_KEY", "exo-local-key");
        }
    } else if let Some(first_key) = entry.keys.first() {
        if !first_key.trim().is_empty() {
            set_user_env_var(&env_key_name, first_key);
        }
    }

    let path = codex_config_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create .codex dir failed: {}", e))?;
    }

    // Save a one-time pre-proxy backup so the user can always restore original config.toml
    let backup = codex_backup_path();
    if path.exists() && !backup.exists() {
        if let Some(bp) = backup.parent() {
            let _ = fs::create_dir_all(bp);
        }
        let _ = fs::copy(&path, &backup);
    }

    let raw_text = if path.exists() {
        fs::read_to_string(&path).unwrap_or_else(|_| "model = \"gpt-6.3-astra\"\n".to_string())
    } else {
        "model = \"gpt-6.3-astra\"\n".to_string()
    };

    let text = raw_text
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");

    static SEC_RE: OnceLock<Regex> = OnceLock::new();
    let sec_re = SEC_RE.get_or_init(|| Regex::new(r"(?m)^\[").expect("sec regex"));
    let (head_raw, tail) = if let Some(m) = sec_re.find(&text) {
        (&text[..m.start()], &text[m.start()..])
    } else {
        (text.as_str(), "")
    };

    static OAI_BASE_RE: OnceLock<Regex> = OnceLock::new();
    let oai_re = OAI_BASE_RE
        .get_or_init(|| Regex::new(r"(?m)^[ \t]*openai_base_url[ \t]*=.*(?:\n|$)").unwrap());
    let mut head = oai_re.replace_all(head_raw, "").to_string();

    head = set_toml_root_key(&head, "model_provider", &format!("\"{}\"", codex_pid));
    head = set_toml_root_key(&head, "model_auto_compact_token_limit", "230000");

    let mut harness_models =
        filter_harness_models("codex", &entry, available_models, requested_model);
    if via_proxy && !available_models.iter().any(|m| is_qualified(m)) {
        for id in crate::aggregation::selected(cfg) {
            if !harness_models.contains(id) {
                harness_models.push(id.clone());
            }
        }
    }
    let target_model = harness_models
        .first()
        .cloned()
        .or_else(|| resolve_target_model(&entry, requested_model));
    if let Some(ref dm) = target_model {
        let safe_dm = dm.replace('\\', "\\\\").replace('"', "\\\"");
        head = set_toml_root_key(&head, "model", &format!("\"{}\"", safe_dm));
    } else {
        let cur_model = read_codex_root_value("model", "");
        if let Some(stripped) = cur_model.strip_suffix(":free") {
            if !stripped.trim().is_empty() {
                let safe_dm = stripped.trim().replace('\\', "\\\\").replace('"', "\\\"");
                head = set_toml_root_key(&head, "model", &format!("\"{}\"", safe_dm));
            }
        }
    }
    match write_codex_model_catalog(&harness_models, &display_name) {
        Ok(Some(cat_path)) => {
            let safe_cat = cat_path.replace('\\', "\\\\").replace('"', "\\\"");
            head = set_toml_root_key(&head, "model_catalog_json", &format!("\"{}\"", safe_cat));
        }
        _ => {
            head = remove_toml_root_key(&head, "model_catalog_json");
        }
    }

    let combined = if tail.trim().is_empty() {
        format!("{}\n", head.trim_end())
    } else {
        format!("{}\n\n{}", head.trim_end(), tail.trim_start_matches('\n'))
    };

    // Strip [model_providers.<codex_pid>] and any subtables (e.g. .auth)
    let hdr_pat = format!(
        r#"(?i)^\s*\[model_providers\.(?:"{}"|{})(\]|\.)"#,
        regex::escape(&codex_pid),
        regex::escape(&codex_pid)
    );
    let hdr_re = Regex::new(&hdr_pat).expect("hdr regex");
    let any_hdr_re = Regex::new(r"^\s*\[").expect("any hdr regex");

    let mut kept = Vec::new();
    let mut skipping = false;
    for ln in combined.lines() {
        if any_hdr_re.is_match(ln) {
            skipping = hdr_re.is_match(ln);
        }
        if !skipping {
            kept.push(ln);
        }
    }

    let body = kept.join("\n").trim_end().to_string();
    let safe_name = escape_toml_basic_str(&display_name);
    let safe_url = escape_toml_basic_str(&target_url);
    let safe_env = escape_toml_basic_str(&env_key_name);

    let mut extra_hdr_line = String::new();
    if !via_proxy && !entry.extra_headers.is_empty() {
        let pairs: Vec<String> = entry
            .extra_headers
            .iter()
            .filter(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty())
            .map(|(k, v)| {
                format!(
                    "\"{}\" = \"{}\"",
                    escape_toml_basic_str(k),
                    escape_toml_basic_str(v)
                )
            })
            .collect();
        if !pairs.is_empty() {
            extra_hdr_line = format!("http_headers = {{ {} }}\n", pairs.join(", "));
        }
    }

    let ws_line = if via_proxy {
        "supports_websockets = false\n"
    } else {
        ""
    };

    let new_block = format!(
        "[model_providers.{codex_pid}]\nname = \"{safe_name}\"\nbase_url = \"{safe_url}\"\nenv_key = \"{safe_env}\"\nwire_api = \"responses\"\n{ws_line}{extra_hdr_line}"
    );

    let clean = if body.is_empty() {
        format!("{}\n", new_block.trim())
    } else {
        format!("{}\n\n{}\n", body, new_block.trim())
    };

    // Validate TOML before atomic write
    let parsed: toml::Value = clean
        .parse()
        .map_err(|e| format!("Generated invalid TOML: {}", e))?;
    if let Some(mps) = parsed.get("model_providers").and_then(|v| v.as_table()) {
        for (k, v) in mps {
            if let Some(tbl) = v.as_table() {
                if tbl.contains_key("auth") && tbl.contains_key("env_key") {
                    return Err(format!(
                        "config.toml conflict in [model_providers.{}]: auth cannot be combined with env_key.",
                        k
                    ));
                }
            }
        }
    }

    crate::config::atomic_write_file(&path, clean.as_bytes())
        .map_err(|e| format!("write config.toml failed: {}", e))?;

    cfg.default_provider = pid.clone();
    let _ = save_config(cfg);

    let mode_label = if via_proxy {
        "Exo Proxy"
    } else {
        "Direct Relay"
    };
    trace_line(&format!(
        "WIRE_CODEX      | pid={:<11} | mode={:<12} | model={} | url={}",
        pid,
        mode_label,
        target_model.as_deref().unwrap_or("-"),
        target_url
    ));

    if restart_app {
        restart_codex_desktop_app();
    }

    let model_note = target_model
        .as_deref()
        .map(|m| {
            if harness_models.len() > 1 {
                format!(" · {} ({} models synced)", m, harness_models.len())
            } else {
                format!(" · model {}", m)
            }
        })
        .unwrap_or_default();
    let restart_note = if restart_app {
        " · restarting Codex"
    } else {
        ""
    };
    Ok(format!(
        "Activated {} in Codex via {}{}{}.",
        display_name, mode_label, model_note, restart_note
    ))
}

fn opencode_object<'a>(parent: &'a mut Value, key: &str) -> Result<&'a mut Value, String> {
    let value = parent
        .as_object_mut()
        .ok_or_else(|| "Expected an object in opencode.json".to_string())?
        .entry(key)
        .or_insert_with(|| json!({}));
    if !value.is_object() {
        return Err(format!("Expected an object for '{key}' in opencode.json"));
    }
    Ok(value)
}

// The listener can move to a new port without changing provider identity.
fn same_opencode_route(previous: &str, current: &str) -> bool {
    let (Ok(old), Ok(new)) = (reqwest::Url::parse(previous), reqwest::Url::parse(current)) else {
        return false;
    };
    let local =
        |url: &reqwest::Url| matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    old.scheme() == new.scheme()
        && (old.origin() == new.origin() || (local(&old) && local(&new)))
        && old.path().trim_end_matches('/') == new.path().trim_end_matches('/')
}

#[derive(Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
struct OpenCodeOverrides {
    package: Option<String>,
    npm: Option<String>,
    models: std::collections::HashMap<String, serde_json::Map<String, Value>>,
    legacy_models: std::collections::HashMap<String, serde_json::Map<String, Value>>,
}

fn opencode_overrides() -> Result<std::collections::HashMap<String, OpenCodeOverrides>, String> {
    let path = crate::config::data_dir().join("opencode-overrides.json");
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(e) => return Err(format!("Cannot read opencode-overrides.json: {e}")),
    };
    serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("Cannot parse opencode-overrides.json: {e}"))
}

fn merge_model_fields(
    model: &mut serde_json::Map<String, Value>,
    fields: &serde_json::Map<String, Value>,
) {
    for (key, value) in fields {
        match (model.get_mut(key), value) {
            (Some(Value::Object(existing)), Value::Object(patch)) => {
                merge_model_fields(existing, patch)
            }
            _ => {
                model.insert(key.clone(), value.clone());
            }
        }
    }
}

/// A model as OpenCode lists it, with the thinking levels to choose from there. One
/// that got its level in Exo has nothing to choose.
fn opencode_model(id: &str, v2: bool) -> Value {
    let mut entry = json!({ "name": model_label(id) });
    if crate::aggregation::thinking(id).is_some() || !crate::thinking::can_think(id) {
        return entry;
    }
    let levels = crate::thinking::COMMON;
    if v2 {
        entry["capabilities"] = json!({ "reasoning": { "supported": true, "effort": levels } });
    } else {
        entry["reasoning"] = json!(true);
        entry["variants"] = levels
            .iter()
            .map(|l| (l.to_string(), json!({ "reasoningEffort": l })))
            .collect();
    }
    entry
}

pub fn wire_opencode(
    cfg: &ProxyConfig,
    target_pid: Option<&str>,
    requested_model: Option<&str>,
    restart_app: bool,
    available_models: &[String],
) -> Result<String, String> {
    let Some((pid, entry, display_name)) = resolve_active_provider(cfg, target_pid) else {
        return Err("Add a provider with an API key first.".to_string());
    };
    reject_session_only(cfg, &pid, entry, "OpenCode")?;
    let display_name = connection_name(display_name, available_models);
    let harness_models =
        filter_harness_models("opencode", entry, available_models, requested_model);
    let target_model = harness_models
        .first()
        .cloned()
        .or_else(|| resolve_target_model(entry, requested_model));
    let local_url = format!("{}/p/{}/v1", base_local_url(), pid);
    let path = opencode_config_path();
    let mut data: Value = match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("Cannot parse opencode.json: {e}"))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(format!("Cannot read opencode.json: {e}")),
    };

    // Desktop resolves V2 first. Keep the V1 CLI route in sync where it already
    // exists or the file has no V2 providers, without adding it to V2-only files.
    let legacy = data.get("providers").is_none() || data["provider"].get("exoproxy").is_some();
    let all_overrides = opencode_overrides()?;
    let empty = OpenCodeOverrides::default();
    let overrides = all_overrides.get(&pid).unwrap_or(&empty);
    for (section, settings, package_key, default_package, adapter) in [
        (
            "providers",
            "settings",
            "package",
            if entry.protocol == "responses" {
                "@opencode/ai/providers/openai/responses"
            } else {
                "@opencode/ai/providers/openai-compatible"
            },
            overrides.package.as_deref(),
        ),
        (
            "provider",
            "options",
            "npm",
            "@ai-sdk/openai-compatible",
            overrides.npm.as_deref(),
        ),
    ] {
        if section == "provider" && !legacy {
            continue;
        }
        let providers = opencode_object(&mut data, section)?;
        let exo = opencode_object(providers, "exoproxy")?;
        let options = opencode_object(exo, settings)?;
        let same = options["baseURL"]
            .as_str()
            .is_some_and(|url| same_opencode_route(url, &local_url));
        options["baseURL"] = json!(local_url);
        options["apiKey"] = json!("exo-local-key");
        exo["name"] = json!(format!("Exo Switch ({display_name})"));
        let previous = exo[package_key].as_str().filter(|_| same);
        let package = [adapter, previous]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|s| !s.is_empty())
            .unwrap_or(default_package);
        exo[package_key] = json!(package);

        let catalog = opencode_object(exo, "models")?.as_object_mut().unwrap();
        let mut selected = serde_json::Map::new();
        for id in &harness_models {
            let qualified = crate::aggregation::parse(id);
            let (owner, slug) = qualified.unwrap_or((&pid, id));
            let overrides = all_overrides.get(owner).unwrap_or(&empty);
            let fields = if section == "providers" {
                &overrides.models
            } else {
                &overrides.legacy_models
            };
            let generated = || {
                opencode_model(id, section == "providers")
                    .as_object()
                    .unwrap()
                    .clone()
            };
            let mut model = match catalog.remove(id).filter(|_| same || qualified.is_some()) {
                Some(Value::Object(model)) if model.keys().any(|key| key != "name") => model,
                Some(Value::Object(old)) => {
                    let mut model = generated();
                    model.extend(old);
                    model
                }
                Some(_) => {
                    return Err(format!(
                        "Expected an object for model '{id}' in opencode.json"
                    ))
                }
                None => generated(),
            };
            if let Some(patch) = fields.get(id).or_else(|| fields.get(slug)) {
                merge_model_fields(&mut model, patch);
            }
            if !model
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
            {
                model.insert("name".into(), json!(model_label(id)));
            }
            selected.insert(id.clone(), Value::Object(model));
        }
        *catalog = selected;
    }
    if let Some(m) = &target_model {
        data["model"] = json!(format!("exoproxy/{m}"));
    } else if data["model"]
        .as_str()
        .is_some_and(|m| m.starts_with("exoproxy/"))
    {
        if let Some(root) = data.as_object_mut() {
            root.remove("model");
        }
    }

    let body = serde_json::to_string_pretty(&data).map_err(|e| e.to_string())?;
    crate::config::atomic_write_file(&path, format!("{}\n", body).as_bytes())
        .map_err(|e| format!("write opencode.json failed: {}", e))?;
    trace_line(&format!(
        "WIRE_OPENCODE   | pid={:<11} | model={} | url={}",
        pid,
        target_model.as_deref().unwrap_or("-"),
        local_url
    ));
    let restarted = if restart_app {
        restart_harness_desktop_app("opencode")
    } else {
        false
    };
    let model_note = target_model
        .as_deref()
        .map(|m| {
            if harness_models.len() > 1 {
                format!(" · {} ({} models synced)", m, harness_models.len())
            } else {
                format!(" · model {}", m)
            }
        })
        .unwrap_or_default();
    let restart_note = if restarted {
        " Desktop restart requested."
    } else {
        ""
    };
    Ok(format!(
        "Wired OpenCode to {}{}.{} If Desktop still shows the old route, run /reload or fully quit and reopen OpenCode Desktop.",
        display_name, model_note, restart_note
    ))
}

pub fn wire_cli_env(
    cfg: &ProxyConfig,
    target_pid: Option<&str>,
    requested_model: Option<&str>,
    available_models: &[String],
) -> Result<String, String> {
    let Some((pid, entry, display_name)) = resolve_active_provider(cfg, target_pid) else {
        return Err("Add a provider with an API key first.".to_string());
    };
    reject_session_only(cfg, &pid, entry, "CLI Environment")?;
    let display_name = connection_name(display_name, available_models);
    let harness_models = filter_harness_models("cli", entry, available_models, requested_model);
    let target_model = harness_models
        .first()
        .cloned()
        .or_else(|| resolve_target_model(entry, requested_model));
    let local_url = format!("{}/p/{}/v1", base_local_url(), pid);
    set_user_env_var("OPENAI_BASE_URL", &local_url);
    set_user_env_var("OPENAI_API_KEY", "exo-local-key");
    set_user_env_var("EXO_PROXY_KEY", "exo-local-key");
    if let Some(ref m) = target_model {
        set_user_env_var("OPENAI_MODEL", m);
    }
    trace_line(&format!(
        "WIRE_CLI_ENV    | pid={:<11} | model={} | url={}",
        pid,
        target_model.as_deref().unwrap_or("-"),
        local_url
    ));
    let model_note = target_model
        .as_deref()
        .map(|m| format!(" · OPENAI_MODEL={}", m))
        .unwrap_or_default();
    Ok(format!(
        "Set CLI env for {} ({}){}.",
        display_name, local_url, model_note
    ))
}

pub fn restart_codex_desktop_app() {
    if crate::config::sandboxed() {
        return;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        let ps_cmd = r#"
$exePath = $null
$pidsToKill = New-Object System.Collections.Generic.HashSet[int]

# Find EVERY process belonging to OpenAI.Codex (UI, renderer, app-server, computer-use, regardless of .exe name)
$cimProcs = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | Where-Object {
  ($_.ExecutablePath -and ($_.ExecutablePath -match '(?i)OpenAI\.Codex')) -or
  ($_.Name -and ($_.Name -match '^(?i)codex'))
})
foreach ($cp in $cimProcs) {
  [void]$pidsToKill.Add([int]$cp.ProcessId)
  if (-not $exePath -and $cp.ExecutablePath) { $exePath = $cp.ExecutablePath }
}
$gpProcs = @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.ProcessName -match '^(?i)codex' })
foreach ($proc in $gpProcs) {
  [void]$pidsToKill.Add([int]$proc.Id)
  if (-not $exePath) {
    try {
      if ($proc.Path) { $exePath = $proc.Path }
      elseif ($proc.MainModule.FileName) { $exePath = $proc.MainModule.FileName }
    } catch {}
  }
}

if ($pidsToKill.Count -gt 0) {
  foreach ($pidNum in $pidsToKill) {
    try { & taskkill.exe /F /T /PID $pidNum 2>$null | Out-Null } catch {}
    try { Stop-Process -Id $pidNum -Force -ErrorAction SilentlyContinue } catch {}
  }
  # Wait until every Codex UI & background process has completely exited
  for ($i = 0; $i -lt 30; $i++) {
    Start-Sleep -Milliseconds 200
    $still = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | Where-Object {
      ($_.ExecutablePath -and ($_.ExecutablePath -match '(?i)OpenAI\.Codex')) -or
      ($_.Name -and ($_.Name -match '^(?i)codex'))
    })
    if ($still.Count -eq 0) { break }
    foreach ($sp in $still) {
      try { Stop-Process -Id ([int]$sp.ProcessId) -Force -ErrorAction SilentlyContinue } catch {}
    }
  }
  Start-Sleep -Milliseconds 800
}

$launched = $false
$isWindowsApps = ($exePath -and ($exePath -match '(?i)\\WindowsApps\\'))

# 1. MSIX / Store App: resolve exact registered AppUserModelId via Get-AppxPackage + Get-StartApps / Get-AppxPackageManifest
if ($isWindowsApps -or -not $exePath) {
  $pkg = Get-AppxPackage -Name '*Codex*' -ErrorAction SilentlyContinue | Select-Object -First 1
  if ($pkg -and $pkg.PackageFamilyName) {
    $aumid = $null
    $sa = Get-StartApps -ErrorAction SilentlyContinue | Where-Object {
      $_.AppID -like ($pkg.PackageFamilyName + '!*')
    } | Select-Object -First 1
    if ($sa -and $sa.AppID) {
      $aumid = $sa.AppID
    }
    if (-not $aumid) {
      try {
        $man = Get-AppxPackageManifest -Package $pkg -ErrorAction SilentlyContinue
        $appNode = $man.Package.Applications.Application | Select-Object -First 1
        if ($appNode -and $appNode.Id) {
          $aumid = $pkg.PackageFamilyName + '!' + $appNode.Id
        }
      } catch {}
    }
    if ($aumid) {
      Start-Process -FilePath ('shell:AppsFolder\' + $aumid) -ErrorAction SilentlyContinue
      $launched = $true
    }
  }
  if (-not $launched) {
    $sa2 = Get-StartApps -ErrorAction SilentlyContinue | Where-Object {
      $_.AppID -match '(?i)OpenAI\.Codex' -and $_.AppID -like '*!*'
    } | Select-Object -First 1
    if ($sa2 -and $sa2.AppID) {
      Start-Process -FilePath ('shell:AppsFolder\' + $sa2.AppID) -ErrorAction SilentlyContinue
      $launched = $true
    }
  }
}

# 2. Standalone non-WindowsApps desktop .exe
if (-not $launched -and $exePath -and -not $isWindowsApps -and (Test-Path -LiteralPath $exePath)) {
  Start-Process -FilePath $exePath -WorkingDirectory (Split-Path -Parent $exePath) -ErrorAction SilentlyContinue
  $launched = $true
}

# 3. Last-resort Start Menu / Desktop shortcut fallback (only if TargetPath actually exists)
if (-not $launched) {
  try {
    $wsh = New-Object -ComObject WScript.Shell
    $dirs = @(
      "$env:APPDATA\Microsoft\Windows\Start Menu\Programs",
      "$env:ProgramData\Microsoft\Windows\Start Menu\Programs",
      "$env:USERPROFILE\Desktop",
      "$env:PUBLIC\Desktop"
    ) | Where-Object { Test-Path -LiteralPath $_ }
    $lnks = Get-ChildItem -Path $dirs -Recurse -Filter '*Codex*.lnk' -ErrorAction SilentlyContinue
    foreach ($lnk in $lnks) {
      $target = $wsh.CreateShortcut($lnk.FullName).TargetPath
      if ($target -and (Test-Path -LiteralPath $target)) {
        Start-Process -FilePath $lnk.FullName -ErrorAction SilentlyContinue
        $launched = $true
        break
      }
    }
  } catch {}
}
"#;
        let _ = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", ps_cmd])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = linux_restart_desktop_app("codex");
    }
}

/// Safely restarts (or launches) a desktop GUI harness (Claude Desktop, OpenCode Desktop,
/// or DeepSeek Harness Desktop) without ever touching terminal/CLI processes.
/// Returns true if a desktop launch/restart was dispatched for this harness kind.
pub fn restart_harness_desktop_app(kind: &str) -> bool {
    if crate::config::sandboxed() {
        return false;
    }
    if kind.eq_ignore_ascii_case("codex") {
        restart_codex_desktop_app();
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        let kind_low = kind.to_lowercase();
        let (proc_rx, path_rx, pkg_glob, lnk_glob, fallback_exe) = match kind_low.as_str() {
            "claude" => (
                r"^(?i)claude$",
                r"(?i)(\\WindowsApps\\|AnthropicClaude|\\Programs\\Claude\\|\\Claude\\app-)",
                "*Claude*",
                "*Claude*.lnk",
                r"$env:LOCALAPPDATA\AnthropicClaude\claude.exe",
            ),
            "opencode" => (
                r"^(?i)opencode(\s*desktop)?$",
                r"(?i)(\\WindowsApps\\|\\Programs\\OpenCode\\|\\OpenCode\\)",
                "*OpenCode*",
                "*OpenCode*.lnk",
                r"$env:LOCALAPPDATA\Programs\OpenCode\OpenCode.exe",
            ),
            "deepseek" => (
                r"^(?i)(deepseek([\s_-]*(harness|desktop)){0,2}|dsh[\s_-]*desktop)$",
                r"(?i)(\\WindowsApps\\|DeepSeek|dsh[\s_-]*desktop)",
                "*DeepSeek*",
                "*DeepSeek*.lnk",
                r"$env:LOCALAPPDATA\Programs\DeepSeek Harness\DeepSeek Harness.exe",
            ),
            _ => return false,
        };
        let ps_cmd = format!(
            r#"
$cacheDir = Join-Path $env:USERPROFILE 'ExoProxy'
$cacheFile = Join-Path $cacheDir 'harness_exe_{kind_low}.txt'
$all = @(Get-Process -ErrorAction SilentlyContinue | Where-Object {{ $_.ProcessName -match '{proc_rx}' }})
$exePath = $null
$guiProcs = @()
foreach ($proc in $all) {{
  $fn = $null
  try {{
    if ($proc.Path) {{ $fn = $proc.Path }}
    elseif ($proc.MainModule.FileName) {{ $fn = $proc.MainModule.FileName }}
  }} catch {{}}
  $isGui = ($proc.MainWindowHandle -ne 0) -or ($fn -and ($fn -match '{path_rx}'))
  if ($isGui) {{
    $guiProcs += $proc
    if (-not $exePath -and $fn) {{ $exePath = $fn }}
  }}
}}
if ($guiProcs.Count -gt 0 -and -not $exePath) {{
  foreach ($proc in $all) {{
    try {{
      if ($proc.Path) {{ $exePath = $proc.Path; break }}
      elseif ($proc.MainModule.FileName) {{ $exePath = $proc.MainModule.FileName; break }}
    }} catch {{}}
  }}
}}
if ($exePath -and ($exePath -notmatch '(?i)\\WindowsApps\\') -and (Test-Path -LiteralPath $exePath)) {{
  try {{
    if (-not (Test-Path -LiteralPath $cacheDir)) {{ New-Item -ItemType Directory -Path $cacheDir -Force | Out-Null }}
    Set-Content -LiteralPath $cacheFile -Value $exePath -Encoding UTF8 -Force
  }} catch {{}}
}}
if ($guiProcs.Count -gt 0) {{
  foreach ($proc in $all) {{
    try {{ Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }} catch {{}}
  }}
  for ($i = 0; $i -lt 20; $i++) {{
    Start-Sleep -Milliseconds 200
    if (-not (Get-Process -ErrorAction SilentlyContinue | Where-Object {{ $_.ProcessName -match '{proc_rx}' }})) {{ break }}
  }}
  Start-Sleep -Milliseconds 400
}}

$launched = $false
$isWindowsApps = ($exePath -and ($exePath -match '(?i)\\WindowsApps\\'))

# 1. Standalone non-WindowsApps .exe from running process
if ($exePath -and -not $isWindowsApps -and (Test-Path -LiteralPath $exePath)) {{
  Start-Process -FilePath $exePath -WorkingDirectory (Split-Path -Parent $exePath) -ErrorAction SilentlyContinue
  $launched = $true
}}

# 2. Cached .exe path from a previous run (handles custom install folders like D:\...)
if (-not $launched -and (Test-Path -LiteralPath $cacheFile)) {{
  try {{
    $saved = (Get-Content -LiteralPath $cacheFile -Raw -ErrorAction SilentlyContinue).Trim()
    if ($saved -and (Test-Path -LiteralPath $saved)) {{
      Start-Process -FilePath $saved -WorkingDirectory (Split-Path -Parent $saved) -ErrorAction SilentlyContinue
      $launched = $true
    }}
  }} catch {{}}
}}

# 3. MSIX / Store App via Get-AppxPackage + exact registered AUMID
if (-not $launched) {{
  $pkg = Get-AppxPackage -Name '{pkg_glob}' -ErrorAction SilentlyContinue | Select-Object -First 1
  if ($pkg -and $pkg.PackageFamilyName) {{
    $aumid = $null
    $sa = Get-StartApps -ErrorAction SilentlyContinue | Where-Object {{
      $_.AppID -like ($pkg.PackageFamilyName + '!*')
    }} | Select-Object -First 1
    if ($sa -and $sa.AppID) {{ $aumid = $sa.AppID }}
    if (-not $aumid) {{
      try {{
        $man = Get-AppxPackageManifest -Package $pkg -ErrorAction SilentlyContinue
        $appNode = $man.Package.Applications.Application | Select-Object -First 1
        if ($appNode -and $appNode.Id) {{ $aumid = $pkg.PackageFamilyName + '!' + $appNode.Id }}
      }} catch {{}}
    }}
    if ($aumid) {{
      Start-Process -FilePath ('shell:AppsFolder\' + $aumid) -ErrorAction SilentlyContinue
      $launched = $true
    }}
  }}
}}

# 4. Validated Start Menu or Desktop shortcut (.lnk with existing TargetPath)
if (-not $launched) {{
  try {{
    $wsh = New-Object -ComObject WScript.Shell
    $dirs = @(
      "$env:APPDATA\Microsoft\Windows\Start Menu\Programs",
      "$env:ProgramData\Microsoft\Windows\Start Menu\Programs",
      "$env:USERPROFILE\Desktop",
      "$env:PUBLIC\Desktop"
    ) | Where-Object {{ Test-Path -LiteralPath $_ }}
    $lnks = Get-ChildItem -Path $dirs -Recurse -Filter '{lnk_glob}' -ErrorAction SilentlyContinue
    foreach ($lnk in $lnks) {{
      $target = $wsh.CreateShortcut($lnk.FullName).TargetPath
      if ($target -and (Test-Path -LiteralPath $target)) {{
        try {{
          if (-not (Test-Path -LiteralPath $cacheDir)) {{ New-Item -ItemType Directory -Path $cacheDir -Force | Out-Null }}
          Set-Content -LiteralPath $cacheFile -Value $target -Encoding UTF8 -Force
        }} catch {{}}
        Start-Process -FilePath $target -WorkingDirectory (Split-Path -Parent $target) -ErrorAction SilentlyContinue
        $launched = $true
        break
      }}
    }}
  }} catch {{}}
}}

# 5. Default known install path fallback
if (-not $launched) {{
  $defExe = "{fallback_exe}"
  if ($defExe -and (Test-Path -LiteralPath $defExe)) {{
    Start-Process -FilePath $defExe -WorkingDirectory (Split-Path -Parent $defExe) -ErrorAction SilentlyContinue
    $launched = $true
  }}
}}
"#,
            kind_low = kind_low,
            proc_rx = proc_rx,
            path_rx = path_rx,
            pkg_glob = pkg_glob,
            lnk_glob = lnk_glob,
            fallback_exe = fallback_exe,
        );
        let _ = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps_cmd])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
        true
    }
    #[cfg(target_os = "linux")]
    {
        linux_restart_desktop_app(kind)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = kind;
        false
    }
}

#[cfg(target_os = "linux")]
fn linux_desktop_uid(status: &str) -> Option<u32> {
    // /proc/<pid>/status lists real, effective, saved and filesystem UIDs.
    // Skip processes running with a different effective identity.
    let line = status.lines().find_map(|line| line.strip_prefix("Uid:"))?;
    let mut ids = line.split_whitespace();
    let real = ids.next()?.parse::<u32>().ok()?;
    let effective = ids.next()?.parse::<u32>().ok()?;
    (real == effective).then_some(real)
}

#[cfg(target_os = "linux")]
fn linux_process_uid(dir: &Path) -> Option<u32> {
    linux_desktop_uid(&fs::read_to_string(dir.join("status")).ok()?)
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn desktop_restart_checks_process_ownership() {
    let owner = linux_desktop_uid("Name:\tapp\nUid:\t1000\t1000\t1000\t1000\nGid:\t100\n");
    assert_eq!(owner, Some(1000));
    assert_ne!(linux_desktop_uid("Uid: 1001 1001 1001 1001"), owner);
    for status in [
        "",
        "Gid: 1000 1000",
        "Uid: 1000",
        "Uid: abc 1000",
        "Uid: 1000 0 0 0",
    ] {
        assert_eq!(linux_desktop_uid(status), None);
    }
    assert_eq!(linux_process_uid(Path::new("/proc/no-such-process")), None);
}

#[cfg(target_os = "linux")]
fn linux_system_app_dirs(data_dirs: Option<&std::ffi::OsStr>) -> Vec<PathBuf> {
    let defaults = "/usr/local/share:/usr/share:/var/lib/flatpak/exports/share";
    let dirs = data_dirs
        .filter(|s| !s.is_empty())
        .unwrap_or(defaults.as_ref());
    std::env::split_paths(dirs)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("applications"))
        .collect()
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn desktop_lookup_uses_defaults_for_empty_xdg_data_dirs() {
    let defaults = linux_system_app_dirs(None);
    assert!(defaults.contains(&PathBuf::from("/usr/share/applications")));
    assert_eq!(linux_system_app_dirs(Some("".as_ref())), defaults);
    assert_eq!(
        linux_system_app_dirs(Some("relative::/custom/share".as_ref())),
        [PathBuf::from("/custom/share/applications")]
    );
}

#[cfg(target_os = "linux")]
fn linux_launch_desktop_entry(launcher: &Path, dirs: &[PathBuf], names: &[String]) -> bool {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let filename = entry.file_name();
            let low = filename.to_string_lossy().to_ascii_lowercase();
            if !low.ends_with(".desktop") || !names.iter().any(|name| low.contains(name)) {
                continue;
            }
            // gtk-launch exits after dispatch and can reject a stale desktop entry.
            if Command::new(launcher)
                .arg(filename)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .process_group(0)
                .status()
                .is_ok_and(|status| status.success())
            {
                return true;
            }
        }
    }
    false
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn desktop_launch_continues_after_rejected_entry() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!("exo-launch-{}", uuid::Uuid::new_v4()));
    let dirs = [root.join("first"), root.join("second")];
    for dir in &dirs {
        fs::create_dir_all(dir).unwrap();
    }
    let launcher = root.join("gtk-launch");
    fs::write(&launcher, "#!/bin/sh\n[ \"$1\" = app-working.desktop ]\n").unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(dirs[0].join("app-stale.desktop"), "").unwrap();
    fs::write(dirs[1].join("app-working.desktop"), "").unwrap();
    let names = [String::from("app-")];
    assert!(!linux_launch_desktop_entry(&launcher, &dirs[..1], &names));
    assert!(linux_launch_desktop_entry(&launcher, &dirs, &names));
    fs::remove_dir_all(root).unwrap();
}

#[cfg(target_os = "linux")]
fn linux_restart_desktop_app(kind: &str) -> bool {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    let kind_low = kind.to_ascii_lowercase();
    let (comm_patterns, desktop_names, fallback_bins): (&[&str], &[&str], &[&str]) =
        match kind_low.as_str() {
            "codex" => (
                &["codex-desktop", "openai-codex", "codex"],
                &["codex", "openai-codex", "com.openai.codex"],
                &["codex-desktop", "openai-codex"],
            ),
            "claude" => (
                &["claude-desktop", "claude"],
                &["claude-desktop", "claude", "anthropic-claude"],
                &["claude-desktop"],
            ),
            "opencode" => (
                &["opencode-desktop", "opencode"],
                &["opencode", "opencode-desktop"],
                &["opencode-desktop"],
            ),
            "deepseek" => (
                &[
                    "deepseek-harness",
                    "deepseek-desktop",
                    "dsh-desktop",
                    "deepseek",
                ],
                &["deepseek-harness", "deepseek-desktop", "dsh-desktop"],
                &["deepseek-harness", "dsh-desktop"],
            ),
            _ => return false,
        };

    // Never attempt GUI relaunch in a headless non-graphical session.
    if !std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
        && !std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
    {
        return false;
    }

    let kind_owned = kind_low.clone();
    let comms: Vec<String> = comm_patterns.iter().map(|s| s.to_string()).collect();
    let desktops: Vec<String> = desktop_names.iter().map(|s| s.to_string()).collect();
    let fallbacks: Vec<String> = fallback_bins.iter().map(|s| s.to_string()).collect();

    std::thread::spawn(move || {
        let self_pid = std::process::id();
        let self_uid = linux_process_uid(Path::new("/proc/self"));
        let owned = |pid: u32| {
            self_uid.is_some_and(|uid| {
                linux_process_uid(Path::new(&format!("/proc/{pid}"))) == Some(uid)
            })
        };
        let mut pids: Vec<u32> = Vec::new();
        let mut discovered_exe: Option<PathBuf> = None;
        let mut discovered_appimage: Option<PathBuf> = None;

        if let Ok(entries) = fs::read_dir("/proc") {
            for entry in entries.flatten() {
                let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
                    continue;
                };
                if pid == self_pid {
                    continue;
                }
                let proc_dir = entry.path();
                if !owned(pid) {
                    continue;
                }
                let comm = fs::read_to_string(proc_dir.join("comm"))
                    .unwrap_or_default()
                    .trim()
                    .to_ascii_lowercase();
                let exe = fs::read_link(proc_dir.join("exe")).ok();
                let exe_str = exe
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default();
                let cmdline_raw = fs::read(proc_dir.join("cmdline")).unwrap_or_default();
                let cmdline_lower = String::from_utf8_lossy(&cmdline_raw).to_ascii_lowercase();

                let is_electron_host = exe_str.contains("electron")
                    || cmdline_lower.contains("--type=renderer")
                    || cmdline_lower.contains("--type=gpu-process")
                    || cmdline_lower.contains("--ozone-platform");
                let name_matches = comms.iter().any(|pat| {
                    comm == *pat
                        || exe_str.ends_with(&format!("/{pat}"))
                        || (is_electron_host && cmdline_lower.contains(pat.as_str()))
                });
                if !name_matches {
                    continue;
                }
                // Guard: only match explicit GUI/Electron/AppImage/Flatpak desktop apps,
                // never piped/non-interactive CLI or subagent processes.
                let is_gui = is_electron_host
                    || exe_str.contains("appimage")
                    || exe_str.contains("desktop")
                    || exe_str.contains("harness")
                    || exe_str.contains("/opt/")
                    || exe_str.contains("/app/");
                if !is_gui {
                    continue;
                }
                pids.push(pid);
                if discovered_appimage.is_none() {
                    if let Ok(env_raw) = fs::read(proc_dir.join("environ")) {
                        for kv in env_raw.split(|b| *b == 0) {
                            if let Some(val) = kv.strip_prefix(b"APPIMAGE=") {
                                let p = PathBuf::from(String::from_utf8_lossy(val).into_owned());
                                if p.exists() {
                                    discovered_appimage = Some(p);
                                    break;
                                }
                            }
                        }
                    }
                }
                if discovered_exe.is_none() {
                    if let Some(ref p) = exe {
                        if p.exists() && !p.to_string_lossy().contains(" (deleted)") {
                            discovered_exe = Some(p.clone());
                        }
                    }
                }
            }
        }

        let cache_file = crate::config::data_dir().join(format!("harness_exe_{kind_owned}.txt"));
        let best_exec = discovered_appimage.or(discovered_exe);
        if let Some(ref p) = best_exec {
            let _ = crate::config::atomic_write_file(&cache_file, p.to_string_lossy().as_bytes());
        }

        if !pids.is_empty() {
            for &pid in &pids {
                if !owned(pid) {
                    continue;
                }
                let _ = Command::new("kill")
                    .args(["-TERM", &pid.to_string()])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            for _ in 0..20 {
                std::thread::sleep(std::time::Duration::from_millis(175));
                if !pids.iter().copied().any(owned) {
                    break;
                }
            }
            for &pid in &pids {
                if owned(pid) {
                    let _ = Command::new("kill")
                        .args(["-KILL", &pid.to_string()])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(350));
        }

        let spawn_detached = |program: &Path| -> bool {
            let mut cmd = Command::new(program);
            cmd.stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .process_group(0);
            if let Some(dir) = program.parent() {
                if dir.is_dir() {
                    cmd.current_dir(dir);
                }
            }
            if let Ok(mut child) = cmd.spawn() {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                true
            } else {
                false
            }
        };

        // 1. Relaunch captured AppImage/binary from running process
        if let Some(ref p) = best_exec {
            if p.exists() && spawn_detached(p) {
                return;
            }
        }
        // 2. Cached path from a previous run
        if let Ok(saved) = fs::read_to_string(&cache_file) {
            let p = PathBuf::from(saved.trim());
            if p.exists() && spawn_detached(&p) {
                return;
            }
        }
        // 3. Installed desktop entry via gtk-launch (respecting XDG_DATA_HOME / XDG_DATA_DIRS)
        let home = crate::config::home_dir();
        let data_home = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".local/share"));
        let mut app_dirs = vec![
            data_home.join("applications"),
            home.join(".local/share/flatpak/exports/share/applications"),
        ];
        let data_dirs = std::env::var_os("XDG_DATA_DIRS");
        app_dirs.extend(linux_system_app_dirs(data_dirs.as_deref()));
        if linux_launch_desktop_entry(Path::new("gtk-launch"), &app_dirs, &desktops) {
            return;
        }
        // 4. Fallback binary on PATH
        for bin in fallbacks {
            if spawn_detached(Path::new(&bin)) {
                return;
            }
        }
    });
    true
}

// ---------------------------------------------------------------------------
// Live Codex Sync Watcher (mtime+size cache + Codex request isolation)
// ---------------------------------------------------------------------------
#[derive(Default)]
pub struct CodexSyncWatcher {
    sig: Option<(u128, u64)>,
    mp: String,
    mp_url: String,
    rev: u64,
    last_wire_pid: Option<String>,
    last_cfg_rev: Option<u64>,
    sticky_pid: Option<String>,
}

impl CodexSyncWatcher {
    pub fn invalidate(&mut self) {
        self.sig = None;
    }

    pub fn read_codex_provider(&mut self, cfg: &ProxyConfig) -> (Option<String>, u64) {
        let path = codex_config_path();
        let Ok(meta) = fs::metadata(&path) else {
            return (None, self.rev);
        };
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let sig = (mtime_ns, meta.len());

        if self.sig != Some(sig) {
            let mut mp = String::new();
            let mut mp_url = String::new();
            if let Ok(raw) = fs::read_to_string(&path) {
                let clean = raw.trim_start_matches('\u{feff}');
                if let Ok(parsed) = clean.parse::<toml::Value>() {
                    if let Some(m) = parsed.get("model_provider").and_then(|v| v.as_str()) {
                        mp = m.trim().to_string();
                    }
                    if !mp.is_empty() {
                        if let Some(u) = parsed
                            .get("model_providers")
                            .and_then(|t| t.get(&mp))
                            .and_then(|t| t.get("base_url"))
                            .and_then(|v| v.as_str())
                        {
                            mp_url = u.trim().to_string();
                        }
                    }
                }
            }
            self.sig = Some(sig);
            self.mp = mp;
            self.mp_url = mp_url;
            self.rev += 1;
        }

        if self.mp.is_empty() && self.mp_url.is_empty() {
            return (None, self.rev);
        }
        (
            match_provider_id(cfg, Some(&self.mp), &self.mp_url),
            self.rev,
        )
    }

    pub fn sync_codex_provider(
        &mut self,
        headers: &HeaderMap,
        cfg: &ProxyConfig,
        explicit_pid: Option<&str>,
    ) -> (Option<String>, Option<String>) {
        let (codex_pid, cfg_rev) = self.read_codex_provider(cfg);
        let norm_explicit = explicit_pid.and_then(|p| match_provider_id(cfg, Some(p), ""));
        let is_codex = is_codex_request(headers);

        let mut chosen = norm_explicit.clone();
        if explicit_pid.is_none() {
            if codex_pid.is_some() {
                chosen = codex_pid.clone();
            }
        } else if is_codex {
            let cfg_changed = self.last_cfg_rev != Some(cfg_rev);
            let wire_changed = self.last_wire_pid.is_some()
                && norm_explicit.is_some()
                && self.last_wire_pid != norm_explicit;

            if let Some(ref cpid) = codex_pid {
                if norm_explicit.as_deref() == Some(cpid.as_str()) {
                    chosen = Some(cpid.clone());
                } else if cfg_changed {
                    trace_line(&format!(
                        "CODEX_SYNC      | route=/p/{}/v1 -> {} (config.toml changed)",
                        explicit_pid.unwrap_or(""),
                        cpid
                    ));
                    chosen = Some(cpid.clone());
                } else if wire_changed {
                    trace_line(&format!(
                        "CODEX_WIRE      | route=/p/{}/v1 (active wire switch)",
                        explicit_pid.unwrap_or("")
                    ));
                    chosen = norm_explicit.clone();
                } else if self.sticky_pid.as_deref() == Some(cpid.as_str()) {
                    chosen = Some(cpid.clone());
                } else {
                    chosen = norm_explicit.clone().or_else(|| Some(cpid.clone()));
                }
            } else if norm_explicit.is_none() {
                chosen = explicit_pid.map(|s| s.to_string());
            }

            self.last_wire_pid = norm_explicit;
            self.last_cfg_rev = Some(cfg_rev);
            self.sticky_pid = chosen.clone();
        } else if norm_explicit.is_none() && codex_pid.is_some() {
            chosen = codex_pid.clone();
        }

        let sync_target = if is_codex && chosen.is_some() {
            chosen.clone()
        } else {
            codex_pid
        };

        let resolved = chosen.or_else(|| explicit_pid.map(|s| s.to_string()));
        (resolved, sync_target)
    }
}

pub fn is_codex_request(headers: &HeaderMap) -> bool {
    let ua = headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();
    let orig = headers
        .get("originator")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();
    if ua.contains("codex") || orig.contains("codex") {
        return true;
    }
    headers
        .keys()
        .any(|k| k.as_str().to_lowercase().starts_with("x-codex-"))
}

pub fn match_provider_id(
    cfg: &ProxyConfig,
    raw_pid: Option<&str>,
    raw_url: &str,
) -> Option<String> {
    if cfg.providers.is_empty() {
        return None;
    }
    let usable = |pid_k: &str| -> bool {
        cfg.providers
            .get(pid_k)
            .map(|e| {
                !e.base_url.trim().is_empty()
                    && (!e.keys.is_empty() || cfg.sessions.slots(pid_k, e).is_some())
            })
            .unwrap_or(false)
    };

    // When Codex uses the fixed "custom" (or "exoproxy") model_provider ID, resolve the actual
    // routed provider from raw_url (/p/<pid>/v1 or upstream host) first.
    let is_fixed_slot = raw_pid
        .map(|s| {
            let l = s.trim().to_ascii_lowercase();
            l == "custom" || l == "exoproxy"
        })
        .unwrap_or(false);

    if !is_fixed_slot {
        if let Some(cand) = raw_pid.map(|s| s.trim()).filter(|s| !s.is_empty()) {
            if cfg.providers.contains_key(cand) && usable(cand) {
                return Some(cand.to_string());
            }
            let low = cand.to_lowercase();
            let slug: String = low.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
            for (k, e) in &cfg.providers {
                if !usable(k) {
                    continue;
                }
                let name_low = e.name.trim().to_lowercase();
                if k.to_lowercase() == low || name_low == low {
                    return Some(k.clone());
                }
                let k_slug: String = k
                    .to_lowercase()
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .collect();
                let n_slug: String = name_low
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .collect();
                if !slug.is_empty() && (k_slug == slug || n_slug == slug) {
                    return Some(k.clone());
                }
            }
        }
    }

    let u = raw_url.trim();
    if !u.is_empty() {
        static ROUTE_RE: OnceLock<Regex> = OnceLock::new();
        let re = ROUTE_RE.get_or_init(|| Regex::new(r"(?i)/p/([^/]+)/v1\b").unwrap());
        if let Some(caps) = re.captures(u) {
            if let Some(m) = caps.get(1) {
                if let Some(hit) = match_provider_id(cfg, Some(m.as_str()), "") {
                    return Some(hit);
                }
            }
        }
        let host = extract_host(u);
        if !host.is_empty() && host != "127.0.0.1" && host != "localhost" && host != "::1" {
            for (k, e) in &cfg.providers {
                if !usable(k) {
                    continue;
                }
                if extract_host(&e.base_url) == host {
                    return Some(k.clone());
                }
            }
        }
    }
    None
}

pub fn restore_codex_backup() -> Result<String, String> {
    let backup = codex_backup_path();
    if !backup.exists() {
        return Err("No Codex backup found yet (a backup is created automatically the first time you wire Codex).".to_string());
    }
    let path = codex_config_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let bytes = fs::read(&backup).map_err(|e| format!("read backup failed: {}", e))?;
    crate::config::atomic_write_file(&path, &bytes)
        .map_err(|e| format!("restore config.toml failed: {}", e))?;
    trace_line("RESTORE_CODEX   | restored original ~/.codex/config.toml from backup");
    Ok("Restored original ~/.codex/config.toml from backup.".to_string())
}

pub fn wire_claude_code(
    cfg: &ProxyConfig,
    target_pid: Option<&str>,
    requested_model: Option<&str>,
    restart_app: bool,
    available_models: &[String],
) -> Result<String, String> {
    let Some((pid, entry, display_name)) = resolve_active_provider(cfg, target_pid) else {
        return Err("Add a provider with an API key first.".to_string());
    };
    reject_session_only(cfg, &pid, entry, "Claude Code")?;
    let display_name = connection_name(display_name, available_models);
    let picked_models = filter_harness_models("claude", entry, available_models, requested_model);
    let combined = picked_models.iter().any(|m| is_qualified(m));
    let harness_models: Vec<String> = picked_models.iter().map(|m| for_claude_code(m)).collect();
    let target_model = harness_models
        .first()
        .cloned()
        .or_else(|| resolve_target_model(entry, requested_model));
    let local_url = format!("{}/p/{}", base_local_url(), pid);
    let path = claude_settings_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create .claude dir failed: {}", e))?;
    }
    let mut data: Value = if path.exists() {
        fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(s.trim_start_matches('\u{feff}')).ok())
            .unwrap_or_else(|| json!({}))
    } else {
        json!({})
    };
    if !data.is_object() {
        data = json!({});
    }
    let pick_alias = |needle: &str| -> Option<String> {
        harness_models
            .iter()
            .find(|m| m.to_lowercase().contains(needle))
            .cloned()
            .or_else(|| target_model.clone())
    };
    let sonnet_m = pick_alias("sonnet");
    let opus_m = pick_alias("opus");
    let haiku_m = pick_alias("haiku");
    {
        let env_obj = data
            .as_object_mut()
            .unwrap()
            .entry("env")
            .or_insert_with(|| json!({}));
        if !env_obj.is_object() {
            *env_obj = json!({});
        }
        let map = env_obj.as_object_mut().unwrap();
        // Claude Code asks Exo for the combined list at startup when this is on.
        let was_combined = map
            .get("ANTHROPIC_MODEL")
            .and_then(Value::as_str)
            .is_some_and(is_qualified);
        if combined {
            map.insert(CLAUDE_MODEL_DISCOVERY.into(), json!("1"));
        } else if was_combined {
            map.shift_remove(CLAUDE_MODEL_DISCOVERY);
        }
        map.insert("ANTHROPIC_BASE_URL".into(), json!(local_url));
        map.insert("ANTHROPIC_AUTH_TOKEN".into(), json!("exo-local-key"));
        if let Some(ref m) = target_model {
            map.insert("ANTHROPIC_MODEL".into(), json!(m));
            map.insert("ANTHROPIC_DEFAULT_MODEL".into(), json!(m));
        }
        if let Some(ref m) = sonnet_m {
            map.insert("ANTHROPIC_DEFAULT_SONNET_MODEL".into(), json!(m));
        }
        if let Some(ref m) = opus_m {
            map.insert("ANTHROPIC_DEFAULT_OPUS_MODEL".into(), json!(m));
        }
        if let Some(ref m) = haiku_m {
            map.insert("ANTHROPIC_DEFAULT_HAIKU_MODEL".into(), json!(m));
        }
    }
    if let Some(ref m) = target_model {
        data.as_object_mut()
            .unwrap()
            .insert("model".into(), json!(m));
    }
    if !harness_models.is_empty() {
        data.as_object_mut()
            .unwrap()
            .insert("availableModels".into(), json!(harness_models));
    }

    let body = serde_json::to_string_pretty(&data).map_err(|e| e.to_string())?;
    crate::config::atomic_write_file(&path, format!("{}\n", body).as_bytes())
        .map_err(|e| format!("write claude settings failed: {}", e))?;

    // Also configure Claude Desktop 3P (deploymentMode="3p" + configLibrary profile + _meta.json)
    // using Claude Desktop's validated inferenceModels schema so Claude Desktop switches off 1P Free Plan.
    let desktop_models = wire_claude_desktop_3p(&local_url, &picked_models)?;

    trace_line(&format!(
        "WIRE_CLAUDE     | pid={:<11} | model={} | models={} | desktop_models={} | url={}",
        pid,
        target_model.as_deref().unwrap_or("-"),
        harness_models.len(),
        desktop_models,
        local_url
    ));
    let restarted = if restart_app {
        restart_harness_desktop_app("claude")
    } else {
        false
    };
    let model_note = target_model
        .as_deref()
        .map(|m| {
            if desktop_models > 1 {
                format!(" · {} ({} models synced)", m, desktop_models)
            } else {
                format!(" · model {}", m)
            }
        })
        .unwrap_or_default();
    let restart_note = if restarted {
        " · restarting if open"
    } else {
        ""
    };
    Ok(format!(
        "Wired Claude Desktop & Code to {}{}{}.",
        display_name, model_note, restart_note
    ))
}

fn is_claude_safe_model_id(model: &str) -> bool {
    let normalized = model.trim().to_ascii_lowercase();
    if normalized.contains("[1m]") {
        return false;
    }
    let Some(route_tail) = normalized
        .strip_prefix("anthropic/claude-")
        .or_else(|| normalized.strip_prefix("claude-"))
    else {
        return false;
    };
    ["sonnet-", "opus-", "haiku-", "fable-"]
        .iter()
        .any(|prefix| {
            route_tail
                .strip_prefix(prefix)
                .is_some_and(|rest| !rest.is_empty())
        })
}

fn normalize_dotted_claude_id(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_1m = if trimmed.len() >= 4
        && trimmed.is_char_boundary(trimmed.len() - 4)
        && trimmed[trimmed.len() - 4..].eq_ignore_ascii_case("[1m]")
    {
        trimmed[..trimmed.len() - 4].trim_end()
    } else {
        trimmed
    };
    static DOT_RE: OnceLock<Regex> = OnceLock::new();
    let re = DOT_RE.get_or_init(|| Regex::new(r"(?i)(claude-[a-z0-9-]+?-\d+)\.(\d+)").unwrap());
    re.replace_all(without_1m, "$1-$2").to_string()
}

const LASTING_ROUTE_PREFIX: &str = "claude-sonnet-5-exo";

/// The same model always gets the same ID, so a chat opened before the list
/// changed can't end up at another provider.
fn lasting_claude_route_id(id: &str, used: &std::collections::HashSet<String>) -> String {
    // FNV-1a: small, and the same in every version of Exo.
    let mut number = id.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    loop {
        let route = format!("{LASTING_ROUTE_PREFIX}{:09}", number % 1_000_000_000);
        if !used.contains(&route) {
            return route;
        }
        number = number.wrapping_add(1);
    }
}

pub fn is_lasting_claude_route(model: &str) -> bool {
    model.starts_with(LASTING_ROUTE_PREFIX)
}

fn next_claude_safe_route_id(used: &std::collections::HashSet<String>) -> String {
    const FALLBACK_SLOTS: &[&str] = &[
        "claude-sonnet-5",
        "claude-opus-5",
        "claude-haiku-5-5",
        "claude-fable-5",
    ];
    for &slot in FALLBACK_SLOTS {
        if !used.contains(slot) {
            return slot.to_string();
        }
    }
    let mut idx = 2usize;
    loop {
        let cand = format!("claude-sonnet-5-r{}", idx);
        if !used.contains(&cand) {
            return cand;
        }
        idx += 1;
    }
}

fn build_claude_desktop_models(harness_models: &[String]) -> (Vec<Value>, Vec<(String, String)>) {
    const MAX_INFERENCE_MODELS: usize = 200;
    let mut used_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut items: Vec<Value> = Vec::new();
    let mut aliases: Vec<(String, String)> = Vec::new();

    // First pass: reserve all naturally Claude-safe IDs so non-Claude fallbacks never collide
    for raw in harness_models.iter().take(MAX_INFERENCE_MODELS) {
        let norm = normalize_dotted_claude_id(raw);
        if is_claude_safe_model_id(&norm) {
            used_ids.insert(norm.clone());
        }
    }

    let mut emitted_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    for raw in harness_models.iter().take(MAX_INFERENCE_MODELS) {
        let raw_trimmed = raw.trim();
        if raw_trimmed.is_empty() {
            continue;
        }
        let norm = normalize_dotted_claude_id(raw_trimmed);
        let (route_id, label_override) = if is_claude_safe_model_id(&norm) {
            if !emitted_ids.insert(norm.clone()) {
                continue;
            }
            if norm != raw_trimmed {
                aliases.push((norm.clone(), raw_trimmed.to_string()));
            }
            (norm, None)
        } else {
            let safe_id = if is_qualified(raw_trimmed) {
                lasting_claude_route_id(raw_trimmed, &used_ids)
            } else {
                next_claude_safe_route_id(&used_ids)
            };
            used_ids.insert(safe_id.clone());
            emitted_ids.insert(safe_id.clone());
            aliases.push((safe_id.clone(), raw_trimmed.to_string()));
            (safe_id, Some(model_label(raw_trimmed)))
        };

        let supports_1m = !route_id.to_ascii_lowercase().contains("haiku");
        let mut entry = json!({ "name": route_id });
        if let Some(lbl) = label_override {
            entry["labelOverride"] = json!(lbl);
        }
        if supports_1m {
            entry["supports1m"] = json!(true);
            entry["prefer1m"] = json!(true);
        }
        items.push(entry);
    }

    if items.is_empty() {
        for fallback in ["claude-sonnet-4-6", "claude-opus-4-6", "claude-haiku-4-5"] {
            let supports_1m = !fallback.contains("haiku");
            if supports_1m {
                items.push(json!({
                    "name": fallback,
                    "supports1m": true,
                    "prefer1m": true
                }));
            } else {
                items.push(json!({ "name": fallback }));
            }
        }
    }

    (items, aliases)
}

fn read_json_object_or_empty(path: &Path) -> serde_json::Map<String, Value> {
    if !path.exists() {
        return serde_json::Map::new();
    }
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(s.trim_start_matches('\u{feff}')).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn write_json_object_atomic(
    path: &Path,
    obj: &serde_json::Map<String, Value>,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create dir {} failed: {}", parent.display(), e))?;
    }
    let body = serde_json::to_string_pretty(&Value::Object(obj.clone()))
        .map_err(|e| format!("serialize {} failed: {}", path.display(), e))?;
    crate::config::atomic_write_file(path, format!("{}\n", body).as_bytes())
        .map_err(|e| format!("write {} failed: {}", path.display(), e))
}

fn wire_claude_desktop_3p(local_url: &str, harness_models: &[String]) -> Result<usize, String> {
    let (normal_dir, threep_dir) = claude_desktop_dirs();
    let config_library_dir = threep_dir.join("configLibrary");
    let normal_cfg_path = normal_dir.join("claude_desktop_config.json");
    let threep_cfg_path = threep_dir.join("claude_desktop_config.json");
    let profile_path = config_library_dir.join(format!("{}.json", EXO_CLAUDE_DESKTOP_PROFILE_ID));
    let meta_path = config_library_dir.join("_meta.json");

    // 1. Set deploymentMode = "3p" in both Claude and Claude-3p configs (preserving mcpServers, etc.)
    for cfg_path in [&normal_cfg_path, &threep_cfg_path] {
        let mut obj = read_json_object_or_empty(cfg_path);
        obj.insert("deploymentMode".to_string(), json!("3p"));
        write_json_object_atomic(cfg_path, &obj)?;
    }

    // 2. Build validated Claude-safe inferenceModels and register route aliases in proxy
    let (inference_models, aliases) = build_claude_desktop_models(harness_models);
    let model_count = inference_models.len();
    crate::proxy::register_claude_model_aliases(&aliases);

    // 3. Write gateway profile in configLibrary/<EXO_CLAUDE_DESKTOP_PROFILE_ID>.json
    let mut profile = read_json_object_or_empty(&profile_path);
    profile.insert("coworkEgressAllowedHosts".to_string(), json!(["*"]));
    profile.insert("disableDeploymentModeChooser".to_string(), json!(true));
    profile.insert("inferenceGatewayApiKey".to_string(), json!("exo-local-key"));
    profile.insert("inferenceGatewayAuthScheme".to_string(), json!("bearer"));
    profile.insert("inferenceGatewayBaseUrl".to_string(), json!(local_url));
    profile.insert("inferenceProvider".to_string(), json!("gateway"));
    profile.insert(
        "inferenceModels".to_string(),
        Value::Array(inference_models),
    );
    write_json_object_atomic(&profile_path, &profile)?;

    // 4. Register Exo Switch profile in configLibrary/_meta.json and set appliedId
    let mut meta = read_json_object_or_empty(&meta_path);
    let mut entries = meta
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut updated_existing = false;
    for item in entries.iter_mut() {
        if item.get("id").and_then(Value::as_str) == Some(EXO_CLAUDE_DESKTOP_PROFILE_ID) {
            if let Some(obj) = item.as_object_mut() {
                obj.insert("name".to_string(), json!(EXO_CLAUDE_DESKTOP_PROFILE_NAME));
                updated_existing = true;
            }
        }
    }
    if !updated_existing {
        entries.push(json!({
            "id": EXO_CLAUDE_DESKTOP_PROFILE_ID,
            "name": EXO_CLAUDE_DESKTOP_PROFILE_NAME
        }));
    }
    meta.insert("entries".to_string(), Value::Array(entries));
    meta.insert(
        "appliedId".to_string(),
        json!(EXO_CLAUDE_DESKTOP_PROFILE_ID),
    );
    write_json_object_atomic(&meta_path, &meta)?;

    Ok(model_count)
}

/// Without this choice Gemini CLI asks for a Google sign-in and never reaches Exo.
fn use_gemini_api_key() -> Result<(), String> {
    let path = crate::config::gemini_settings_path();
    let text = if path.exists() {
        fs::read_to_string(&path).map_err(|e| format!("read {} failed: {e}", path.display()))?
    } else {
        String::new()
    };
    let mut settings = crate::app_settings::merge::parse_json(&text)
        .map_err(|e| format!("Exo can't change {}: {e}.", path.display()))?;
    let auth = crate::harnesses::ensure_obj(
        crate::harnesses::ensure_obj(&mut settings, "security"),
        "auth",
    );
    auth.insert("selectedType".to_string(), json!("gemini-api-key"));
    crate::harnesses::write_json_obj(&path, &settings)
}

pub fn wire_gemini_cli(
    cfg: &ProxyConfig,
    target_pid: Option<&str>,
    requested_model: Option<&str>,
    _restart_app: bool,
    available_models: &[String],
) -> Result<String, String> {
    let Some((pid, entry, display_name)) = resolve_active_provider(cfg, target_pid) else {
        return Err("Add a provider with an API key first.".to_string());
    };
    reject_session_only(cfg, &pid, entry, "Gemini CLI")?;
    let display_name = connection_name(display_name, available_models);
    let harness_models = filter_harness_models("gemini", entry, available_models, requested_model);
    let target_model = harness_models
        .first()
        .cloned()
        .or_else(|| resolve_target_model(entry, requested_model));
    // Google's own client adds the version to the address itself.
    let local_url = format!("{}/p/{}", base_local_url(), pid);
    let path = gemini_env_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create .gemini dir failed: {}", e))?;
    }
    let existing = fs::read_to_string(&path).unwrap_or_default();
    let has_model = target_model.is_some();
    let mut lines: Vec<String> = existing
        .lines()
        .filter(|l| {
            let t = l.trim();
            // Older Exo versions wrote OpenAI's names, which Gemini CLI doesn't read.
            let old_exo = t.starts_with("OPENAI_")
                && (crate::app_settings::mentions_exo(t) || t.starts_with("OPENAI_MODEL=exo/"));
            let replaced = t.starts_with("GOOGLE_GEMINI_BASE_URL=")
                || t.starts_with("GEMINI_API_KEY=")
                || (has_model && t.starts_with("GEMINI_MODEL="));
            !old_exo && !replaced
        })
        .map(|l| l.to_string())
        .collect();
    lines.push(format!("GOOGLE_GEMINI_BASE_URL={}", local_url));
    lines.push("GEMINI_API_KEY=exo-local-key".to_string());
    if let Some(ref m) = target_model {
        lines.push(format!("GEMINI_MODEL={}", m));
    }
    use_gemini_api_key()?;
    crate::config::atomic_write_file(&path, format!("{}\n", lines.join("\n")).as_bytes())
        .map_err(|e| format!("write ~/.gemini/.env failed: {}", e))?;
    trace_line(&format!(
        "WIRE_GEMINI     | pid={:<11} | model={} | url={}",
        pid,
        target_model.as_deref().unwrap_or("-"),
        local_url
    ));
    let model_note = target_model
        .as_deref()
        .map(|m| format!(" · model {}", m))
        .unwrap_or_default();
    Ok(format!(
        "Wired Gemini CLI to {}{}.",
        display_name, model_note
    ))
}

fn yaml_quote(s: &str) -> String {
    let escaped = s
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "");
    format!("\"{}\"", escaped)
}

fn update_dsh_credentials_yaml(
    dsh_home: &Path,
    key_name: &str,
    key_value: &str,
) -> Result<(), String> {
    fs::create_dir_all(dsh_home).map_err(|e| format!("create .dsh dir failed: {}", e))?;
    let creds_path = dsh_home.join(".credentials.yaml");
    let existing = fs::read_to_string(&creds_path).unwrap_or_default();
    let prefix = format!("{}:", key_name);
    let mut lines: Vec<String> = existing
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .lines()
        .filter(|l| !l.trim_start().starts_with(&prefix))
        .map(|l| l.to_string())
        .collect();
    while lines.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
        lines.pop();
    }
    lines.push(format!("{}: {}", key_name, key_value));
    crate::config::atomic_write_file(&creds_path, format!("{}\n", lines.join("\n")).as_bytes())
        .map_err(|e| format!("write .credentials.yaml failed: {}", e))
}

fn update_dsh_cordis_patch(
    path: &Path,
    display_name: &str,
    local_url: &str,
    target_model: Option<&str>,
    harness_models: &[String],
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create dsh profile dir failed: {}", e))?;
    }

    let existing = fs::read_to_string(path).unwrap_or_default();
    let clean = existing
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");

    let mut preamble: Vec<String> = Vec::new();
    let mut blocks: Vec<Vec<String>> = Vec::new();
    for line in clean.lines() {
        if line.starts_with("- ") {
            blocks.push(vec![line.to_string()]);
        } else if let Some(last) = blocks.last_mut() {
            last.push(line.to_string());
        } else if line.trim_start().starts_with('#') {
            preamble.push(line.to_string());
        }
    }

    let is_managed_plugin = |blk: &[String]| -> bool {
        blk.iter().any(|l| {
            let t = l.trim();
            t == "- id: agent-default-model"
                || t == "id: agent-default-model"
                || t.contains("@deepseek-ai/dsh-agent-default-model")
                || t == "- id: llm-pi-ai"
                || t == "id: llm-pi-ai"
                || t.contains("@deepseek-ai/dsh-llm-pi-ai")
        })
    };

    let mut kept_blocks: Vec<String> = blocks
        .into_iter()
        .filter(|b| !is_managed_plugin(b))
        .map(|mut b| {
            while b.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
                b.pop();
            }
            b.join("\n")
        })
        .filter(|s| !s.trim().is_empty())
        .collect();

    let mut new_blocks: Vec<String> = Vec::new();
    if let Some(m) = target_model {
        new_blocks.push(format!(
            "- id: agent-default-model\n  name: \"@deepseek-ai/dsh-agent-default-model\"\n  config:\n    provider: exoproxy\n    model: {}",
            yaml_quote(m)
        ));
    }

    let mut pi_block = format!(
        "- id: llm-pi-ai\n  name: \"@deepseek-ai/dsh-llm-pi-ai\"\n  config:\n    providers:\n      exoproxy:\n        displayName: {}\n        apiKeyEnv: EXO_PROXY_KEY\n        api: openai-completions\n        baseURL: {}\n        defaultInput: [text, image]\n        compat:\n          supportsDeveloperRole: false",
        yaml_quote(&format!("{} (Exo)", display_name)),
        yaml_quote(local_url)
    );
    if !harness_models.is_empty() {
        pi_block.push_str("\n        models:");
        for m in harness_models {
            let q = yaml_quote(m);
            let name = yaml_quote(&model_label(m));
            pi_block.push_str(&format!(
                "\n          - id: {}\n            name: {}",
                q, name
            ));
        }
    }
    new_blocks.push(pi_block);

    let mut out_parts: Vec<String> = Vec::new();
    if !preamble.is_empty() {
        out_parts.push(preamble.join("\n"));
    }
    out_parts.extend(new_blocks);
    out_parts.append(&mut kept_blocks);

    crate::config::atomic_write_file(path, format!("{}\n", out_parts.join("\n")).as_bytes())
        .map_err(|e| format!("write cordis.patch.yml failed: {}", e))
}

/// The DeepSeek Harness Desktop profile, plus web and any other existing profiles.
pub fn dsh_patch_targets() -> Vec<std::path::PathBuf> {
    let profiles_dir = dsh_home_dir().join("profiles");
    let mut patch_targets = vec![profiles_dir.join("desktop").join("cordis.patch.yml")];
    let web_dir = profiles_dir.join("web");
    if web_dir.exists() {
        patch_targets.push(web_dir.join("cordis.patch.yml"));
    }
    if let Ok(rd) = fs::read_dir(&profiles_dir) {
        for ent in rd.flatten() {
            let p = ent.path().join("cordis.patch.yml");
            if p.exists() && !patch_targets.contains(&p) {
                patch_targets.push(p);
            }
        }
    }
    patch_targets
}

pub fn wire_deepseek_harness(
    cfg: &ProxyConfig,
    target_pid: Option<&str>,
    requested_model: Option<&str>,
    restart_app: bool,
    available_models: &[String],
) -> Result<String, String> {
    let Some((pid, entry, display_name)) = resolve_active_provider(cfg, target_pid) else {
        return Err("Add a provider with an API key first.".to_string());
    };
    reject_session_only(cfg, &pid, entry, "DeepSeek Harness")?;
    let display_name = connection_name(display_name, available_models);
    let harness_models =
        filter_harness_models("deepseek", entry, available_models, requested_model);
    let target_model = harness_models
        .first()
        .cloned()
        .or_else(|| resolve_target_model(entry, requested_model));
    let local_url = format!("{}/p/{}/v1", base_local_url(), pid);

    // Ensure EXO_PROXY_KEY is available both in Windows User Env and ~/.dsh/.credentials.yaml
    if get_user_env_var("EXO_PROXY_KEY").is_empty() {
        set_user_env_var("EXO_PROXY_KEY", "exo-local-key");
    }
    let dsh_home = dsh_home_dir();
    update_dsh_credentials_yaml(&dsh_home, "EXO_PROXY_KEY", "exo-local-key")?;

    let patch_targets = dsh_patch_targets();
    for target in &patch_targets {
        update_dsh_cordis_patch(
            target,
            &display_name,
            &local_url,
            target_model.as_deref(),
            &harness_models,
        )?;
    }

    // Also keep legacy ~/.deepseek/config.json in sync
    let legacy_path = deepseek_config_path();
    if let Some(parent) = legacy_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut data: Value = if legacy_path.exists() {
        fs::read_to_string(&legacy_path)
            .ok()
            .and_then(|s| serde_json::from_str(s.trim_start_matches('\u{feff}')).ok())
            .unwrap_or_else(|| json!({}))
    } else {
        json!({})
    };
    if !data.is_object() {
        data = json!({});
    }
    let map = data.as_object_mut().unwrap();
    map.insert("base_url".into(), json!(local_url));
    map.insert("api_key".into(), json!("exo-local-key"));
    if let Some(ref m) = target_model {
        map.insert("model".into(), json!(m));
    }
    if !harness_models.is_empty() {
        map.insert("models".into(), json!(harness_models));
    }
    if let Ok(body) = serde_json::to_string_pretty(&data) {
        let _ = crate::config::atomic_write_file(&legacy_path, format!("{}\n", body).as_bytes());
    }

    trace_line(&format!(
        "WIRE_DEEPSEEK   | pid={:<11} | model={} | models={} | profiles={} | url={}",
        pid,
        target_model.as_deref().unwrap_or("-"),
        harness_models.len(),
        patch_targets.len(),
        local_url
    ));
    let restarted = if restart_app {
        restart_harness_desktop_app("deepseek")
    } else {
        false
    };
    let model_note = target_model
        .as_deref()
        .map(|m| {
            if harness_models.len() > 1 {
                format!(" · {} ({} models synced)", m, harness_models.len())
            } else {
                format!(" · model {}", m)
            }
        })
        .unwrap_or_default();
    let restart_note = if restarted {
        " · restarting if open"
    } else {
        ""
    };
    Ok(format!(
        "Wired DeepSeek Harness to {}{}{}.",
        display_name, model_note, restart_note
    ))
}

#[cfg(test)]
mod opencode_route_tests {
    use super::same_opencode_route;

    #[test]
    fn route_identity_ignores_local_listener_port_and_alias() {
        assert!(same_opencode_route(
            "http://127.0.0.1:8791/p/provider/v1",
            "http://localhost:18891/p/provider/v1/"
        ));
        assert!(same_opencode_route(
            "http://[::1]:8791/p/provider/v1",
            "http://127.0.0.1:18891/p/provider/v1"
        ));
        assert!(!same_opencode_route(
            "http://127.0.0.1:8791/p/provider-a/v1",
            "http://localhost:18891/p/provider-b/v1"
        ));
        assert!(!same_opencode_route(
            "https://api.example.test/p/provider/v1",
            "https://api.example.test:8443/p/provider/v1"
        ));
    }
}

#[cfg(test)]
mod codex_template_tests {
    use super::*;

    #[test]
    fn only_codex_own_models_get_its_special_tool_format() {
        let special = json!({"slug":"gpt-new","visibility":"list","supported_in_api":true,"tool_mode":"code_mode_only","use_responses_lite":true,"supports_search_tool":true});
        let plain = json!({"slug":"gpt-old","visibility":"list","supported_in_api":true,"tool_mode":null,"use_responses_lite":false,"supports_search_tool":true});
        let known = [special.clone(), plain];
        assert_eq!(codex_template(&known, "exo/one/gpt-new"), special);
        for slug in [
            "exo/two/claude-sonnet-5-6",
            "deepseek-v4",
            "exo/one/org/other:free",
        ] {
            let got = codex_template(&known, slug);
            assert_eq!(
                (&got["slug"], &got["supports_search_tool"]),
                (&json!("gpt-old"), &json!(false))
            );
        }
        // A Codex that only knows special models still gives a usable description.
        let got = codex_template(&known[..1], "deepseek-v4");
        assert!(
            got.get("tool_mode").is_none() && got["use_responses_lite"] == false,
            "{got}"
        );
    }
}
