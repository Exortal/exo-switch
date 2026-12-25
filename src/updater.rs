//! Safe GitHub Releases auto-updater for Exo Switch (Windows & Linux).
//! - Checks GitHub Releases API with graceful offline & rate-limit fallbacks
//! - Restricts downloads strictly to GitHub release asset hosts
//! - Verifies executable/archive magic bytes and SHA-256 against `SHA256SUMS.txt`
//!   (pure Rust, zero extra crates); a download that cannot be verified is never installed
//! - On Windows: runs the release's installer silently (replaces proxy + window together)
//!   or swaps `exo-switch.exe` in place.
//! - On Linux: extracts the `.tar.gz` bundle (replaces `exo-switch` + `exo-switch-ui`
//!   together) or swaps the standalone ELF binary in place and restarts cleanly.

use crate::config::trace_line;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Serialize)]
pub struct UpdateCheckResult {
    pub ok: bool,
    pub state: String, // "update_available" | "up_to_date" | "not_configured" | "offline" | "rate_limited" | "no_releases" | "error"
    pub message: String,
    pub current_version: String,
    pub latest_version: String,
    pub repo: String,
    pub release_name: String,
    pub release_url: String,
    pub published_at: String,
    pub notes_preview: String,
    pub asset_name: String,
    pub asset_url: String,
    pub asset_size: u64,
    pub checksum_url: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ApplyUpdateReq {
    pub asset_url: String,
    pub asset_name: String,
    #[serde(default)]
    pub checksum_url: String,
    #[serde(default)]
    pub latest_version: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ApplyUpdateResult {
    pub ok: bool,
    pub status: String,
    pub message: String,
    pub version: String,
    pub checksum_verified: bool,
    pub sha256: String,
    pub staged_path: String,
    pub restarting: bool,
}

pub fn parse_semver(raw: &str) -> (u64, u64, u64) {
    let clean = raw
        .trim()
        .trim_start_matches(['v', 'V'])
        .split(['-', '+'])
        .next()
        .unwrap_or("");
    let mut parts = clean.split('.');
    let major = parts
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let minor = parts
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let patch = parts
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    (major, minor, patch)
}

pub fn is_valid_repo_slug(repo: &str) -> bool {
    let trimmed = repo.trim();
    let mut parts = trimmed.split('/');
    let Some(owner) = parts.next() else {
        return false;
    };
    let Some(name) = parts.next() else {
        return false;
    };
    if parts.next().is_some() || owner.is_empty() || name.is_empty() {
        return false;
    }
    let valid_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    owner.chars().all(valid_char) && name.chars().all(valid_char)
}

fn is_allowed_github_download_url(url: &str) -> bool {
    let u = url.trim();
    u.starts_with("https://github.com/")
        || u.starts_with("https://objects.githubusercontent.com/")
        || u.starts_with("https://release-assets.githubusercontent.com/")
        || u.starts_with("https://api.github.com/")
}

fn base_result(repo: &str, state: &str, message: String, ok: bool) -> UpdateCheckResult {
    UpdateCheckResult {
        ok,
        state: state.to_string(),
        message,
        current_version: APP_VERSION.to_string(),
        latest_version: APP_VERSION.to_string(),
        repo: repo.to_string(),
        release_name: String::new(),
        release_url: String::new(),
        published_at: String::new(),
        notes_preview: String::new(),
        asset_name: String::new(),
        asset_url: String::new(),
        asset_size: 0,
        checksum_url: String::new(),
    }
}

/// `ExoSwitch-Setup-v1.4.0.exe`: replaces the proxy and the window together on Windows.
fn is_installer(name: &str) -> bool {
    let low = name.to_lowercase();
    low.starts_with("exoswitch-setup") && low.ends_with(".exe")
}

/// `exo-switch-v2.0.2-linux-x64.tar.gz`: replaces `exo-switch` and `exo-switch-ui` together on Linux.
fn is_linux_bundle(name: &str, arch: &str) -> bool {
    let low = name.to_lowercase();
    if !(low.starts_with("exo-switch") && low.contains("linux") && low.ends_with(".tar.gz")) {
        return false;
    }
    match arch {
        "x86_64" => low.contains("x64") || low.contains("x86_64") || low.contains("amd64"),
        "aarch64" => low.contains("arm64") || low.contains("aarch64"),
        _ => false,
    }
}

fn is_linux_standalone(name: &str, arch: &str) -> bool {
    let low = name.to_lowercase();
    if low.ends_with(".exe") || low.ends_with(".zip") || low.ends_with(".tar.gz") || low.ends_with(".txt") || low.ends_with(".sha256") || low.contains("-ui") {
        return false;
    }
    if low == "exo-switch" {
        return true;
    }
    if !low.starts_with("exo-switch-linux-") {
        return false;
    }
    match arch {
        "x86_64" => low.ends_with("x64") || low.ends_with("x86_64") || low.ends_with("amd64"),
        "aarch64" => low.ends_with("arm64") || low.ends_with("aarch64"),
        _ => false,
    }
}

/// Platform-aware asset ranking; 0 is not usable.
fn asset_rank_for(name: &str, os: &str, arch: &str) -> u8 {
    let low = name.to_lowercase();
    match os {
        "windows" => match low.as_str() {
            n if is_installer(n) => 2,
            "exo-switch.exe" | "exoproxy.exe" => 1,
            _ => 0,
        },
        "linux" => {
            if is_linux_bundle(&low, arch) {
                2
            } else if is_linux_standalone(&low, arch) {
                1
            } else {
                0
            }
        }
        _ => 0,
    }
}

/// Which release file to update from on the current OS/arch; 0 is not usable.
fn asset_rank(name: &str) -> u8 {
    asset_rank_for(name, std::env::consts::OS, std::env::consts::ARCH)
}

pub async fn check_latest_release(client: &reqwest::Client, repo: &str) -> UpdateCheckResult {
    let repo_clean = repo.trim();
    if repo_clean.is_empty() || !is_valid_repo_slug(repo_clean) {
        return base_result(
            repo_clean,
            "not_configured",
            "Set your GitHub repository (owner/repo) in Wiring & Engine or EXO_SWITCH_REPO to enable auto-updates.".to_string(),
            true,
        );
    }

    let url = format!(
        "https://api.github.com/repos/{}/releases/latest",
        repo_clean
    );
    let mut req = client
        .get(&url)
        .timeout(Duration::from_secs(10))
        .header("User-Agent", format!("ExoSwitch/{}", APP_VERSION))
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28");

    if let Ok(tok) = std::env::var("GITHUB_TOKEN") {
        let t = tok.trim();
        if !t.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", t));
        }
    }

    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            return base_result(
                repo_clean,
                "offline",
                format!("Could not reach GitHub Releases (offline or network blocked): {}", e),
                false,
            );
        }
    };

    let status = resp.status().as_u16();
    if status == 403 || status == 429 {
        return base_result(
            repo_clean,
            "rate_limited",
            "GitHub API rate limit reached. Try again later or set GITHUB_TOKEN in your environment.".to_string(),
            false,
        );
    }
    if status == 404 {
        return base_result(
            repo_clean,
            "no_releases",
            format!("No published GitHub Releases found yet for '{}'.", repo_clean),
            true,
        );
    }
    if status != 200 {
        return base_result(
            repo_clean,
            "error",
            format!("GitHub Releases API returned HTTP {}.", status),
            false,
        );
    }

    let body: Value = match resp.json().await {
        Ok(v) => v,
        Err(e) => {
            return base_result(
                repo_clean,
                "error",
                format!("Invalid release metadata from GitHub: {}", e),
                false,
            );
        }
    };

    let tag = body
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let latest_ver = tag.trim_start_matches(['v', 'V']).to_string();
    let release_name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or(&tag)
        .trim()
        .to_string();
    let release_url = body
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let published_at = body
        .get("published_at")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let notes_raw = body
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let notes_preview: String = notes_raw.chars().take(1200).collect();

    let mut asset_name = String::new();
    let mut asset_url = String::new();
    let mut asset_size = 0u64;
    let mut checksum_url = String::new();

    if let Some(assets) = body.get("assets").and_then(|v| v.as_array()) {
        for a in assets {
            let name = a.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
            let dl = a
                .get("browser_download_url")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let sz = a.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
            let low = name.to_lowercase();

            if low.contains("sha256") && (low.ends_with(".txt") || low.ends_with(".sha256")) {
                checksum_url = dl.to_string();
            } else if asset_rank(&low) > asset_rank(&asset_name.to_lowercase()) {
                asset_name = name.to_string();
                asset_url = dl.to_string();
                asset_size = sz;
            }
        }
    }

    let cur_sem = parse_semver(APP_VERSION);
    let lat_sem = parse_semver(&latest_ver);
    // Versions before 1.4 replace only exo-switch.exe, which leaves the window
    // out; offer the same version's installer to complete the installation.
    let window_missing = cfg!(windows)
        && lat_sem == cur_sem
        && is_installer(&asset_name)
        && crate::overlay::window_exe().is_none();
    let is_newer = lat_sem > cur_sem || window_missing;

    UpdateCheckResult {
        ok: true,
        state: if is_newer {
            "update_available".to_string()
        } else {
            "up_to_date".to_string()
        },
        message: if window_missing {
            format!("The Exo Switch window is not installed yet. Install v{} to add it.", latest_ver)
        } else if is_newer {
            format!("Exo Switch v{} is available (you have v{}).", latest_ver, APP_VERSION)
        } else {
            format!("You are running the latest release (v{}).", APP_VERSION)
        },
        current_version: APP_VERSION.to_string(),
        latest_version: if latest_ver.is_empty() {
            APP_VERSION.to_string()
        } else {
            latest_ver
        },
        repo: repo_clean.to_string(),
        release_name,
        release_url,
        published_at,
        notes_preview,
        asset_name,
        asset_url,
        asset_size,
        checksum_url,
    }
}

pub async fn download_and_stage_update(
    client: &reqwest::Client,
    req: &ApplyUpdateReq,
) -> Result<ApplyUpdateResult, String> {
    if !is_allowed_github_download_url(&req.asset_url) {
        return Err("Refused update: download URL is not a verified GitHub Releases host.".to_string());
    }
    if !req.checksum_url.trim().is_empty() && !is_allowed_github_download_url(&req.checksum_url) {
        return Err("Refused update: checksum URL is not a verified GitHub Releases host.".to_string());
    }

    trace_line(&format!(
        "UPDATE_DOWNLOAD | ver={} | asset={}",
        req.latest_version, req.asset_name
    ));

    let resp = client
        .get(req.asset_url.trim())
        .timeout(Duration::from_secs(120))
        .header("User-Agent", format!("ExoSwitch/{}", APP_VERSION))
        .send()
        .await
        .map_err(|e| format!("Failed to download release binary: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!(
            "Release binary download returned HTTP {}.",
            resp.status().as_u16()
        ));
    }

    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("Failed reading release binary stream: {}", e))?;

    if bytes.len() < 64 * 1024 {
        return Err("Downloaded file is unexpectedly small; aborting update.".to_string());
    }
    let low_asset = req.asset_name.to_lowercase();
    if low_asset.ends_with(".exe") && !bytes.starts_with(b"MZ") {
        return Err("Downloaded file is not a valid Windows executable (missing PE header).".to_string());
    }
    if low_asset.ends_with(".tar.gz") && !bytes.starts_with(&[0x1f, 0x8b]) {
        return Err("Downloaded file is not a valid gzip tarball archive.".to_string());
    }
    if !low_asset.ends_with(".exe")
        && !low_asset.ends_with(".tar.gz")
        && !low_asset.ends_with(".zip")
        && !bytes.starts_with(b"\x7fELF")
    {
        return Err("Downloaded file is not a valid Linux ELF executable.".to_string());
    }

    let actual_sha = sha256_hex(&bytes);
    if req.checksum_url.trim().is_empty() {
        return Err("This release has no SHA256SUMS.txt, so the download cannot be verified. Update aborted.".to_string());
    }
    let sums = client
        .get(req.checksum_url.trim())
        .timeout(Duration::from_secs(15))
        .header("User-Agent", format!("ExoSwitch/{}", APP_VERSION))
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("Failed to fetch SHA256SUMS.txt: {}", e))?
        .text()
        .await
        .map_err(|e| format!("Failed to read SHA256SUMS.txt: {}", e))?;
    let Some(expected) = find_expected_sha256(&sums, &req.asset_name) else {
        return Err(format!("SHA256SUMS.txt does not list {}. Update aborted.", req.asset_name));
    };
    if !expected.eq_ignore_ascii_case(&actual_sha) {
        return Err(format!(
            "SHA-256 mismatch for {}: expected {}, got {}. Update aborted.",
            req.asset_name, expected, actual_sha
        ));
    }

    let target_exe = std::env::current_exe()
        .map_err(|e| format!("Could not resolve current executable path: {}", e))?;
    // The open window watches for this file and shows "updating" while it exists.
    let marker = PathBuf::from(format!("{}.new", target_exe.display()));
    let installer = is_installer(&req.asset_name);
    let linux_bundle = low_asset.ends_with(".tar.gz");
    let staged_path = if installer {
        fs::write(&marker, b"")
            .map_err(|e| format!("Failed to write to the install folder: {}", e))?;
        std::env::temp_dir().join(format!("ExoSwitch-Setup-{}.exe", std::process::id()))
    } else if linux_bundle {
        fs::write(&marker, b"")
            .map_err(|e| format!("Failed to write to the install folder: {}", e))?;
        std::env::temp_dir().join(format!("exo-switch-update-{}.tar.gz", std::process::id()))
    } else {
        marker
    };
    fs::write(&staged_path, &bytes)
        .map_err(|e| format!("Failed to stage update binary to {}: {}", staged_path.display(), e))?;

    trace_line(&format!(
        "UPDATE_STAGED   | ver={} | sha256={} | installer={} | bundle={}",
        req.latest_version, actual_sha, installer, linux_bundle
    ));

    #[cfg(windows)]
    {
        run_after_exit(&swap_script(&target_exe, &staged_path, installer, std::process::id()))?;
        return Ok(ApplyUpdateResult {
            ok: true,
            status: "applying".to_string(),
            message: format!(
                "Verified update v{} (SHA-256). Restarting Exo Switch...",
                req.latest_version
            ),
            version: req.latest_version.clone(),
            checksum_verified: true,
            sha256: actual_sha,
            staged_path: staged_path.to_string_lossy().to_string(),
            restarting: true,
        });
    }

    #[cfg(target_os = "linux")]
    {
        let headless = std::env::args().any(|a| a == "--headless" || a == "--background");
        run_after_exit_unix(&swap_script_unix(
            &target_exe,
            &staged_path,
            linux_bundle,
            std::process::id(),
            headless,
        ))?;
        return Ok(ApplyUpdateResult {
            ok: true,
            status: "applying".to_string(),
            message: format!(
                "Verified update v{} (SHA-256). Restarting Exo Switch...",
                req.latest_version
            ),
            version: req.latest_version.clone(),
            checksum_verified: true,
            sha256: actual_sha,
            staged_path: staged_path.to_string_lossy().to_string(),
            restarting: true,
        });
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Ok(ApplyUpdateResult {
            ok: true,
            status: "staged".to_string(),
            message: format!(
                "Update v{} downloaded and verified at {}. Replace binary manually to complete.",
                req.latest_version,
                staged_path.display()
            ),
            version: req.latest_version.clone(),
            checksum_verified: true,
            sha256: actual_sha,
            staged_path: staged_path.to_string_lossy().to_string(),
            restarting: false,
        })
    }
}

fn find_expected_sha256(sums_text: &str, asset_name: &str) -> Option<String> {
    let target = asset_name.trim().to_lowercase();
    for raw_line in sums_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(file_part) = parts.next() else {
            continue;
        };
        let clean_name = file_part.trim_start_matches('*').to_lowercase();
        if hash.len() == 64
            && hash.chars().all(|c| c.is_ascii_hexdigit())
            && (clean_name == target || clean_name.ends_with(&format!("/{}", target)))
        {
            return Some(hash.to_lowercase());
        }
    }
    None
}

/// Waits for this process to end, then installs. If the installer fails, the
/// version that is still in place is started again, so the proxy never stays down.
#[cfg_attr(not(windows), allow(dead_code))]
fn swap_script(target: &Path, staged: &Path, installer: bool, pid: u32) -> String {
    // A percent sign in a path would be read as a variable.
    let clean = |p: &Path| p.to_string_lossy().replace('"', "").replace('%', "%%");
    let install = if installer {
        // Closing and restarting Exo Switch is done by installer/ExoSwitch.iss.
        "for %%D in (\"%TARGET%\") do set \"DIR=%%~dpD\"\r\n\
         start \"\" /wait \"%STAGED%\" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /DIR=\"%DIR:~0,-1%\"\r\n\
         if errorlevel 1 start \"\" \"%TARGET%\"\r\n\
         del /F /Q \"%TARGET%.new\" \"%STAGED%\" >NUL 2>&1\r\n"
    } else {
        "move /Y \"%STAGED%\" \"%TARGET%\" >NUL 2>&1\r\n\
         if exist \"%TARGET%\" start \"\" \"%TARGET%\"\r\n"
    };
    format!(
        "@echo off\r\n\
         chcp 65001 >NUL\r\n\
         setlocal\r\n\
         set \"TARGET={target}\"\r\n\
         set \"STAGED={staged}\"\r\n\
         for /L %%i in (1,1,40) do (\r\n\
           tasklist /FI \"PID eq {pid}\" 2>NUL | find /I \"{pid}\" >NUL\r\n\
           if errorlevel 1 goto swap\r\n\
           ping -n 1 -w 250 127.0.0.1 >NUL\r\n\
         )\r\n\
         :swap\r\n\
         {install}\
         del /F /Q \"%~f0\" >NUL 2>&1\r\n",
        target = clean(target),
        staged = clean(staged),
    )
}

#[cfg(windows)]
fn run_after_exit(script: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let path = std::env::temp_dir().join(format!("exo-switch-update-{}.cmd", std::process::id()));
    fs::write(&path, script)
        .map_err(|e| format!("Failed to write updater helper script: {}", e))?;
    std::process::Command::new("cmd.exe")
        .args(["/C", &path.to_string_lossy()])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("Failed to launch updater swap script: {}", e))?;
    Ok(())
}

/// POSIX shell swap helper for Linux: waits for the exiting PID, installs the
/// verified bundle or ELF binary atomically, and relaunches Exo Switch.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn swap_script_unix(
    target: &Path,
    staged: &Path,
    bundle: bool,
    pid: u32,
    headless: bool,
) -> String {
    let sh_quote = |p: &Path| format!("'{}'", p.to_string_lossy().replace('\'', "'\\''"));
    let target_q = sh_quote(target);
    let staged_q = sh_quote(staged);
    let target_dir = target.parent().unwrap_or_else(|| Path::new("."));
    let dir_q = sh_quote(target_dir);
    let marker_path = PathBuf::from(format!("{}.new", target.display()));
    let marker_q = sh_quote(&marker_path);
    let launch_flag = if headless { " --headless" } else { "" };

    let install = if bundle {
        "TMPDIR=$(mktemp -d)\n\
         if tar -xzf \"$STAGED\" -C \"$TMPDIR\" 2>/dev/null; then\n\
           NEW_BIN=$(find \"$TMPDIR\" -maxdepth 3 -type f -name 'exo-switch' | head -n 1)\n\
           NEW_UI=$(find \"$TMPDIR\" -maxdepth 3 -type f -name 'exo-switch-ui' | head -n 1)\n\
           if [ -n \"$NEW_BIN\" ]; then\n\
             chmod 0755 \"$NEW_BIN\" && mv -f \"$NEW_BIN\" \"$TARGET\"\n\
           fi\n\
           if [ -n \"$NEW_UI\" ]; then\n\
             chmod 0755 \"$NEW_UI\" && mv -f \"$NEW_UI\" \"$DIR/exo-switch-ui\"\n\
           fi\n\
         fi\n\
         rm -rf \"$TMPDIR\" \"$STAGED\" \"$MARKER\"\n"
    } else {
        "chmod 0755 \"$STAGED\" && mv -f \"$STAGED\" \"$TARGET\"\n\
         rm -f \"$MARKER\"\n"
    };

    format!(
        "#!/bin/sh\n\
         TARGET={target_q}\n\
         DIR={dir_q}\n\
         STAGED={staged_q}\n\
         MARKER={marker_q}\n\
         i=0\n\
         while [ \"$i\" -lt 40 ]; do\n\
           if ! kill -0 {pid} 2>/dev/null; then break; fi\n\
           sleep 0.25\n\
           i=$((i + 1))\n\
         done\n\
         {install}\
         if [ -x \"$TARGET\" ]; then\n\
           nohup \"$TARGET\"{launch_flag} >/dev/null 2>&1 &\n\
         fi\n\
         rm -f \"$0\"\n"
    )
}

#[cfg(target_os = "linux")]
fn run_after_exit_unix(script: &str) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::CommandExt;

    let path = std::env::temp_dir().join(format!("exo-switch-update-{}.sh", std::process::id()));
    fs::write(&path, script)
        .map_err(|e| format!("Failed to write updater helper script: {}", e))?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("Failed to mark updater helper script executable: {}", e))?;
    std::process::Command::new("/bin/sh")
        .arg(&path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("Failed to launch updater swap script: {}", e))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Pure-Rust RFC 6234 SHA-256 (zero external crate dependencies)
// ---------------------------------------------------------------------------
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0x00);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for chunk in padded.chunks_exact(64) {
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut out, "{:08x}", word);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_prefers_the_installer_and_ignores_other_programs() {
        let pick_for = |names: &[&str], os: &str, arch: &str| {
            names
                .iter()
                .copied()
                .filter(|n| asset_rank_for(n, os, arch) > 0)
                .max_by_key(|n| asset_rank_for(n, os, arch))
                .map(str::to_string)
        };
        assert_eq!(
            pick_for(
                &["exo-switch.exe", "exoswitch-setup-v1.5.0.exe", "a.zip"],
                "windows",
                "x86_64"
            )
            .as_deref(),
            Some("exoswitch-setup-v1.5.0.exe")
        );
        assert_eq!(
            pick_for(&["exo-switch-ui.exe", "exo-switch.exe"], "windows", "x86_64").as_deref(),
            Some("exo-switch.exe")
        );
        assert_eq!(
            pick_for(&["other.exe", "exo-switch-ui.exe"], "windows", "x86_64"),
            None
        );
        assert!(is_installer("ExoSwitch-Setup-v1.4.0.exe"));

        // Linux x86_64 prefers the full tar.gz bundle over standalone ELF, and ignores Windows/arm64 assets.
        assert_eq!(
            pick_for(
                &[
                    "ExoSwitch-Setup-v2.0.3.exe",
                    "exo-switch-linux-x64",
                    "exo-switch-v2.0.3-linux-x64.tar.gz",
                    "exo-switch-v2.0.3-linux-arm64.tar.gz",
                ],
                "linux",
                "x86_64"
            )
            .as_deref(),
            Some("exo-switch-v2.0.3-linux-x64.tar.gz")
        );
        assert_eq!(
            pick_for(
                &["exo-switch-ui", "exo-switch-linux-x64"],
                "linux",
                "x86_64"
            )
            .as_deref(),
            Some("exo-switch-linux-x64")
        );
        assert_eq!(
            pick_for(&["ExoSwitch-Setup-v2.0.3.exe", "exo-switch.exe"], "linux", "x86_64"),
            None
        );
    }

    #[test]
    fn installer_script_installs_in_place_and_recovers() {
        let s = swap_script(Path::new(r"C:\Users\a 50% b\ExoSwitch\exo-switch.exe"), Path::new(r"C:\T\s.exe"), true, 42);
        assert!(s.contains("set \"TARGET=C:\\Users\\a 50%% b\\ExoSwitch\\exo-switch.exe\"\r\n"));
        assert!(s.contains("/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /DIR=\"%DIR:~0,-1%\"\r\n"));
        assert!(s.contains("if errorlevel 1 start \"\" \"%TARGET%\"\r\n"));
        assert!(!s.contains("move /Y") && s.lines().all(|l| !l.starts_with(' ')));
    }

    #[test]
    fn unix_swap_script_quotes_paths_and_replaces_bundle_safely() {
        let s = swap_script_unix(
            Path::new("/home/user's dir/.local/lib/exo-switch/exo-switch"),
            Path::new("/tmp/exo-switch-update-42.tar.gz"),
            true,
            42,
            true,
        );
        assert!(s.starts_with("#!/bin/sh\n"));
        assert!(s.contains("TARGET='/home/user'\\''s dir/.local/lib/exo-switch/exo-switch'\n"));
        assert!(s.contains("tar -xzf \"$STAGED\""));
        assert!(s.contains("exo-switch-ui"));
        assert!(s.contains("nohup \"$TARGET\" --headless"));
    }
}
