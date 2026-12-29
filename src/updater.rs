//! Safe GitHub Releases auto-updater for Exo Switch (Windows & Linux).
//! - Checks GitHub Releases API with graceful offline & rate-limit fallbacks
//!   (falls back to `/releases/latest` redirect + `SHA256SUMS.txt` on 403/429)
//! - Uses a dedicated HTTPS-only updater client that strictly validates every
//!   cross-origin GitHub release asset redirect (`github.com` -> `objects.githubusercontent.com`)
//! - Installs only newer official stable releases for the running OS and architecture
//! - Streams downloads with a 200 MiB safety cap and live SSE progress events
//! - Verifies executable/archive magic bytes and SHA-256 against `SHA256SUMS.txt`
//!   after GitHub CLI verifies the release workflow and tag of the manifest attestation
//! - On Windows: prefers Inno Setup installer for Inno installs and portable `.zip`
//!   for portable folders (updating both `exo-switch.exe` and `exo-switch-ui.exe`)
//! - On Linux: extracts the `.tar.gz` bundle (replaces `exo-switch` + `exo-switch-ui`
//!   together) or swaps the standalone ELF binary atomically and restarts cleanly.

use crate::config::trace_line;
use crate::proxy::AppState;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

/// The release this build is based on. Updates are compared with it.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
/// What this build calls itself, as in CHANGELOG.md.
pub const BUILD_NAME: &str = "A1";
const PUBLISHER: &str = "Exortal/exo-switch";
const MAX_MANIFEST_BYTES: usize = 256 * 1024;
const MAX_UPDATE_BYTES: usize = 200 * 1024 * 1024;
static APPLY_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

struct ApplyGuard;
impl ApplyGuard {
    fn acquire() -> Option<Self> {
        APPLY_IN_FLIGHT
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| Self)
    }
}
impl Drop for ApplyGuard {
    fn drop(&mut self) {
        APPLY_IN_FLIGHT.store(false, Ordering::SeqCst);
    }
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
enum WindowsUpdateKind {
    Installer,
    ZipBundle,
    StandaloneExe,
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
    if owner == "." || owner == ".." || name == "." || name == ".." {
        return false;
    }
    let valid_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    owner.chars().all(valid_char) && name.chars().all(valid_char)
}

fn is_safe_asset_name(name: &str) -> bool {
    let n = name.trim();
    !n.is_empty()
        && n.len() <= 160
        && !n.contains("..")
        && !n.contains(['/', '\\', '\0'])
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

fn is_allowed_github_download_host(url: &reqwest::Url) -> bool {
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    matches!(
        host.to_ascii_lowercase().as_str(),
        "github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "github-releases.githubusercontent.com"
    )
}

#[cfg(test)]
fn is_allowed_github_download_url(raw: &str) -> bool {
    reqwest::Url::parse(raw.trim())
        .map(|u| is_allowed_github_download_host(&u))
        .unwrap_or(false)
}

/// The same strict contract drives the dashboard button and the apply endpoint.
/// A configured fork can supply release notes, not a new installation authority.
fn validate_release(
    repo: &str,
    version: &str,
    name: &str,
    url: &str,
    sums: &str,
    os: &str,
    arch: &str,
) -> Result<(), &'static str> {
    if !repo.eq_ignore_ascii_case(PUBLISHER) {
        return Err("Only official Exortal/exo-switch releases can be installed in the app.");
    }
    let (major, minor, patch) = parse_semver(version);
    if format!("{major}.{minor}.{patch}") != version
        || (major, minor, patch) <= parse_semver(APP_VERSION)
    {
        return Err(
            "Choose a newer stable release; reinstalls and downgrades must be done manually.",
        );
    }
    let supported = match (os, arch) {
        ("windows", "x86_64") => {
            name == "exo-switch.exe"
                || name == format!("ExoSwitch-Setup-v{version}.exe")
                || name == format!("exo-switch-v{version}-windows-x64.zip")
        }
        ("linux", "x86_64") => {
            name == "exo-switch-linux-x64"
                || name == format!("exo-switch-v{version}-linux-x64.tar.gz")
        }
        _ => false,
    };
    if !supported {
        return Err("Release asset does not match this version, platform and architecture.");
    }
    let prefix = format!("https://github.com/{PUBLISHER}/releases/download/v{version}/");
    if url != format!("{prefix}{name}") || sums != format!("{prefix}SHA256SUMS.txt") {
        return Err("Release and checksum URLs must match the official repository, tag and files.");
    }
    Ok(())
}

async fn read_metadata(mut response: reqwest::Response, limit: usize) -> Result<String, String> {
    let mut data = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Could not read release metadata.")?
    {
        if chunk.len() > limit - data.len() {
            return Err("Release metadata exceeds the allowed size.".into());
        }
        data.extend_from_slice(&chunk);
    }
    String::from_utf8(data).map_err(|_| "Release metadata is not valid UTF-8.".into())
}

fn verifier_args(version: &str) -> Vec<String> {
    vec![
        "attestation".into(),
        "verify".into(),
        "SHA256SUMS.txt".into(),
        "--hostname".into(),
        "github.com".into(),
        "--repo".into(),
        PUBLISHER.into(),
        "--signer-workflow".into(),
        format!("{PUBLISHER}/.github/workflows/release.yml"),
        "--source-ref".into(),
        format!("refs/tags/v{version}"),
        "--deny-self-hosted-runners".into(),
    ]
}

/// Verify the exact bytes we parse, not a second copy downloaded by the verifier.
/// The CLI handles trusted roots and GitHub's attestation format. Never fall back
/// to a checksum alone when it is missing, unauthenticated or too old.
async fn verify_provenance(sums: &str, version: &str) -> Result<(), String> {
    use std::process::Stdio;

    let gh = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .filter(|path| path.is_absolute())
        .map(|path| path.join(if cfg!(windows) { "gh.exe" } else { "gh" }))
        .find(|path| path.is_file())
        .ok_or("Install a current GitHub CLI (gh) to verify updates, or download manually.")?;
    let dir = tempfile::tempdir().map_err(|_| "Cannot create the verification directory.")?;
    fs::write(dir.path().join("SHA256SUMS.txt"), sums.as_bytes())
        .map_err(|_| "Cannot stage the checksum manifest for verification.")?;
    let mut command = tokio::process::Command::new(gh);
    command
        .current_dir(dir.path())
        .args(verifier_args(version))
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let status = tokio::time::timeout(Duration::from_secs(45), command.status())
        .await
        .map_err(|_| "GitHub attestation verification timed out. No update was installed.")?
        .map_err(|_| "Cannot run GitHub CLI to verify release provenance.")?;
    if !status.success() {
        return Err("Release attestation could not be verified. Check gh version, sign-in and connectivity or download manually. No update was installed.".into());
    }
    Ok(())
}

fn sanitize_release_html_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Ok(url) = reqwest::Url::parse(trimmed) {
        if url.scheme() == "https"
            && url
                .host_str()
                .is_some_and(|h| h.eq_ignore_ascii_case("github.com"))
            && url.username().is_empty()
            && url.password().is_none()
        {
            return url.to_string();
        }
    }
    String::new()
}

/// Dedicated updater HTTP client: allows GitHub's cross-origin 302 redirects
/// (`github.com` -> `objects.githubusercontent.com` / `release-assets.githubusercontent.com`)
/// while strictly validating every hop against our HTTPS host allowlist.
fn updater_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        let policy = reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 6 {
                return attempt.error("too many redirects");
            }
            if is_allowed_github_download_host(attempt.url()) {
                attempt.follow()
            } else {
                attempt.error("blocked redirect to untrusted host")
            }
        });
        reqwest::Client::builder()
            .https_only(true)
            .connect_timeout(Duration::from_secs(15))
            .redirect(policy)
            .build()
            .expect("build updater HTTP client")
    })
}

fn no_redirect_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .https_only(true)
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("build no-redirect updater HTTP client")
    })
}

/// Marker file watched by `exo-switch-ui` during restart/update; cleared on clean startup.
pub fn updating_marker_path(target_exe: &Path) -> PathBuf {
    target_exe
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("exo-switch.updating")
}

/// Clears any leftover update marker once the new process has bound its listener.
pub fn clear_updating_marker() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = fs::remove_file(updating_marker_path(&exe));
        let legacy = PathBuf::from(format!("{}.new", exe.display()));
        if fs::metadata(&legacy).is_ok_and(|m| m.len() == 0) {
            let _ = fs::remove_file(legacy);
        }
    }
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

/// `ExoSwitch-Setup-v2.0.3.exe`: Inno Setup installer on Windows.
fn is_installer(name: &str) -> bool {
    let low = name.to_lowercase();
    low.starts_with("exoswitch-setup") && low.ends_with(".exe")
}

/// `exo-switch-v2.0.3-windows-x64.zip`: portable Windows bundle with proxy + UI.
fn is_windows_zip(name: &str, arch: &str) -> bool {
    let low = name.to_lowercase();
    if !(low.starts_with("exo-switch") && low.contains("windows") && low.ends_with(".zip")) {
        return false;
    }
    match arch {
        "x86_64" => low.contains("x64") || low.contains("x86_64") || low.contains("amd64"),
        "aarch64" => low.contains("arm64") || low.contains("aarch64"),
        _ => false,
    }
}

/// `exo-switch-v2.0.3-linux-x64.tar.gz`: replaces `exo-switch` and `exo-switch-ui` together on Linux.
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
    if low.ends_with(".exe")
        || low.ends_with(".zip")
        || low.ends_with(".tar.gz")
        || low.ends_with(".txt")
        || low.ends_with(".sha256")
        || low.contains("-ui")
    {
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

/// Detects whether this Windows binary lives in an Inno Setup installation directory.
fn is_inno_install() -> bool {
    #[cfg(windows)]
    {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("unins000.exe").is_file()))
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Platform-aware asset ranking; 0 is not usable.
fn asset_rank_for(name: &str, os: &str, arch: &str, windows_inno: bool) -> u8 {
    if !is_safe_asset_name(name) {
        return 0;
    }
    let low = name.to_lowercase();
    match os {
        "windows" => {
            if is_installer(&low) {
                if windows_inno {
                    3
                } else {
                    1
                }
            } else if is_windows_zip(&low, arch) {
                if windows_inno {
                    2
                } else {
                    3
                }
            } else if matches!(low.as_str(), "exo-switch.exe" | "exoproxy.exe") {
                if windows_inno {
                    1
                } else {
                    2
                }
            } else {
                0
            }
        }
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
    asset_rank_for(
        name,
        std::env::consts::OS,
        std::env::consts::ARCH,
        is_inno_install(),
    )
}

fn build_check_result(
    repo_clean: &str,
    latest_ver: String,
    release_name: String,
    release_url: String,
    published_at: String,
    notes_preview: String,
    asset_name: String,
    asset_url: String,
    asset_size: u64,
    checksum_url: String,
) -> UpdateCheckResult {
    let cur_sem = parse_semver(APP_VERSION);
    let lat_sem = parse_semver(&latest_ver);
    if latest_ver.is_empty() || lat_sem == (0, 0, 0) {
        return base_result(
            repo_clean,
            "error",
            "GitHub returned an unparseable release version.".to_string(),
            false,
        );
    }
    let is_newer = lat_sem > cur_sem;
    let has_auto_asset = validate_release(
        repo_clean,
        &latest_ver,
        &asset_name,
        &asset_url,
        &checksum_url,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
    .is_ok();
    let message = if is_newer && !has_auto_asset {
        format!(
            "Exo Switch v{} is available (you have Version {}), but no verified prebuilt asset for {}/{} was found. Download manually from GitHub.",
            latest_ver,
            BUILD_NAME,
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    } else if is_newer {
        format!(
            "Exo Switch v{} is available (you have Version {}).",
            latest_ver, BUILD_NAME
        )
    } else {
        format!("You are running Version {BUILD_NAME}. There is no newer release.")
    };

    UpdateCheckResult {
        ok: true,
        state: if is_newer {
            "update_available".to_string()
        } else {
            "up_to_date".to_string()
        },
        message,
        current_version: APP_VERSION.to_string(),
        latest_version: latest_ver,
        repo: repo_clean.to_string(),
        release_name,
        release_url: sanitize_release_html_url(&release_url),
        published_at,
        notes_preview,
        asset_name,
        asset_url: if has_auto_asset {
            asset_url
        } else {
            String::new()
        },
        asset_size,
        checksum_url: if has_auto_asset {
            checksum_url
        } else {
            String::new()
        },
    }
}

/// Fallback when GitHub API returns 403/429 (60 req/hr unauthenticated limit):
/// resolves the latest tag via `https://github.com/{repo}/releases/latest` 302 Location,
/// then fetches `SHA256SUMS.txt` to discover verified release assets without API quota.
async fn check_latest_release_via_redirect(repo_clean: &str) -> Option<UpdateCheckResult> {
    let latest_url = format!("https://github.com/{repo_clean}/releases/latest");
    let resp = no_redirect_client()
        .get(&latest_url)
        .timeout(Duration::from_secs(10))
        .header("User-Agent", format!("ExoSwitch/{APP_VERSION}"))
        .send()
        .await
        .ok()?;
    if !resp.status().is_redirection() {
        return None;
    }
    let loc = resp.headers().get("location")?.to_str().ok()?.trim();
    let (_, tag_raw) = loc.rsplit_once("/releases/tag/")?;
    let tag = tag_raw.split(['?', '#']).next()?.trim();
    if tag.is_empty() || tag.contains(['/', '\\']) {
        return None;
    }
    let latest_ver = tag.trim_start_matches(['v', 'V']).to_string();
    let checksum_url =
        format!("https://github.com/{repo_clean}/releases/download/{tag}/SHA256SUMS.txt");
    let mut asset_name = String::new();
    let mut asset_url = String::new();
    let mut verified_checksum_url = String::new();

    if let Ok(sum_resp) = updater_client()
        .get(&checksum_url)
        .timeout(Duration::from_secs(12))
        .header("User-Agent", format!("ExoSwitch/{APP_VERSION}"))
        .send()
        .await
    {
        if sum_resp.status().is_success() {
            if let Ok(sums_text) = read_metadata(sum_resp, MAX_MANIFEST_BYTES).await {
                verified_checksum_url = checksum_url;
                for name in list_checksum_asset_names(&sums_text) {
                    if asset_rank(&name) > asset_rank(&asset_name) {
                        asset_url = format!(
                            "https://github.com/{repo_clean}/releases/download/{tag}/{name}"
                        );
                        asset_name = name;
                    }
                }
            }
        }
    }

    Some(build_check_result(
        repo_clean,
        latest_ver,
        format!("Exo Switch {tag}"),
        format!("https://github.com/{repo_clean}/releases/tag/{tag}"),
        String::new(),
        String::new(),
        asset_name,
        asset_url,
        0,
        verified_checksum_url,
    ))
}

pub async fn check_latest_release(client: &reqwest::Client, repo: &str) -> UpdateCheckResult {
    let repo_clean = repo.trim();
    if repo_clean.is_empty() || !is_valid_repo_slug(repo_clean) {
        return base_result(
            repo_clean,
            "not_configured",
            "Set your GitHub repository (owner/repo) under Settings > Startup and updates, or in EXO_SWITCH_REPO, to enable auto-updates.".to_string(),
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
                format!(
                    "Could not reach GitHub Releases (offline or network blocked): {}",
                    e
                ),
                false,
            );
        }
    };

    let status = resp.status().as_u16();
    if status == 403 || status == 429 {
        if let Some(fallback) = check_latest_release_via_redirect(repo_clean).await {
            return fallback;
        }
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
            format!(
                "No published GitHub Releases found yet for '{}'.",
                repo_clean
            ),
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

    let body: Value = match read_metadata(resp, 2 * 1024 * 1024)
        .await
        .and_then(|s| serde_json::from_str(&s).map_err(|e| e.to_string()))
    {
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

    if body.get("draft").and_then(Value::as_bool) == Some(true)
        || body.get("prerelease").and_then(Value::as_bool) == Some(true)
    {
        return base_result(
            repo_clean,
            "up_to_date",
            format!("You are running Version {BUILD_NAME}. There is no newer stable release."),
            true,
        );
    }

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
    let notes_preview: String = notes_raw.chars().take(1800).collect();

    let mut asset_name = String::new();
    let mut asset_url = String::new();
    let mut asset_size = 0u64;
    let mut checksum_url = String::new();
    let mut checksum_exact = false;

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

            if low == "sha256sums.txt" {
                checksum_url = dl.to_string();
                checksum_exact = true;
            } else if !checksum_exact
                && low.contains("sha256")
                && (low.ends_with(".txt") || low.ends_with(".sha256"))
            {
                checksum_url = dl.to_string();
            } else if asset_rank(name) > asset_rank(&asset_name) {
                asset_name = name.to_string();
                asset_url = dl.to_string();
                asset_size = sz;
            }
        }
    }

    build_check_result(
        repo_clean,
        latest_ver,
        release_name,
        release_url,
        published_at,
        notes_preview,
        asset_name,
        asset_url,
        asset_size,
        checksum_url,
    )
}

fn emit_progress(state: &AppState, phase: &str, bytes: u64, total: u64, message: &str) {
    state.emit_event(
        "update_progress",
        json!({
            "phase": phase,
            "bytes": bytes,
            "total": total,
            "message": message,
        }),
    );
}

pub async fn download_and_stage_update(
    state: &AppState,
    configured_repo: &str,
    req: &ApplyUpdateReq,
) -> Result<ApplyUpdateResult, String> {
    let Some(_guard) = ApplyGuard::acquire() else {
        return Err("An update is already in progress.".to_string());
    };
    let result = download_and_stage_update_inner(state, configured_repo, req).await;
    if let Err(ref msg) = result {
        emit_progress(state, "error", 0, 0, msg);
    }
    if result.as_ref().is_ok_and(|r| r.restarting) {
        // Keep APPLY_IN_FLIGHT locked until process exits so no second apply starts during the 650ms window.
        std::mem::forget(_guard);
    }
    result
}

async fn download_and_stage_update_inner(
    state: &AppState,
    configured_repo: &str,
    req: &ApplyUpdateReq,
) -> Result<ApplyUpdateResult, String> {
    validate_release(
        configured_repo,
        &req.latest_version,
        &req.asset_name,
        &req.asset_url,
        &req.checksum_url,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )?;
    emit_progress(
        state,
        "verifying",
        0,
        0,
        "Checking publisher and release tag with GitHub CLI...",
    );
    let dl_client = updater_client();
    let sums_resp = dl_client
        .get(req.checksum_url.trim())
        .timeout(Duration::from_secs(20))
        .header("User-Agent", format!("ExoSwitch/{}", APP_VERSION))
        .send()
        .await
        .map_err(|e| format!("Failed to fetch SHA256SUMS.txt: {}", e))?;
    if !sums_resp.status().is_success() {
        return Err(format!(
            "Failed to fetch SHA256SUMS.txt (HTTP {}).",
            sums_resp.status().as_u16()
        ));
    }
    if !is_allowed_github_download_host(sums_resp.url()) {
        return Err("Refused update: checksum redirect host is not trusted.".to_string());
    }
    let sums = read_metadata(sums_resp, MAX_MANIFEST_BYTES).await?;
    verify_provenance(&sums, &req.latest_version).await?;
    let Some(expected) = find_expected_sha256(&sums, &req.asset_name) else {
        return Err(format!(
            "SHA256SUMS.txt does not list {}. Update aborted.",
            req.asset_name
        ));
    };

    trace_line(&format!(
        "UPDATE_DOWNLOAD | ver={} | asset={}",
        req.latest_version, req.asset_name
    ));
    emit_progress(
        state,
        "downloading",
        0,
        0,
        &format!("Downloading {}...", req.asset_name),
    );

    let resp = dl_client
        .get(req.asset_url.trim())
        .timeout(Duration::from_secs(180))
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
    if !is_allowed_github_download_host(resp.url()) {
        return Err(
            "Refused update: final download host is not an allowed GitHub host.".to_string(),
        );
    }

    let total_bytes = resp.content_length().unwrap_or(0);
    if total_bytes as usize > MAX_UPDATE_BYTES {
        return Err("Release asset exceeds maximum allowed size (200 MB).".to_string());
    }

    let mut bytes = Vec::with_capacity((total_bytes as usize).min(32 * 1024 * 1024));
    let mut stream = resp.bytes_stream();
    let mut last_emit = std::time::Instant::now();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("Failed reading release binary stream: {}", e))?;
        if bytes.len() + chunk.len() > MAX_UPDATE_BYTES {
            return Err("Release asset exceeded maximum allowed size (200 MB).".to_string());
        }
        bytes.extend_from_slice(&chunk);
        if last_emit.elapsed() >= Duration::from_millis(120) {
            emit_progress(
                state,
                "downloading",
                bytes.len() as u64,
                total_bytes,
                &format!("Downloading {}...", req.asset_name),
            );
            last_emit = std::time::Instant::now();
        }
    }
    emit_progress(
        state,
        "verifying",
        bytes.len() as u64,
        total_bytes.max(bytes.len() as u64),
        "Verifying SHA-256 checksum...",
    );

    if bytes.len() < 64 * 1024 {
        return Err("Downloaded file is unexpectedly small; aborting update.".to_string());
    }
    let low_asset = req.asset_name.to_lowercase();
    if low_asset.ends_with(".exe") && !bytes.starts_with(b"MZ") {
        return Err(
            "Downloaded file is not a valid Windows executable (missing PE header).".to_string(),
        );
    }
    if low_asset.ends_with(".zip") && !bytes.starts_with(b"PK\x03\x04") {
        return Err("Downloaded file is not a valid ZIP archive.".to_string());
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
    if !expected.eq_ignore_ascii_case(&actual_sha) {
        return Err(format!(
            "SHA-256 mismatch for {}: expected {}, got {}. Update aborted.",
            req.asset_name, expected, actual_sha
        ));
    }

    emit_progress(
        state,
        "staging",
        bytes.len() as u64,
        bytes.len() as u64,
        "SHA-256 verified. Staging update...",
    );

    let target_exe = std::env::current_exe()
        .map_err(|e| format!("Could not resolve current executable path: {}", e))?;
    let target_dir = target_exe.parent().unwrap_or_else(|| Path::new("."));
    // The open window watches for this marker and shows "Updating..." while it exists.
    let marker = updating_marker_path(&target_exe);
    let legacy_marker = PathBuf::from(format!("{}.new", target_exe.display()));
    let installer = is_installer(&req.asset_name);
    let win_zip = low_asset.ends_with(".zip");
    let linux_bundle = low_asset.ends_with(".tar.gz");
    let nonce = uuid::Uuid::new_v4().simple().to_string();

    fs::write(&marker, req.latest_version.as_bytes())
        .map_err(|e| format!("Failed to write to the install folder: {}", e))?;

    let staged_path = if installer {
        let _ = fs::write(&legacy_marker, b"");
        std::env::temp_dir().join(format!("ExoSwitch-Setup-{nonce}.exe"))
    } else if win_zip {
        std::env::temp_dir().join(format!("exo-switch-update-{nonce}.zip"))
    } else if linux_bundle {
        target_dir.join(format!(".exo-switch-update-{nonce}.tar.gz"))
    } else {
        legacy_marker.clone()
    };

    if let Err(e) = crate::config::atomic_write_file(&staged_path, &bytes) {
        let _ = fs::remove_file(&marker);
        let _ = fs::remove_file(&legacy_marker);
        return Err(format!(
            "Failed to stage update binary to {}: {}",
            staged_path.display(),
            e
        ));
    }

    trace_line(&format!(
        "UPDATE_STAGED   | ver={} | sha256={} | installer={} | zip={} | bundle={}",
        req.latest_version, actual_sha, installer, win_zip, linux_bundle
    ));

    #[cfg(windows)]
    {
        let headless = std::env::args().any(|a| a == "--headless" || a == "--background");
        let kind = if installer {
            WindowsUpdateKind::Installer
        } else if win_zip {
            WindowsUpdateKind::ZipBundle
        } else {
            WindowsUpdateKind::StandaloneExe
        };
        if let Err(e) = run_after_exit(&swap_script(
            &target_exe,
            &staged_path,
            kind,
            std::process::id(),
            headless,
        )) {
            let _ = fs::remove_file(&marker);
            let _ = fs::remove_file(&legacy_marker);
            if staged_path != legacy_marker {
                let _ = fs::remove_file(&staged_path);
            }
            return Err(e);
        }
        emit_progress(
            state,
            "restarting",
            bytes.len() as u64,
            bytes.len() as u64,
            &format!(
                "Verified v{} (SHA-256). Restarting Exo Switch...",
                req.latest_version
            ),
        );
        Ok(ApplyUpdateResult {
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
        })
    }

    #[cfg(target_os = "linux")]
    {
        let headless = std::env::args().any(|a| a == "--headless" || a == "--background");
        if let Err(e) = run_after_exit_unix(&swap_script_unix(
            &target_exe,
            &staged_path,
            linux_bundle,
            std::process::id(),
            headless,
        )) {
            let _ = fs::remove_file(&marker);
            let _ = fs::remove_file(&legacy_marker);
            if staged_path != legacy_marker {
                let _ = fs::remove_file(&staged_path);
            }
            return Err(e);
        }
        emit_progress(
            state,
            "restarting",
            bytes.len() as u64,
            bytes.len() as u64,
            &format!(
                "Verified v{} (SHA-256). Restarting Exo Switch...",
                req.latest_version
            ),
        );
        Ok(ApplyUpdateResult {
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
        })
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = fs::remove_file(&marker);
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

fn clean_checksum_filename(raw: &str) -> String {
    let norm = raw.trim().trim_start_matches('*').replace('\\', "/");
    let no_dot = norm.strip_prefix("./").unwrap_or(&norm);
    no_dot.rsplit('/').next().unwrap_or(no_dot).to_string()
}

fn list_checksum_asset_names(sums_text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw_line in sums_text.trim_start_matches('\u{feff}').lines() {
        let line = raw_line.trim_start_matches('\u{feff}').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((hash, rest)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        if hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
            let clean = clean_checksum_filename(rest);
            if is_safe_asset_name(&clean) {
                out.push(clean);
            }
        }
    }
    out
}

fn find_expected_sha256(sums_text: &str, asset_name: &str) -> Option<String> {
    let target = asset_name.trim().to_lowercase();
    for raw_line in sums_text.trim_start_matches('\u{feff}').lines() {
        let line = raw_line.trim_start_matches('\u{feff}').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((hash, rest)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let clean_name = clean_checksum_filename(rest).to_lowercase();
        if hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) && clean_name == target {
            return Some(hash.to_lowercase());
        }
    }
    None
}

/// Waits for this process to end, then installs. If installation fails, the
/// previous version is restarted so the proxy never stays down.
#[cfg_attr(not(windows), allow(dead_code))]
fn swap_script(
    target: &Path,
    staged: &Path,
    kind: WindowsUpdateKind,
    pid: u32,
    headless: bool,
) -> String {
    let clean = |p: &Path| {
        p.to_string_lossy()
            .replace(['"', '\r', '\n'], "")
            .replace('%', "%%")
    };
    let dir_path = target.parent().unwrap_or_else(|| Path::new("."));
    let dir_clean = {
        let s = clean(dir_path);
        // Strip trailing backslash except for drive root like `C:\`
        if s.len() > 3 && s.ends_with('\\') {
            s.trim_end_matches('\\').to_string()
        } else {
            s
        }
    };
    let marker = clean(&updating_marker_path(target));
    let launch_args = if headless { " --headless" } else { "" };

    let install = match kind {
        WindowsUpdateKind::Installer => format!(
            "\"%STAGED%\" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /DIR=\"%DIR%\"\r\n\
             if errorlevel 1 (\r\n\
               del /F /Q \"%MARKER%\" \"%TARGET%.new\" \"%STAGED%\" >NUL 2>&1\r\n\
               if exist \"%TARGET%\" start \"\" \"%TARGET%\"{launch_args}\r\n\
             ) else (\r\n\
               del /F /Q \"%MARKER%\" \"%TARGET%.new\" \"%STAGED%\" >NUL 2>&1\r\n\
             )\r\n"
        ),
        // Both files are first copied into the install folder, then swapped by
        // renaming, and swapped back if either can't be. The temp folder may be on
        // another drive, where moving straight over the old file can leave half of it.
        WindowsUpdateKind::ZipBundle => {
            let reopen_ui = if headless {
                "if \"%UI_WAS_UP%\"==\"1\" if exist \"%DIR%\\exo-switch-ui.exe\" start \"\" \"%DIR%\\exo-switch-ui.exe\"\r\n"
            } else {
                ""
            };
            format!(
                "set \"EXTDIR=%TEMP%\\exo-upd-{pid}\"\r\n\
                 set \"UI_WAS_UP=0\"\r\n\
                 tasklist /FI \"IMAGENAME eq exo-switch-ui.exe\" /NH /FO CSV 2>NUL | find /I \"exo-switch-ui.exe\" >NUL && set \"UI_WAS_UP=1\"\r\n\
                 if exist \"%EXTDIR%\" rmdir /S /Q \"%EXTDIR%\" >NUL 2>&1\r\n\
                 mkdir \"%EXTDIR%\" >NUL 2>&1\r\n\
                 tar.exe -xf \"%STAGED%\" -C \"%EXTDIR%\" >NUL 2>&1\r\n\
                 if errorlevel 1 powershell -NoProfile -NonInteractive -WindowStyle Hidden -Command \"Expand-Archive -LiteralPath $env:STAGED -DestinationPath $env:EXTDIR -Force\" >NUL 2>&1\r\n\
                 taskkill /F /IM exo-switch-ui.exe >NUL 2>&1\r\n\
                 for /L %%w in (1,1,15) do (\r\n\
                   tasklist /FI \"IMAGENAME eq exo-switch-ui.exe\" /NH /FO CSV 2>NUL | find /I \"exo-switch-ui.exe\" >NUL\r\n\
                   if errorlevel 1 goto copyzip\r\n\
                   ping -n 2 -w 200 127.0.0.1 >NUL\r\n\
                 )\r\n\
                 :copyzip\r\n\
                 for /R \"%EXTDIR%\" %%F in (exo-switch.exe) do if exist \"%%~fF\" set \"NEW_EXE=%%~fF\"\r\n\
                 for /R \"%EXTDIR%\" %%F in (exo-switch-ui.exe) do if exist \"%%~fF\" set \"NEW_UI=%%~fF\"\r\n\
                 set \"UI=%DIR%\\exo-switch-ui.exe\"\r\n\
                 if not defined NEW_EXE goto finish\r\n\
                 copy /Y \"%NEW_EXE%\" \"%TARGET%.incoming\" >NUL 2>&1 || goto finish\r\n\
                 if defined NEW_UI copy /Y \"%NEW_UI%\" \"%UI%.incoming\" >NUL 2>&1\r\n\
                 if defined NEW_UI if errorlevel 1 goto finish\r\n\
                 for /L %%r in (1,1,10) do (\r\n\
                 move /Y \"%TARGET%\" \"%TARGET%.old\" >NUL 2>&1 && goto kept_exe\r\n\
                 ping -n 2 -w 300 127.0.0.1 >NUL\r\n\
                 )\r\n\
                 goto finish\r\n\
                 :kept_exe\r\n\
                 if not defined NEW_UI goto place\r\n\
                 if not exist \"%UI%\" goto place\r\n\
                 for /L %%r in (1,1,10) do (\r\n\
                 move /Y \"%UI%\" \"%UI%.old\" >NUL 2>&1 && goto place\r\n\
                 ping -n 2 -w 300 127.0.0.1 >NUL\r\n\
                 )\r\n\
                 goto undo\r\n\
                 :place\r\n\
                 move /Y \"%TARGET%.incoming\" \"%TARGET%\" >NUL 2>&1 || goto undo\r\n\
                 if not defined NEW_UI goto finish\r\n\
                 move /Y \"%UI%.incoming\" \"%UI%\" >NUL 2>&1 && goto finish\r\n\
                 :undo\r\n\
                 if exist \"%TARGET%.old\" move /Y \"%TARGET%.old\" \"%TARGET%\" >NUL 2>&1\r\n\
                 if exist \"%UI%.old\" move /Y \"%UI%.old\" \"%UI%\" >NUL 2>&1\r\n\
                 :finish\r\n\
                 del /F /Q \"%TARGET%.incoming\" \"%UI%.incoming\" >NUL 2>&1\r\n\
                 if exist \"%TARGET%\" del /F /Q \"%TARGET%.old\" >NUL 2>&1\r\n\
                 if exist \"%UI%\" del /F /Q \"%UI%.old\" >NUL 2>&1\r\n\
                 rmdir /S /Q \"%EXTDIR%\" >NUL 2>&1\r\n\
                 del /F /Q \"%STAGED%\" \"%MARKER%\" \"%TARGET%.new\" >NUL 2>&1\r\n\
                 if exist \"%TARGET%\" start \"\" \"%TARGET%\"{launch_args}\r\n\
                 {reopen_ui}"
            )
        }
        WindowsUpdateKind::StandaloneExe => format!(
            "for /L %%r in (1,1,10) do (\r\n\
               move /Y \"%STAGED%\" \"%TARGET%\" >NUL 2>&1 && goto moved\r\n\
               ping -n 2 -w 300 127.0.0.1 >NUL\r\n\
             )\r\n\
             :moved\r\n\
             del /F /Q \"%MARKER%\" \"%TARGET%.new\" >NUL 2>&1\r\n\
             if exist \"%TARGET%\" start \"\" \"%TARGET%\"{launch_args}\r\n"
        ),
    };

    format!(
        "@echo off\r\n\
         chcp 65001 >NUL\r\n\
         setlocal\r\n\
         set \"TARGET={target}\"\r\n\
         set \"DIR={dir_clean}\"\r\n\
         set \"STAGED={staged}\"\r\n\
         set \"MARKER={marker}\"\r\n\
         for /L %%i in (1,1,24) do (\r\n\
           tasklist /FI \"PID eq {pid}\" /NH /FO CSV 2>NUL | findstr /C:\",\\\"{pid}\\\",\" >NUL\r\n\
           if errorlevel 1 goto swap\r\n\
           ping -n 2 -w 250 127.0.0.1 >NUL\r\n\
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

    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let path = std::env::temp_dir().join(format!("exo-switch-update-{nonce}.cmd"));
    fs::write(&path, script)
        .map_err(|e| format!("Failed to write updater helper script: {}", e))?;
    // Use raw_arg with explicit quotes so paths containing `&` or spaces in %TEMP% never break cmd.exe.
    let quoted = path.to_string_lossy().replace('"', "");
    std::process::Command::new("cmd.exe")
        .raw_arg(format!("/D /C call \"{quoted}\""))
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("Failed to launch updater swap script: {}", e))?;
    Ok(())
}

/// POSIX shell swap helper for Linux: waits for the exiting PID, stops any
/// running `exo-switch-ui` for this install (with wait + KILL fallback so
/// `tauri-plugin-single-instance` never keeps the old binary alive), installs
/// the verified bundle or ELF binary atomically on the same filesystem, and relaunches.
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
    let marker_q = sh_quote(&updating_marker_path(target));
    let legacy_q = sh_quote(&PathBuf::from(format!("{}.new", target.display())));
    let launch_flag = if headless { " --headless" } else { "" };

    let install = if bundle {
        // Only spawn exo-switch-ui separately when headless=true (non-headless TARGET launches it).
        let ui_relaunch = if headless {
            "if [ \"$UI_WAS_UP\" -eq 1 ] && [ -x \"$DIR/exo-switch-ui\" ]; then\n\
               sleep 0.5\n\
               nohup \"$DIR/exo-switch-ui\" </dev/null >/dev/null 2>&1 &\n\
             fi\n"
        } else {
            ""
        };
        format!(
            "UI_WAS_UP=0\n\
             UI_PIDS=\"\"\n\
             for p in /proc/[0-9]*; do\n\
               pid_num=\"${{p#/proc/}}\"\n\
               exe=$(readlink -f \"$p/exe\" 2>/dev/null || true)\n\
               if [ \"$exe\" = \"$DIR/exo-switch-ui\" ] || [ \"$exe\" = \"$DIR/exo-switch-ui (deleted)\" ]; then\n\
                 UI_PIDS=\"$UI_PIDS $pid_num\"\n\
                 if ! tr '\\0' ' ' < \"$p/cmdline\" 2>/dev/null | grep -q -- '--overlay='; then\n\
                   UI_WAS_UP=1\n\
                 fi\n\
               fi\n\
             done\n\
             TMPDIR=$(mktemp -d \"$DIR/.exo-upd-XXXXXX\" 2>/dev/null || true)\n\
             if [ -n \"$TMPDIR\" ] && tar --no-same-owner -xzf \"$STAGED\" -C \"$TMPDIR\" 2>/dev/null; then\n\
               NEW_BIN=$(find \"$TMPDIR\" -maxdepth 3 -type f -name 'exo-switch' | head -n 1)\n\
               NEW_UI=$(find \"$TMPDIR\" -maxdepth 3 -type f -name 'exo-switch-ui' | head -n 1)\n\
               if [ -n \"$NEW_UI\" ] && [ -n \"$UI_PIDS\" ]; then\n\
                 for up in $UI_PIDS; do kill -TERM \"$up\" 2>/dev/null || true; done\n\
                 w=0\n\
                 while [ \"$w\" -lt 20 ]; do\n\
                   still=0\n\
                   for up in $UI_PIDS; do if kill -0 \"$up\" 2>/dev/null; then still=1; fi; done\n\
                   [ \"$still\" -eq 0 ] && break\n\
                   sleep 0.25\n\
                   w=$((w + 1))\n\
                 done\n\
                 for up in $UI_PIDS; do kill -KILL \"$up\" 2>/dev/null || true; done\n\
               fi\n\
               if [ -n \"$NEW_BIN\" ]; then\n\
                 chmod 0755 \"$NEW_BIN\" && mv -f \"$NEW_BIN\" \"$TARGET\"\n\
               fi\n\
               if [ -n \"$NEW_UI\" ]; then\n\
                 chmod 0755 \"$NEW_UI\" && mv -f \"$NEW_UI\" \"$DIR/exo-switch-ui\"\n\
               fi\n\
             fi\n\
             [ -n \"$TMPDIR\" ] && rm -rf \"$TMPDIR\"\n\
             rm -f \"$STAGED\" \"$MARKER\" \"$LEGACY_MARKER\"\n\
             if [ -x \"$TARGET\" ]; then\n\
               nohup \"$TARGET\"{launch_flag} </dev/null >/dev/null 2>&1 &\n\
             fi\n\
             {ui_relaunch}"
        )
    } else {
        format!(
            "chmod 0755 \"$STAGED\" && mv -f \"$STAGED\" \"$TARGET\"\n\
             rm -f \"$MARKER\" \"$LEGACY_MARKER\"\n\
             if [ -x \"$TARGET\" ]; then\n\
               nohup \"$TARGET\"{launch_flag} </dev/null >/dev/null 2>&1 &\n\
             fi\n"
        )
    };

    format!(
        "#!/bin/sh\n\
         TARGET={target_q}\n\
         DIR={dir_q}\n\
         STAGED={staged_q}\n\
         MARKER={marker_q}\n\
         LEGACY_MARKER={legacy_q}\n\
         i=0\n\
         while [ \"$i\" -lt 40 ]; do\n\
           if ! kill -0 {pid} 2>/dev/null; then break; fi\n\
           sleep 0.25\n\
           i=$((i + 1))\n\
         done\n\
         {install}\
         rm -f \"$0\"\n"
    )
}

#[cfg(target_os = "linux")]
fn run_after_exit_unix(script: &str) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::process::CommandExt;

    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let path = std::env::temp_dir().join(format!("exo-switch-update-{nonce}.sh"));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(&path)
        .map_err(|e| format!("Failed to create updater helper script: {}", e))?;
    file.write_all(script.as_bytes())
        .map_err(|e| format!("Failed to write updater helper script: {}", e))?;
    drop(file);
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

pub fn sha256_hex(data: &[u8]) -> String {
    use ring::digest::{digest, SHA256};
    use std::fmt::Write;
    let mut out = String::with_capacity(64);
    for byte in digest(&SHA256, data).as_ref() {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_prefers_the_installer_for_inno_and_zip_for_portable() {
        let pick_for = |names: &[&str], os: &str, arch: &str, inno: bool| {
            names
                .iter()
                .copied()
                .filter(|n| asset_rank_for(n, os, arch, inno) > 0)
                .max_by_key(|n| asset_rank_for(n, os, arch, inno))
                .map(str::to_string)
        };
        // Windows Inno Setup install prefers installer over zip over standalone exe
        assert_eq!(
            pick_for(
                &[
                    "exo-switch.exe",
                    "exo-switch-v2.0.3-windows-x64.zip",
                    "ExoSwitch-Setup-v2.0.3.exe",
                    "a.zip"
                ],
                "windows",
                "x86_64",
                true
            )
            .as_deref(),
            Some("ExoSwitch-Setup-v2.0.3.exe")
        );
        // Windows portable install prefers portable zip over standalone exe over installer
        assert_eq!(
            pick_for(
                &[
                    "exo-switch.exe",
                    "exo-switch-v2.0.3-windows-x64.zip",
                    "ExoSwitch-Setup-v2.0.3.exe"
                ],
                "windows",
                "x86_64",
                false
            )
            .as_deref(),
            Some("exo-switch-v2.0.3-windows-x64.zip")
        );
        assert_eq!(
            pick_for(
                &["exo-switch-ui.exe", "exo-switch.exe"],
                "windows",
                "x86_64",
                true
            )
            .as_deref(),
            Some("exo-switch.exe")
        );
        assert_eq!(
            pick_for(
                &["other.exe", "exo-switch-ui.exe"],
                "windows",
                "x86_64",
                true
            ),
            None
        );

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
                "x86_64",
                false
            )
            .as_deref(),
            Some("exo-switch-v2.0.3-linux-x64.tar.gz")
        );
        assert_eq!(
            pick_for(
                &["exo-switch-ui", "exo-switch-linux-x64"],
                "linux",
                "x86_64",
                false
            )
            .as_deref(),
            Some("exo-switch-linux-x64")
        );
        assert_eq!(
            pick_for(
                &["ExoSwitch-Setup-v2.0.3.exe", "exo-switch.exe"],
                "linux",
                "x86_64",
                false
            ),
            None
        );
    }

    #[test]
    fn url_and_repo_binding_rejects_untrusted_targets() {
        let current = parse_semver(APP_VERSION);
        let ver = format!("{}.0.0", current.0 + 1);
        let prefix = format!("https://github.com/{PUBLISHER}/releases/download/v{ver}/");
        let asset = format!("exo-switch-v{ver}-windows-x64.zip");
        let url = format!("{prefix}{asset}");
        let sums = format!("{prefix}SHA256SUMS.txt");
        let ok = |repo: &str, v: &str, name: &str, u: &str, cs: &str, os: &str, arch: &str| {
            validate_release(repo, v, name, u, cs, os, arch).is_ok()
        };
        assert!(ok(
            PUBLISHER, &ver, &asset, &url, &sums, "windows", "x86_64"
        ));
        assert!(ok(
            PUBLISHER,
            &ver,
            "exo-switch-linux-x64",
            &format!("{prefix}exo-switch-linux-x64"),
            &sums,
            "linux",
            "x86_64"
        ));
        for invalid in [
            "0.0.1",
            APP_VERSION,
            "99.0.0-alpha",
            "99.0.000",
            "99.0.0.1",
            "v99.0.0",
            "99.0.0+meta",
        ] {
            let base = format!("https://github.com/{PUBLISHER}/releases/download/v{invalid}/");
            assert!(!ok(
                PUBLISHER,
                invalid,
                "exo-switch.exe",
                &format!("{base}exo-switch.exe"),
                &format!("{base}SHA256SUMS.txt"),
                "windows",
                "x86_64"
            ));
        }
        assert!(!ok(
            "fork/exo-switch",
            &ver,
            &asset,
            &url,
            &sums,
            "windows",
            "x86_64"
        ));
        assert!(!ok(PUBLISHER, &ver, &asset, &url, &sums, "linux", "x86_64"));
        assert!(!ok(
            PUBLISHER, &ver, &asset, &url, &sums, "windows", "aarch64"
        ));
        assert!(!ok(
            PUBLISHER,
            &ver,
            &asset,
            &url,
            &sums.replace(&ver, "1.0.0"),
            "windows",
            "x86_64"
        ));
        for bad in [
            url.replace("https:", "http:"),
            url.replace(PUBLISHER, "other/repo"),
            url.replace(&ver, "1.0.0"),
            format!("{url}?x=y"),
            format!("{url}#tail"),
            format!("{prefix}exo-switch.exe"),
        ] {
            assert!(!ok(
                PUBLISHER, &ver, &asset, &bad, &sums, "windows", "x86_64"
            ));
        }
        let args = verifier_args(&ver);
        assert!(args.contains(&format!("refs/tags/v{ver}")));
        assert!(args.contains(&format!("{PUBLISHER}/.github/workflows/release.yml")));
        assert!(args.contains(&"--deny-self-hosted-runners".to_owned()));
        assert!(is_allowed_github_download_url(
            "https://objects.githubusercontent.com/github-production-release-asset/123"
        ));
        assert!(is_allowed_github_download_url(
            "https://release-assets.githubusercontent.com/asset/123"
        ));
        assert!(!is_allowed_github_download_url(
            "https://github.com@evil.test/foo"
        ));
        assert!(!is_allowed_github_download_url(
            "https://api.github.com/repos/Exortal/exo-switch"
        ));
        assert!(!is_safe_asset_name("../exo-switch.exe"));
        assert!(!is_safe_asset_name("dir/exo-switch.exe"));
    }

    #[test]
    fn sha256_vectors_and_bom_prefixed_manifests_verify() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let h = "a59f937a0663c51c7b13d6b82c75f463fa7ab6a7134448d8cba5cd6cd253a8ae";
        let bom_manifest = format!(
            "\u{feff}{}  *ExoSwitch-Setup-v2.0.3.exe\r\n{}  .\\exo-switch.exe\r\n{}  ./dist/exo-switch-v2.0.3-linux-x64.tar.gz\n",
            h.to_uppercase(),
            h,
            h
        );
        assert_eq!(
            find_expected_sha256(&bom_manifest, "ExoSwitch-Setup-v2.0.3.exe").as_deref(),
            Some(h)
        );
        assert_eq!(
            find_expected_sha256(&bom_manifest, "exo-switch.exe").as_deref(),
            Some(h)
        );
        assert_eq!(
            find_expected_sha256(&bom_manifest, "exo-switch-v2.0.3-linux-x64.tar.gz").as_deref(),
            Some(h)
        );
        assert_eq!(find_expected_sha256(&bom_manifest, "missing.exe"), None);
    }

    #[test]
    fn installer_script_installs_in_place_and_recovers() {
        let s = swap_script(
            Path::new(r"C:\Users\a 50% b\ExoSwitch\exo-switch.exe"),
            Path::new(r"C:\T\s.exe"),
            WindowsUpdateKind::Installer,
            42,
            false,
        );
        assert!(s.contains("set \"TARGET=C:\\Users\\a 50%% b\\ExoSwitch\\exo-switch.exe\"\r\n"));
        assert!(s.contains("/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /DIR=\"%DIR%\"\r\n"));
        assert!(s.contains("findstr /C:\",\\\"42\\\",\" >NUL\r\n"));
        assert!(s.contains("if exist \"%TARGET%\" start \"\" \"%TARGET%\"\r\n"));

        let zip_s = swap_script(
            Path::new(r"C:\Portable\exo-switch.exe"),
            Path::new(r"C:\T\bundle.zip"),
            WindowsUpdateKind::ZipBundle,
            42,
            false,
        );
        assert!(zip_s.contains("tar.exe -xf \"%STAGED%\""));
        assert!(zip_s.contains("if exist \"%%~fF\" set \"NEW_EXE=%%~fF\""));
        assert!(zip_s.contains("if exist \"%%~fF\" set \"NEW_UI=%%~fF\""));
        assert!(zip_s.contains("move /Y \"%UI%.incoming\" \"%UI%\""));
        assert!(!zip_s.contains("if \"%UI_WAS_UP%\"==\"1\""));

        let zip_headless = swap_script(
            Path::new(r"C:\Portable\exo-switch.exe"),
            Path::new(r"C:\T\bundle.zip"),
            WindowsUpdateKind::ZipBundle,
            42,
            true,
        );
        assert!(zip_headless.contains("set \"UI_WAS_UP=1\""));
        assert!(zip_headless.contains("if \"%UI_WAS_UP%\"==\"1\" if exist \"%DIR%\\exo-switch-ui.exe\" start \"\" \"%DIR%\\exo-switch-ui.exe\""));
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
        assert!(s.contains("tar --no-same-owner -xzf \"$STAGED\""));
        assert!(s.contains("kill -KILL"));
        assert!(s.contains("nohup \"$TARGET\" --headless"));
        assert!(s.contains("nohup \"$DIR/exo-switch-ui\""));

        // Non-headless restart lets TARGET spawn exo-switch-ui instead of double-launching.
        let non_headless = swap_script_unix(
            Path::new("/opt/exo/exo-switch"),
            Path::new("/opt/exo/.upd.tar.gz"),
            true,
            42,
            false,
        );
        assert!(!non_headless.contains("nohup \"$DIR/exo-switch-ui\""));
    }
}

#[cfg(all(test, windows))]
mod zip_update_tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::process::CommandExt;

    /// The real script on stand-in files. Closing and starting programs is taken
    /// out, so this can't touch an Exo that is really running.
    fn harmless(script: &str) -> String {
        let mut out = script.to_string();
        for (from, to) in [
            ("taskkill /F /IM exo-switch-ui.exe", "rem"),
            (
                "IMAGENAME eq exo-switch-ui.exe",
                "IMAGENAME eq no-such-program.exe",
            ),
            ("start \"\"", "rem"),
            ("in (1,1,10)", "in (1,1,2)"),
        ] {
            assert!(out.contains(from), "{from}");
            out = out.replace(from, to);
        }
        assert!(!out.contains("taskkill") && !out.contains("start "));
        out
    }

    /// Updates an install with the old program and window. Returns what is in it after.
    fn update(locked: Option<&str>, files: &[&str]) -> Vec<(String, String)> {
        let root = std::env::temp_dir().join(format!("exo-zip-{}", uuid::Uuid::new_v4()));
        let (dir, new) = (root.join("install (x86) & co"), root.join("new"));
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(&new).unwrap();
        for file in ["exo-switch.exe", "exo-switch-ui.exe"] {
            fs::write(dir.join(file), "old").unwrap();
        }
        for file in files {
            fs::write(new.join(file), "new").unwrap();
        }
        let staged = root.join("update.zip");
        let mut tar = std::process::Command::new(r"C:\Windows\System32\tar.exe");
        assert!(tar
            .arg("-acf")
            .arg(&staged)
            .arg("-C")
            .arg(&new)
            .args(files)
            .status()
            .unwrap()
            .success());

        let held = locked.map(|f| {
            fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(dir.join(f))
                .unwrap()
        });
        let script = swap_script(
            &dir.join("exo-switch.exe"),
            &staged,
            WindowsUpdateKind::ZipBundle,
            u32::MAX - 1,
            false,
        );
        let cmd = root.join("swap.cmd");
        fs::write(&cmd, harmless(&script)).unwrap();
        let done = std::process::Command::new("cmd.exe")
            .raw_arg(format!("/D /C call \"{}\"", cmd.display()))
            .env("TEMP", &root)
            .output();
        done.unwrap();
        drop(held);
        let mut left: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|f| f.unwrap())
            .map(|f| {
                (
                    f.file_name().into_string().unwrap(),
                    fs::read_to_string(f.path()).unwrap(),
                )
            })
            .collect();
        left.sort();
        fs::remove_dir_all(&root).unwrap();
        left
    }

    fn install(exe: &str, ui: &str) -> Vec<(String, String)> {
        vec![
            ("exo-switch-ui.exe".into(), ui.into()),
            ("exo-switch.exe".into(), exe.into()),
        ]
    }

    #[test]
    fn an_update_replaces_the_program_and_its_window() {
        assert_eq!(
            update(None, &["exo-switch.exe", "exo-switch-ui.exe"]),
            install("new", "new")
        );
        assert_eq!(update(None, &["exo-switch.exe"]), install("new", "old"));
    }

    #[test]
    fn an_update_that_cant_finish_changes_nothing() {
        let both = ["exo-switch.exe", "exo-switch-ui.exe"];
        assert_eq!(
            update(Some("exo-switch-ui.exe"), &both),
            install("old", "old")
        );
        assert_eq!(update(Some("exo-switch.exe"), &both), install("old", "old"));
    }

    #[test]
    fn new_files_are_copied_next_to_the_old_ones_first() {
        // Moving straight over the old program from another drive can leave half a file.
        let script = swap_script(
            Path::new(r"D:\Exo\exo-switch.exe"),
            Path::new(r"C:\t\u.zip"),
            WindowsUpdateKind::ZipBundle,
            1,
            false,
        );
        assert!(
            !script.contains("move /Y \"%NEW_EXE%\"") && !script.contains("move /Y \"%NEW_UI%\"")
        );
    }
}
