use crate::config::{
    base_local_url, claude_settings_path, codex_backup_path, codex_config_path,
    deepseek_config_path, extract_host, gemini_env_path, get_user_env_var, opencode_config_path,
    resolve_active_provider, save_config, set_user_env_var, trace_line, ProxyConfig,
};
use axum::http::HeaderMap;
use regex::Regex;
use serde_json::{json, Value};
use std::fs;
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;

const RESERVED_CODEX_IDS: &[&str] = &["openai", "ollama", "lmstudio"];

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

pub fn wire_codex(
    cfg: &mut ProxyConfig,
    target_pid: Option<&str>,
    via_proxy: bool,
    restart_app: bool,
) -> Result<String, String> {
    let Some((pid, entry_ref, display_name)) = resolve_active_provider(cfg, target_pid) else {
        return Err("Add a provider with an API key first.".to_string());
    };
    let entry = entry_ref.clone();

    let codex_pid = if via_proxy && RESERVED_CODEX_IDS.contains(&pid.to_lowercase().as_str()) {
        "exoproxy".to_string()
    } else {
        pid.clone()
    };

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
    } else {
        let credential = entry.primary_credential();
        if !credential.is_empty() {
            set_user_env_var(&env_key_name, crate::config::credential_token(credential));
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

    if !entry.default_model.trim().is_empty() {
        let dm = entry.default_model.trim();
        head = set_toml_root_key(&head, "model", &format!("\"{}\"", dm));
    } else {
        let cur_model = read_codex_root_value("model", "");
        if let Some(stripped) = cur_model.strip_suffix(":free") {
            if !stripped.trim().is_empty() {
                head = set_toml_root_key(&head, "model", &format!("\"{}\"", stripped.trim()));
            }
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
    let safe_name = display_name.replace('"', "\\\"");

    let mut extra_hdr_line = String::new();
    if !entry.extra_headers.is_empty() {
        let pairs: Vec<String> = entry
            .extra_headers
            .iter()
            .filter(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty())
            .map(|(k, v)| {
                format!(
                    "\"{}\" = \"{}\"",
                    k.replace('"', "\\\""),
                    v.replace('"', "\\\"")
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
        "[model_providers.{codex_pid}]\nname = \"{safe_name}\"\nbase_url = \"{target_url}\"\nenv_key = \"{env_key_name}\"\nwire_api = \"responses\"\n{ws_line}{extra_hdr_line}"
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

    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, clean.as_bytes()).map_err(|e| format!("write temp config.toml failed: {}", e))?;
    fs::rename(&tmp, &path).map_err(|e| format!("replace config.toml failed: {}", e))?;

    cfg.default_provider = pid.clone();
    let _ = save_config(cfg);

    let mode_label = if via_proxy { "Exo Proxy" } else { "Direct Relay" };
    trace_line(&format!(
        "WIRE_CODEX      | pid={:<11} | mode={:<12} | url={}",
        pid, mode_label, target_url
    ));

    if restart_app {
        restart_codex_desktop_app();
    }

    Ok(format!(
        "Activated {} via {} ({}).",
        display_name, mode_label, target_url
    ))
}

pub fn wire_opencode(cfg: &ProxyConfig, target_pid: Option<&str>) -> Result<String, String> {
    let Some((pid, _, display_name)) = resolve_active_provider(cfg, target_pid) else {
        return Err("Add a provider with an API key first.".to_string());
    };
    let local_url = format!("{}/p/{}/v1", base_local_url(), pid);
    let path = opencode_config_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create opencode dir failed: {}", e))?;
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
    let provs = data
        .as_object_mut()
        .unwrap()
        .entry("provider")
        .or_insert_with(|| json!({}));
    if !provs.is_object() {
        *provs = json!({});
    }
    provs.as_object_mut().unwrap().insert(
        "exoproxy".to_string(),
        json!({
            "npm": "@ai-sdk/openai-compatible",
            "name": format!("Exo Switch ({})", display_name),
            "options": {
                "baseURL": local_url,
                "apiKey": "exo-local-key"
            }
        }),
    );

    let tmp = path.with_extension("json.tmp");
    let body = serde_json::to_string_pretty(&data).map_err(|e| e.to_string())?;
    fs::write(&tmp, format!("{}\n", body)).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(format!("Wired OpenCode to {} ({}).", display_name, local_url))
}

pub fn wire_cli_env(cfg: &ProxyConfig, target_pid: Option<&str>) -> Result<String, String> {
    let Some((pid, _, display_name)) = resolve_active_provider(cfg, target_pid) else {
        return Err("Add a provider with an API key first.".to_string());
    };
    let local_url = format!("{}/p/{}/v1", base_local_url(), pid);
    set_user_env_var("OPENAI_BASE_URL", &local_url);
    set_user_env_var("OPENAI_API_KEY", "exo-local-key");
    set_user_env_var("EXO_PROXY_KEY", "exo-local-key");
    Ok(format!(
        "Set OPENAI_BASE_URL={} for {}.",
        local_url, display_name
    ))
}

pub fn restart_codex_desktop_app() {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        let ps_cmd = r#"
$procs = @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.ProcessName -match '^(?i)codex$' })
$exePath = $null
foreach ($proc in $procs) {
  if (-not $exePath) { try { $exePath = $proc.MainModule.FileName } catch {} }
}
foreach ($proc in $procs) {
  try { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue } catch {}
}
# Wait until all Codex processes fully exit (avoids Electron single-instance lock aborts)
for ($i = 0; $i -lt 15; $i++) {
  Start-Sleep -Milliseconds 200
  if (-not (Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.ProcessName -match '^(?i)codex$' })) { break }
}
Start-Sleep -Milliseconds 350

$launched = $false
$isWindowsApps = ($exePath -and ($exePath -match '(?i)\WindowsApps\'))

# 1. MSIX / Store App (must be launched via explorer.exe shell:AppsFolder\<AppID>, NOT WindowsApps .exe)
if ($isWindowsApps -or -not $exePath) {
  $startApp = Get-StartApps -ErrorAction SilentlyContinue | Where-Object {
    $_.AppID -match '(?i)OpenAI\.Codex' -or $_.Name -match '^(?i)Codex$'
  } | Select-Object -First 1
  if ($startApp -and $startApp.AppID) {
    Start-Process -FilePath 'explorer.exe' -ArgumentList ('shell:AppsFolder' + $startApp.AppID) -ErrorAction SilentlyContinue
    $launched = $true
  }
  if (-not $launched) {
    $pkg = Get-AppxPackage -Name '*Codex*' -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($pkg) {
      $appId = 'App'
      try {
        $manPath = Join-Path $pkg.InstallLocation 'AppxManifest.xml'
        if (Test-Path -LiteralPath $manPath) {
          [xml]$xml = Get-Content -LiteralPath $manPath -Raw
          $idNode = $xml.Package.Applications.Application | Select-Object -First 1
          if ($idNode -and $idNode.Id) { $appId = $idNode.Id }
        }
      } catch {}
      Start-Process -FilePath 'explorer.exe' -ArgumentList ('shell:AppsFolder' + $pkg.PackageFamilyName + '!' + $appId) -ErrorAction SilentlyContinue
      $launched = $true
    }
  }
}

# 2. Standalone non-WindowsApps desktop .exe
if (-not $launched -and $exePath -and -not $isWindowsApps -and (Test-Path -LiteralPath $exePath)) {
  Start-Process -FilePath $exePath -ErrorAction SilentlyContinue
  $launched = $true
}

# 3. Last-resort Start Menu shortcut fallback
if (-not $launched) {
  $lnk = Get-ChildItem -Path "$env:APPDATA\Microsoft\Windows\Start Menu\Programs","$env:ProgramData\Microsoft\Windows\Start Menu\Programs" -Recurse -Filter '*Codex*.lnk' -ErrorAction SilentlyContinue | Select-Object -First 1
  if ($lnk) {
    Start-Process -FilePath $lnk.FullName -ErrorAction SilentlyContinue
  }
}
"#;
        let _ = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", ps_cmd])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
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
            .map(|e| !e.base_url.trim().is_empty() && !e.keys.is_empty())
            .unwrap_or(false)
    };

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
        if !host.is_empty() && host != "127.0.0.1" && host != "localhost" {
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
    let tmp = path.with_extension("toml.restore");
    fs::copy(&backup, &tmp).map_err(|e| format!("copy backup failed: {}", e))?;
    fs::rename(&tmp, &path).map_err(|e| format!("restore config.toml failed: {}", e))?;
    trace_line("RESTORE_CODEX   | restored original ~/.codex/config.toml from backup");
    Ok("Restored original ~/.codex/config.toml from backup.".to_string())
}

pub fn wire_claude_code(cfg: &ProxyConfig, target_pid: Option<&str>) -> Result<String, String> {
    let Some((pid, _, display_name)) = resolve_active_provider(cfg, target_pid) else {
        return Err("Add a provider with an API key first.".to_string());
    };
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
    let env_obj = data
        .as_object_mut()
        .unwrap()
        .entry("env")
        .or_insert_with(|| json!({}));
    if !env_obj.is_object() {
        *env_obj = json!({});
    }
    let map = env_obj.as_object_mut().unwrap();
    map.insert("ANTHROPIC_BASE_URL".into(), json!(local_url));
    map.insert("ANTHROPIC_AUTH_TOKEN".into(), json!("exo-local-key"));

    let body = serde_json::to_string_pretty(&data).map_err(|e| e.to_string())?;
    crate::config::atomic_write_file(&path, format!("{}\n", body).as_bytes())
        .map_err(|e| format!("write claude settings failed: {}", e))?;
    trace_line(&format!("WIRE_CLAUDE     | pid={:<11} | url={}", pid, local_url));
    Ok(format!("Wired Claude Code to {} ({}).", display_name, local_url))
}

pub fn wire_gemini_cli(cfg: &ProxyConfig, target_pid: Option<&str>) -> Result<String, String> {
    let Some((pid, _, display_name)) = resolve_active_provider(cfg, target_pid) else {
        return Err("Add a provider with an API key first.".to_string());
    };
    // Gemini CLI puts `/v1beta/models/<model>:generateContent` after this, and
    // Exo Switch answers it in Gemini's own format whatever the provider speaks.
    let local_url = format!("{}/p/{}", base_local_url(), pid);
    let path = gemini_env_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create .gemini dir failed: {}", e))?;
    }
    let existing = fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = existing
        .lines()
        .filter(|l| {
            let t = l.trim();
            // Older versions pointed Gemini CLI at the OpenAI-compatible route,
            // which it cannot speak.
            !t.starts_with("OPENAI_BASE_URL=")
                && !t.starts_with("OPENAI_API_KEY=")
                && !t.starts_with("GOOGLE_GEMINI_BASE_URL=")
                && !t.starts_with("GEMINI_API_KEY=")
        })
        .map(|l| l.to_string())
        .collect();
    lines.push(format!("GOOGLE_GEMINI_BASE_URL={}", local_url));
    lines.push("GEMINI_API_KEY=exo-local-key".to_string());
    crate::config::atomic_write_file(&path, format!("{}\n", lines.join("\n")).as_bytes())
        .map_err(|e| format!("write ~/.gemini/.env failed: {}", e))?;
    trace_line(&format!("WIRE_GEMINI     | pid={:<11} | url={}", pid, local_url));
    Ok(format!("Wired Gemini CLI (~/.gemini/.env) to {} ({}).", display_name, local_url))
}

pub fn wire_deepseek_harness(cfg: &ProxyConfig, target_pid: Option<&str>) -> Result<String, String> {
    let Some((pid, _, display_name)) = resolve_active_provider(cfg, target_pid) else {
        return Err("Add a provider with an API key first.".to_string());
    };
    let local_url = format!("{}/p/{}/v1", base_local_url(), pid);
    let path = deepseek_config_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create .deepseek dir failed: {}", e))?;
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
    let map = data.as_object_mut().unwrap();
    map.insert("base_url".into(), json!(local_url));
    map.insert("api_key".into(), json!("exo-local-key"));

    let body = serde_json::to_string_pretty(&data).map_err(|e| e.to_string())?;
    crate::config::atomic_write_file(&path, format!("{}\n", body).as_bytes())
        .map_err(|e| format!("write deepseek config failed: {}", e))?;
    trace_line(&format!("WIRE_DEEPSEEK   | pid={:<11} | url={}", pid, local_url));
    Ok(format!("Wired DeepSeek Harness to {} ({}).", display_name, local_url))
}
