use crate::aggregation::{connection_name, label as model_label, write_limit};
use crate::config::{
    atomic_write_file, base_local_url, home_dir, local_port, resolve_active_provider, trace_line,
    ProxyConfig,
};
use crate::wiring::{filter_harness_models, resolve_target_model};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// Config path helpers (matching cc-switch 4.0.61 on Windows / macOS / Linux)
// ---------------------------------------------------------------------------

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub fn grok_config_path() -> PathBuf {
    home_dir().join(".grok").join("config.toml")
}

pub fn openclaw_config_path() -> PathBuf {
    home_dir().join(".openclaw").join("openclaw.json")
}

/// Hermes keeps its files in the local app data folder on Windows.
pub fn hermes_home() -> PathBuf {
    let default = || {
        if cfg!(windows) {
            env_dir("LOCALAPPDATA")
                .unwrap_or_else(|| home_dir().join("AppData").join("Local"))
                .join("hermes")
        } else {
            home_dir().join(".hermes")
        }
    };
    env_dir("HERMES_HOME").unwrap_or_else(default)
}

pub fn hermes_config_path() -> PathBuf {
    hermes_home().join("config.yaml")
}

pub fn pi_agent_dir() -> PathBuf {
    env_dir("PI_CODING_AGENT_DIR").unwrap_or_else(|| home_dir().join(".pi").join("agent"))
}

pub fn omp_agent_dir() -> PathBuf {
    let cfg_dir = std::env::var("PI_CONFIG_DIR")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| ".omp".to_string());
    let base = if Path::new(&cfg_dir).is_absolute() {
        PathBuf::from(cfg_dir)
    } else {
        home_dir().join(cfg_dir.trim_start_matches(['/', '\\']))
    };
    base.join("agent")
}

pub fn mcode_config_path() -> PathBuf {
    home_dir().join(".minimax").join("config.yaml")
}

pub fn kimi_config_path() -> PathBuf {
    home_dir().join(".kimi-code").join("config.toml")
}

pub fn agy_config_path() -> PathBuf {
    home_dir()
        .join(".gemini")
        .join("config")
        .join("config.json")
}

pub fn copilot_dir() -> PathBuf {
    env_dir("COPILOT_CONFIG_DIR").unwrap_or_else(|| home_dir().join(".copilot"))
}

pub fn copilot_providers_path() -> PathBuf {
    env_dir("COPILOT_PROVIDERS_CONFIG").unwrap_or_else(|| copilot_dir().join("providers.json"))
}

pub fn copilot_settings_path() -> PathBuf {
    copilot_dir().join("settings.json")
}

pub fn workbuddy_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![home_dir().join(".workbuddy")];
    let ai = home_dir().join(".workbuddy-ai");
    if ai.exists() {
        dirs.push(ai);
    }
    dirs
}

pub fn codebuddy_dir() -> PathBuf {
    home_dir().join(".codebuddy")
}

/// ZCode can keep its data somewhere else. Its first settings file, which never moves,
/// says where; the provider file left behind in the old place is not read any more.
pub fn zcode_provider_config_path() -> PathBuf {
    let settings = |base: PathBuf| base.join(".zcode").join("v2");
    let moved = read_json_obj(&settings(home_dir()).join("setting.json"))
        .unwrap_or_default()
        .get("dataBaseDir")
        .and_then(Value::as_str)
        .map(|dir| PathBuf::from(dir.trim()))
        .filter(|dir| dir.is_absolute());
    settings(moved.unwrap_or_else(home_dir)).join("provider_config.json")
}

pub fn qoder_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![env_dir("QODER_CONFIG_DIR").unwrap_or_else(|| home_dir().join(".qoder"))];
    let cn = env_dir("QODERCN_CONFIG_DIR").unwrap_or_else(|| home_dir().join(".qoder-cn"));
    if cn.exists() {
        dirs.push(cn);
    }
    dirs
}

// ---------------------------------------------------------------------------
// Live route detection + traffic classification for these harnesses
// ---------------------------------------------------------------------------

fn route_in_text(text: &str) -> Option<String> {
    let marker = format!(":{}/p/", local_port());
    let rest = &text[text.find(&marker)? + marker.len()..];
    let id: String = rest
        .chars()
        .take_while(|c| !matches!(c, '/' | '"' | '\'' | '\n' | '\r' | ' '))
        .collect();
    (!id.is_empty()).then_some(id)
}

fn file_route(path: &Path) -> Option<String> {
    route_in_text(&fs::read_to_string(path).ok()?)
}

pub fn extra_harness_routes() -> Vec<(&'static str, &'static str, Option<String>)> {
    vec![
        ("grok", "Grok Build", file_route(&grok_config_path())),
        ("openclaw", "OpenClaw", file_route(&openclaw_config_path())),
        ("hermes", "Hermes", file_route(&hermes_config_path())),
        ("pi", "Pi", file_route(&pi_agent_dir().join("models.json"))),
        (
            "omp",
            "Oh My Pi",
            file_route(&omp_agent_dir().join("models.yml")),
        ),
        ("mcode", "MCode", file_route(&mcode_config_path())),
        ("kimi", "Kimi Code", file_route(&kimi_config_path())),
        ("agy", "Antigravity", file_route(&agy_config_path())),
        (
            "copilot",
            "Copilot CLI",
            file_route(&copilot_providers_path()),
        ),
        (
            "workbuddy",
            "WorkBuddy",
            workbuddy_dirs()
                .iter()
                .find_map(|d| file_route(&d.join("models.json"))),
        ),
        (
            "codebuddy",
            "CodeBuddy",
            file_route(&codebuddy_dir().join("models.json")),
        ),
        ("zcode", "ZCode", file_route(&zcode_provider_config_path())),
        (
            "qoder",
            "Qoder",
            qoder_dirs()
                .iter()
                .find_map(|d| file_route(&d.join("settings.json"))),
        ),
        (
            "b3code",
            "b3 code",
            crate::b3code::settings_paths()
                .iter()
                .find_map(|p| file_route(p)),
        ),
    ]
}

pub fn classify_extra_client(ua_lower: &str) -> Option<&'static str> {
    if ua_lower.contains("grok") {
        Some("grok")
    } else if ua_lower.contains("openclaw") {
        Some("openclaw")
    } else if ua_lower.contains("hermes") {
        Some("hermes")
    } else if ua_lower.contains("oh-my-pi") || ua_lower.contains("omp/") {
        Some("omp")
    } else if ua_lower.contains("pi-coding") || ua_lower.contains("pi-agent") {
        Some("pi")
    } else if ua_lower.contains("mcode") || ua_lower.contains("minimax") {
        Some("mcode")
    } else if ua_lower.contains("kimi") {
        Some("kimi")
    } else if ua_lower.contains("antigravity") || ua_lower.contains("agy/") {
        Some("agy")
    } else if ua_lower.contains("copilot") {
        Some("copilot")
    } else if ua_lower.contains("workbuddy") {
        Some("workbuddy")
    } else if ua_lower.contains("codebuddy") {
        Some("codebuddy")
    } else if ua_lower.contains("zcode") {
        Some("zcode")
    } else if ua_lower.contains("qoder") {
        Some("qoder")
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Shared JSON / TOML / YAML atomic helpers
// ---------------------------------------------------------------------------

pub(crate) fn read_optional_text(path: &Path) -> Result<String, String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("Cannot read {}: {e}", path.display())),
    }
}

pub(crate) fn read_json_obj(path: &Path) -> Result<Map<String, Value>, String> {
    crate::app_settings::merge::parse_json(&read_optional_text(path)?)
        .map_err(|why| format!("Cannot safely edit {}: {why}.", path.display()))
}

pub(crate) fn write_json_obj(path: &Path, obj: &Map<String, Value>) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create dir {} failed: {}", parent.display(), e))?;
    }
    let body = serde_json::to_string_pretty(&Value::Object(obj.clone()))
        .map_err(|e| format!("serialize {} failed: {}", path.display(), e))?;
    atomic_write_file(path, format!("{}\n", body).as_bytes())
        .map_err(|e| format!("write {} failed: {}", path.display(), e))
}

pub(crate) fn ensure_obj<'a>(
    parent: &'a mut Map<String, Value>,
    key: &str,
) -> &'a mut Map<String, Value> {
    let slot = parent
        .entry(key.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !slot.is_object() {
        *slot = Value::Object(Map::new());
    }
    slot.as_object_mut().unwrap()
}

fn yaml_quote(s: &str) -> String {
    let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{}\"", escaped)
}

fn toml_quote(s: &str) -> String {
    let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{}\"", escaped)
}

fn strip_toml_sections(text: &str, patterns: &[&str]) -> String {
    let compiled: Vec<Regex> = patterns.iter().filter_map(|p| Regex::new(p).ok()).collect();
    let any_hdr = Regex::new(r"^\s*\[").unwrap();
    let mut kept = Vec::new();
    let mut skipping = false;
    for ln in text.lines() {
        if any_hdr.is_match(ln) {
            skipping = compiled.iter().any(|re| re.is_match(ln));
        }
        if !skipping {
            kept.push(ln);
        }
    }
    kept.join("\n").trim_end().to_string()
}

fn set_toml_root_str(text: &str, key: &str, val: &str) -> String {
    let sec_re = Regex::new(r"(?m)^\[").unwrap();
    let (head_raw, tail) = if let Some(m) = sec_re.find(text) {
        (&text[..m.start()], &text[m.start()..])
    } else {
        (text, "")
    };
    let pat = format!(r"(?m)^[ \t]*{}[ \t]*=.*(?:\n|$)", regex::escape(key));
    let key_re = Regex::new(&pat).unwrap();
    let cleaned_head = key_re.replace_all(head_raw, "").trim_end().to_string();
    let line = format!("{} = {}", key, toml_quote(val));
    let new_head = if cleaned_head.is_empty() {
        line
    } else {
        format!("{}\n{}", line, cleaned_head)
    };
    if tail.trim().is_empty() {
        format!("{}\n", new_head)
    } else {
        format!("{}\n\n{}", new_head, tail.trim_start_matches('\n'))
    }
}

/// Remove a top-level YAML key (and all its indented children) from a YAML document.
fn strip_yaml_top_key(text: &str, key: &str) -> String {
    let prefix = format!("{}:", key);
    let mut out: Vec<&str> = Vec::new();
    let mut skipping = false;
    for ln in text.lines() {
        let is_top = !ln.is_empty()
            && !ln.starts_with(' ')
            && !ln.starts_with('\t')
            && !ln.starts_with('#')
            && !ln.starts_with('-');
        if is_top {
            skipping = ln.starts_with(&prefix);
        }
        if !skipping {
            out.push(ln);
        }
    }
    out.join("\n").trim_end().to_string()
}

/// Upsert a named 2-space-indented child block inside a top-level YAML mapping key
/// (e.g., `providers:\n  exoproxy:\n    ...` or `custom_provider:\n  exoproxy:\n    ...`).
fn upsert_yaml_map_child(
    text: &str,
    parent_key: &str,
    child_key: &str,
    child_block: &str,
) -> String {
    let clean = text
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let parent_prefix = format!("{}:", parent_key);
    let child_prefix = format!("  {}:", child_key);
    let child_prefix_q = format!("  \"{}\":", child_key);

    let mut out: Vec<String> = Vec::new();
    let mut in_parent = false;
    let mut skipping_child = false;
    let mut found_parent = false;
    let mut inserted_child = false;

    for ln in clean.lines() {
        let is_top = !ln.is_empty()
            && !ln.starts_with(' ')
            && !ln.starts_with('\t')
            && !ln.starts_with('#')
            && !ln.starts_with('-');

        if is_top {
            if in_parent && !inserted_child {
                out.push(child_block.to_string());
                inserted_child = true;
            }
            in_parent = ln.starts_with(&parent_prefix);
            skipping_child = false;
            if in_parent {
                found_parent = true;
                // Normalize flow-empty `providers: {}` or `providers: null` to block header
                out.push(format!("{}:", parent_key));
                continue;
            }
            out.push(ln.to_string());
            continue;
        }

        if in_parent {
            let is_child_hdr = ln.starts_with("  ")
                && !ln.starts_with("   ")
                && !ln.trim_start().starts_with('#')
                && !ln.trim_start().starts_with('-');
            if is_child_hdr {
                if ln.starts_with(&child_prefix) || ln.starts_with(&child_prefix_q) {
                    skipping_child = true;
                    continue;
                } else {
                    skipping_child = false;
                }
            }
            if skipping_child {
                continue;
            }
        }
        out.push(ln.to_string());
    }

    if in_parent && !inserted_child {
        out.push(child_block.to_string());
    } else if !found_parent {
        if !out.is_empty() && !out.last().unwrap().trim().is_empty() {
            out.push(String::new());
        }
        out.push(format!("{}:", parent_key));
        out.push(child_block.to_string());
    }

    format!("{}\n", out.join("\n").trim_end())
}

fn format_model_note(target_model: Option<&str>, count: usize) -> String {
    target_model
        .map(|m| {
            if count > 1 {
                format!(" · {} ({} models synced)", m, count)
            } else {
                format!(" · model {}", m)
            }
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Unified entry point for all 13 harnesses
// ---------------------------------------------------------------------------

pub fn wire_extra_harness(
    kind: &str,
    cfg: &ProxyConfig,
    target_pid: Option<&str>,
    requested_model: Option<&str>,
    available_models: &[String],
) -> Result<String, String> {
    let Some((pid, entry, display_name)) = resolve_active_provider(cfg, target_pid) else {
        return Err("Add a provider with an API key first.".to_string());
    };
    crate::wiring::check_wiring(cfg, &pid, entry, kind, true)?;
    let display_name = connection_name(display_name, available_models);
    let harness_models = filter_harness_models(kind, entry, available_models, requested_model);
    let target_model = harness_models
        .first()
        .cloned()
        .or_else(|| resolve_target_model(entry, requested_model));
    let models_list: Vec<String> = if !harness_models.is_empty() {
        harness_models.clone()
    } else if let Some(ref m) = target_model {
        vec![m.clone()]
    } else {
        vec!["gpt-6.3-astra".to_string()]
    };
    let primary_model = target_model
        .clone()
        .unwrap_or_else(|| models_list[0].clone());
    let local_url = format!("{}/p/{}/v1", base_local_url(), pid);

    let label = match kind {
        "grok" => {
            wire_grok(&display_name, &local_url, &primary_model, &models_list)?;
            "Grok Build"
        }
        "openclaw" => {
            wire_openclaw(&local_url, &primary_model, &models_list)?;
            "OpenClaw"
        }
        "hermes" => {
            wire_hermes(&local_url, &primary_model, &models_list)?;
            "Hermes"
        }
        "pi" => {
            wire_pi(&display_name, &local_url, &primary_model, &models_list)?;
            "Pi"
        }
        "omp" => {
            wire_omp(&local_url, &primary_model, &models_list)?;
            "Oh My Pi"
        }
        "mcode" => {
            wire_mcode(&display_name, &local_url, &primary_model, &models_list)?;
            "MCode"
        }
        "kimi" => {
            wire_kimi(&local_url, &primary_model, &models_list)?;
            "Kimi Code"
        }
        "agy" => {
            wire_agy(&local_url, &primary_model, &models_list)?;
            "Antigravity"
        }
        "copilot" => {
            wire_copilot(&local_url, &primary_model, &models_list)?;
            "GitHub Copilot CLI"
        }
        "workbuddy" => {
            wire_workbuddy(&display_name, &local_url, &primary_model, &models_list)?;
            "WorkBuddy"
        }
        "codebuddy" => {
            wire_codebuddy(&display_name, &local_url, &primary_model, &models_list)?;
            "CodeBuddy"
        }
        "zcode" => {
            wire_zcode(&display_name, &local_url, &models_list)?;
            "ZCode"
        }
        "qoder" => {
            wire_qoder(&display_name, &local_url, &primary_model, &models_list)?;
            "Qoder"
        }
        "b3code" => {
            crate::b3code::wire(&pid)?;
            "b3 code"
        }
        _ => return Err(format!("Unsupported harness '{}'.", kind)),
    };

    trace_line(&format!(
        "WIRE_{:<10} | pid={:<11} | model={} | models={} | url={}",
        kind.to_ascii_uppercase(),
        pid,
        primary_model,
        models_list.len(),
        local_url
    ));

    Ok(format!(
        "Wired {} to {}{}.",
        label,
        display_name,
        format_model_note(Some(&primary_model), models_list.len())
    ))
}

// ---------------------------------------------------------------------------
// Individual harness implementations
// ---------------------------------------------------------------------------

fn wire_grok(
    display_name: &str,
    local_url: &str,
    primary_model: &str,
    models: &[String],
) -> Result<(), String> {
    let path = grok_config_path();
    let existing = read_optional_text(&path)?;
    let clean = existing
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let kept = strip_toml_sections(&clean, &[r"^\s*\[models\]", r"^\s*\[model\."]);

    let mut out = String::new();
    if !kept.is_empty() {
        out.push_str(&kept);
        out.push_str("\n\n");
    }
    out.push_str(&format!(
        "[models]\ndefault = {}\n",
        toml_quote(primary_model)
    ));
    let safe_name = format!("{} (Exo)", display_name);
    for m in models.iter().take(write_limit(models, 40)) {
        out.push_str(&format!(
            "\n[model.{}]\nmodel = {}\nbase_url = {}\nname = {}\napi_key = \"exo-local-key\"\napi_backend = \"responses\"\ncontext_window = 500000\n",
            toml_quote(m),
            toml_quote(m),
            toml_quote(local_url),
            toml_quote(&safe_name)
        ));
    }
    let _: toml::Value = out
        .parse()
        .map_err(|e| format!("Invalid Grok Build TOML: {}", e))?;
    atomic_write_file(&path, out.as_bytes())
        .map_err(|e| format!("write grok config.toml failed: {}", e))
}

fn wire_openclaw(local_url: &str, primary_model: &str, models: &[String]) -> Result<(), String> {
    let path = openclaw_config_path();
    let mut root = read_json_obj(&path)?;
    {
        let models_obj = ensure_obj(&mut root, "models");
        models_obj
            .entry("mode".to_string())
            .or_insert_with(|| json!("merge"));
        let provs = ensure_obj(models_obj, "providers");
        let model_entries: Vec<Value> = models
            .iter()
            .map(|m| json!({ "id": m, "name": model_label(m) }))
            .collect();
        provs.insert(
            "exoproxy".to_string(),
            json!({
                "baseUrl": local_url,
                "apiKey": "exo-local-key",
                "api": "openai-completions",
                "models": model_entries
            }),
        );
    }
    {
        let agents = ensure_obj(&mut root, "agents");
        let defaults = ensure_obj(agents, "defaults");
        let model_obj = ensure_obj(defaults, "model");
        model_obj.insert(
            "primary".to_string(),
            json!(format!("exoproxy/{}", primary_model)),
        );
    }
    write_json_obj(&path, &root)
}

fn wire_hermes(local_url: &str, primary_model: &str, models: &[String]) -> Result<(), String> {
    let path = hermes_config_path();
    let existing = read_optional_text(&path)?;
    let clean = existing
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");

    // Preserve everything except top-level `model:` and our `exoproxy` entry in `custom_providers:`
    let without_model = strip_yaml_top_key(&clean, "model");

    // Parse existing `custom_providers:` list items (if any) and drop old `exoproxy` entry
    let mut other_custom_items: Vec<String> = Vec::new();
    let mut in_cp = false;
    let mut cur_item: Vec<String> = Vec::new();
    let flush_item = |buf: &mut Vec<String>, dest: &mut Vec<String>| {
        if buf.is_empty() {
            return;
        }
        let is_exo = buf.iter().any(|l| {
            let t = l.trim();
            t == "- name: exoproxy"
                || t == "- name: \"exoproxy\""
                || t == "name: exoproxy"
                || t == "name: \"exoproxy\""
        });
        if !is_exo {
            dest.push(buf.join("\n"));
        }
        buf.clear();
    };
    for ln in without_model.lines() {
        let is_top = !ln.is_empty()
            && !ln.starts_with(' ')
            && !ln.starts_with('\t')
            && !ln.starts_with('#')
            && !ln.starts_with('-');
        if is_top {
            if in_cp {
                flush_item(&mut cur_item, &mut other_custom_items);
            }
            in_cp = ln.starts_with("custom_providers:");
            continue;
        }
        if in_cp {
            if ln.starts_with("  - ") || ln.starts_with("- ") {
                flush_item(&mut cur_item, &mut other_custom_items);
                cur_item.push(ln.to_string());
            } else if !cur_item.is_empty() {
                cur_item.push(ln.to_string());
            }
        }
    }
    if in_cp {
        flush_item(&mut cur_item, &mut other_custom_items);
    }

    let base_yaml = strip_yaml_top_key(&without_model, "custom_providers");

    let mut exo_item = format!(
        "  - name: exoproxy\n    base_url: {}\n    api_key: \"exo-local-key\"\n    api_mode: chat_completions\n    models:",
        yaml_quote(local_url)
    );
    for m in models.iter().take(write_limit(models, 60)) {
        exo_item.push_str(&format!("\n      - {}", yaml_quote(m)));
    }

    let mut cp_section = String::from("custom_providers:\n");
    cp_section.push_str(&exo_item);
    for item in other_custom_items {
        let trimmed = item.trim_end();
        if trimmed.is_empty() {
            continue;
        }
        // Normalize 0-space sequence items (`- name: ...`) to 2-space indentation
        // matching `exo_item`, while leaving already 2-space-indented items intact.
        let needs_indent = trimmed.starts_with("- ");
        for line in trimmed.lines() {
            cp_section.push('\n');
            if needs_indent && !line.trim().is_empty() {
                cp_section.push_str("  ");
            }
            cp_section.push_str(line);
        }
    }

    let model_section = format!(
        "model:\n  provider: exoproxy\n  default: {}\n  base_url: {}",
        yaml_quote(primary_model),
        yaml_quote(local_url)
    );

    let mut parts = Vec::new();
    if !base_yaml.is_empty() {
        parts.push(base_yaml);
    }
    parts.push(model_section);
    parts.push(cp_section);
    let final_yaml = format!("{}\n", parts.join("\n\n"));

    atomic_write_file(&path, final_yaml.as_bytes())
        .map_err(|e| format!("write hermes config.yaml failed: {}", e))
}

fn wire_pi(
    display_name: &str,
    local_url: &str,
    primary_model: &str,
    models: &[String],
) -> Result<(), String> {
    let dir = pi_agent_dir();
    let models_path = dir.join("models.json");
    let settings_path = dir.join("settings.json");

    let mut models_root = read_json_obj(&models_path)?;
    {
        let provs = ensure_obj(&mut models_root, "providers");
        let model_entries: Vec<Value> = models
            .iter()
            .map(|m| json!({ "id": m, "name": model_label(m) }))
            .collect();
        provs.insert(
            "exoproxy".to_string(),
            json!({
                "name": format!("{} (Exo)", display_name),
                "baseUrl": local_url,
                "apiKey": "exo-local-key",
                "api": "openai-completions",
                "models": model_entries
            }),
        );
    }
    write_json_obj(&models_path, &models_root)?;

    let mut settings = read_json_obj(&settings_path)?;
    settings.insert("defaultProvider".to_string(), json!("exoproxy"));
    settings.insert("defaultModel".to_string(), json!(primary_model));
    write_json_obj(&settings_path, &settings)
}

fn wire_omp(local_url: &str, primary_model: &str, models: &[String]) -> Result<(), String> {
    let dir = omp_agent_dir();
    let models_path = dir.join("models.yml");
    let config_path = dir.join("config.yml");

    let existing_models = read_optional_text(&models_path)?;
    let mut exo_block = format!(
        "  exoproxy:\n    baseUrl: {}\n    apiKey: \"exo-local-key\"\n    api: openai-completions\n    models:",
        yaml_quote(local_url)
    );
    for m in models.iter().take(write_limit(models, 60)) {
        let q = yaml_quote(m);
        let name = yaml_quote(&model_label(m));
        exo_block.push_str(&format!("\n      - id: {}\n        name: {}", q, name));
    }
    let updated_models =
        upsert_yaml_map_child(&existing_models, "providers", "exoproxy", &exo_block);
    atomic_write_file(&models_path, updated_models.as_bytes())
        .map_err(|e| format!("write omp models.yml failed: {}", e))?;

    let existing_cfg = read_optional_text(&config_path)?;
    let clean_cfg = existing_cfg
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let stripped = strip_yaml_top_key(
        &strip_yaml_top_key(&clean_cfg, "defaultProvider"),
        "defaultModel",
    );
    let mut cfg_out = format!(
        "defaultProvider: exoproxy\ndefaultModel: {}\n",
        yaml_quote(primary_model)
    );
    if !stripped.is_empty() {
        cfg_out.push_str(&stripped);
        cfg_out.push('\n');
    }
    atomic_write_file(&config_path, cfg_out.as_bytes())
        .map_err(|e| format!("write omp config.yml failed: {}", e))
}

fn wire_mcode(
    display_name: &str,
    local_url: &str,
    primary_model: &str,
    models: &[String],
) -> Result<(), String> {
    let path = mcode_config_path();
    let existing = read_optional_text(&path)?;
    let clean = existing
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let without_def = strip_yaml_top_key(&clean, "defaultModel");

    let mut exo_block = format!(
        "  exoproxy:\n    name: {}\n    kind: custom\n    enabled: true\n    api: openai-completions\n    options:\n      baseURL: {}\n      apiKey: \"exo-local-key\"\n    models:",
        yaml_quote(&format!("{} (Exo)", display_name)),
        yaml_quote(local_url)
    );
    for m in models.iter().take(write_limit(models, 60)) {
        exo_block.push_str(&format!(
            "\n      {}:\n        enabled: true",
            yaml_quote(m)
        ));
    }
    let with_provider =
        upsert_yaml_map_child(&without_def, "custom_provider", "exoproxy", &exo_block);
    let final_yaml = format!(
        "defaultModel: {}\n{}",
        yaml_quote(&format!("custom_provider:exoproxy/{}", primary_model)),
        with_provider
    );
    atomic_write_file(&path, final_yaml.as_bytes())
        .map_err(|e| format!("write mcode config.yaml failed: {}", e))
}

fn wire_kimi(local_url: &str, primary_model: &str, models: &[String]) -> Result<(), String> {
    let path = kimi_config_path();
    let existing = read_optional_text(&path)?;
    let clean = existing
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");

    let stripped = strip_toml_sections(
        &clean,
        &[
            r#"^\s*\[providers\.(?:"exoproxy"|exoproxy)\]"#,
            r#"^\s*\[models\."exoproxy/"#,
        ],
    );
    let with_default = set_toml_root_str(
        &stripped,
        "default_model",
        &format!("exoproxy/{}", primary_model),
    );

    let mut out = with_default.trim_end().to_string();
    out.push_str(&format!(
        "\n\n[providers.exoproxy]\ntype = \"openai\"\nbase_url = {}\napi_key = \"exo-local-key\"\n",
        toml_quote(local_url)
    ));
    for m in models.iter().take(write_limit(models, 40)) {
        let key = format!("exoproxy/{}", m);
        out.push_str(&format!(
            "\n[models.{}]\nprovider = \"exoproxy\"\nmodel = {}\nmax_context_size = 200000\n",
            toml_quote(&key),
            toml_quote(m)
        ));
    }
    let _: toml::Value = out
        .parse()
        .map_err(|e| format!("Invalid Kimi Code TOML: {}", e))?;
    atomic_write_file(&path, out.as_bytes())
        .map_err(|e| format!("write kimi config.toml failed: {}", e))
}

fn wire_agy(local_url: &str, primary_model: &str, models: &[String]) -> Result<(), String> {
    let path = agy_config_path();
    let mut root = read_json_obj(&path)?;
    root.insert(
        "gateway".to_string(),
        json!({
            "enabled": true,
            "url": local_url,
            "apiKey": "exo-local-key",
            "wireProtocol": "openai"
        }),
    );
    root.insert(
        "models".to_string(),
        json!({
            "default": primary_model,
            "available": models
        }),
    );
    write_json_obj(&path, &root)
}

fn wire_copilot(local_url: &str, primary_model: &str, models: &[String]) -> Result<(), String> {
    let prov_path = copilot_providers_path();
    let mut root = read_json_obj(&prov_path)?;

    let mut providers_arr = root
        .get("providers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let exo_provider = json!({
        "name": "exoproxy",
        "baseUrl": local_url,
        "apiKey": "exo-local-key",
        "wireApi": "completions"
    });
    let mut replaced = false;
    for p in providers_arr.iter_mut() {
        if p.get("name").and_then(Value::as_str) == Some("exoproxy") {
            *p = exo_provider.clone();
            replaced = true;
            break;
        }
    }
    if !replaced {
        providers_arr.push(exo_provider);
    }

    let mut models_arr: Vec<Value> = root
        .get("models")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|m| m.get("provider").and_then(Value::as_str) != Some("exoproxy"))
        .collect();
    for m in models {
        models_arr.push(json!({
            "id": m,
            "provider": "exoproxy"
        }));
    }

    root.insert("providers".to_string(), Value::Array(providers_arr));
    root.insert("models".to_string(), Value::Array(models_arr));
    write_json_obj(&prov_path, &root)?;

    let settings_path = copilot_settings_path();
    let mut settings = read_json_obj(&settings_path)?;
    settings.insert(
        "model".to_string(),
        json!(format!("exoproxy/{}", primary_model)),
    );
    write_json_obj(&settings_path, &settings)
}

fn wire_buddy_dir(
    dir: &Path,
    id_prefix: &str,
    display_name: &str,
    local_url: &str,
    primary_model: &str,
    models: &[String],
    write_settings: bool,
) -> Result<(), String> {
    let models_path = dir.join("models.json");
    let mut root = read_json_obj(&models_path)?;
    let mut arr: Vec<Value> = root
        .get("models")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|m| m.get("exoManaged").and_then(Value::as_bool) != Some(true))
        .collect();

    let chat_url = format!("{}/chat/completions", local_url.trim_end_matches('/'));
    for m in models {
        arr.push(json!({
            "id": format!("{}{}", id_prefix, m),
            "name": format!("{} (Exo)", model_label(m)),
            "vendor": display_name,
            "url": chat_url,
            "apiKey": "exo-local-key",
            "maxInputTokens": 128000,
            "maxOutputTokens": 16384,
            "supportsToolCall": true,
            "exoManaged": true
        }));
    }
    root.insert("models".to_string(), Value::Array(arr));
    write_json_obj(&models_path, &root)?;

    let settings_path = dir.join("settings.json");
    if write_settings || settings_path.exists() {
        let mut settings = read_json_obj(&settings_path)?;
        settings.insert(
            "model".to_string(),
            json!(format!("{}{}", id_prefix, primary_model)),
        );
        write_json_obj(&settings_path, &settings)?;
    }
    Ok(())
}

fn wire_workbuddy(
    display_name: &str,
    local_url: &str,
    primary_model: &str,
    models: &[String],
) -> Result<(), String> {
    for dir in workbuddy_dirs() {
        wire_buddy_dir(
            &dir,
            "exo:",
            display_name,
            local_url,
            primary_model,
            models,
            false,
        )?;
    }
    Ok(())
}

fn wire_codebuddy(
    display_name: &str,
    local_url: &str,
    primary_model: &str,
    models: &[String],
) -> Result<(), String> {
    wire_buddy_dir(
        &codebuddy_dir(),
        "custom-local:",
        display_name,
        local_url,
        primary_model,
        models,
        true,
    )
}

fn wire_zcode(display_name: &str, local_url: &str, models: &[String]) -> Result<(), String> {
    let path = zcode_provider_config_path();
    let mut root = read_json_obj(&path)?;
    root.entry("schemaVersion".to_string())
        .or_insert_with(|| json!(1));

    let cfg = ensure_obj(&mut root, "config");
    cfg.entry("modelConfigRules".to_string())
        .or_insert_with(|| json!({ "providerModelRules": [], "manualProviderModelRules": [] }));
    let pcr = ensure_obj(cfg, "providerConfigRules");
    let mut rules = pcr
        .get("providerRules")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let model_ids: Vec<Value> = models.iter().map(|m| json!(m)).collect();
    // ZCode checks the whole file at once: one unknown name or field here and it
    // drops every provider in it, the user's own too.
    let exo_rule = json!({
        "providerId": "exoproxy",
        "providerName": format!("{} (Exo)", display_name),
        "enabled": true,
        "config": {
            "group": "standard-personal",
            "access": { "type": "api-key", "apiKey": "exo-local-key" },
            "api": { "type": "openai-chat-completions", "baseUrl": local_url },
            "personalModelIds": model_ids.clone(),
            "modelOrder": model_ids
        }
    });

    let mut replaced = false;
    for r in rules.iter_mut() {
        if r.get("providerId").and_then(Value::as_str) == Some("exoproxy") {
            *r = exo_rule.clone();
            replaced = true;
            break;
        }
    }
    if !replaced {
        rules.push(exo_rule);
    }
    pcr.insert("providerRules".to_string(), Value::Array(rules));
    write_json_obj(&path, &root)
}

fn wire_qoder(
    display_name: &str,
    local_url: &str,
    primary_model: &str,
    models: &[String],
) -> Result<(), String> {
    for dir in qoder_dirs() {
        let path = dir.join("settings.json");
        let mut root = read_json_obj(&path)?;
        {
            let provs = ensure_obj(&mut root, "providers");
            let model_entries: Vec<Value> = models
                .iter()
                .map(|m| {
                    json!({
                        "model": m,
                        "contextWindow": 128000,
                        "maxOutputTokens": 16384,
                        "capabilities": { "tools": true, "vision": true }
                    })
                })
                .collect();
            provs.insert(
                "exoproxy".to_string(),
                json!({
                    "displayName": format!("{} (Exo)", display_name),
                    "protocol": "openai-responses",
                    "baseUrl": local_url,
                    "apiKey": "exo-local-key",
                    "model": primary_model,
                    "models": model_entries
                }),
            );
        }
        {
            let model_obj = ensure_obj(&mut root, "model");
            model_obj.insert(
                "name".to_string(),
                json!(format!("exoproxy/{}", primary_model)),
            );
        }
        write_json_obj(&path, &root)?;
    }
    Ok(())
}
