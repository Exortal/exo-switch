<div align="center">

<img src="assets/icon.png" alt="Exo Switch Icon" width="84" height="84" />

# Exo Switch

**High-availability local AI proxy, multi-tool provider switcher, and token analytics dashboard for Windows — built in native Rust.**

[![Version](https://img.shields.io/badge/version-1.4.0-E86A33?style=for-the-badge)](Cargo.toml)
[![Platform](https://img.shields.io/badge/Windows-x64-0078D6?style=for-the-badge&logo=windows11&logoColor=white)](#installation--reproducible-build)
[![Rust](https://img.shields.io/badge/Rust-Native%20LTO-F74C00?style=for-the-badge&logo=rust&logoColor=white)](Cargo.toml)
[![License](https://img.shields.io/badge/License-MIT-22C55E?style=for-the-badge)](LICENSE)

[Why Exo Switch](#-exo-switch-vs-cc-switcher) · [Screenshots](#-interface--live-workflows) · [Quick Start](#-installation--reproducible-build) · [Auto-Updates](#-sha-256-verified-auto-updates) · [Security & Paths](#-security-privacy--exact-file-paths) · [Troubleshooting](#-troubleshooting) · [Discord](https://discord.gg/mp72DbHSK)

</div>

---

Exo Switch sits on `127.0.0.1:8791` as a zero-overhead Rust proxy (`axum` + `reqwest` + system tray, with a Tauri desktop window) and one-click configuration wirer for **Codex**, **Claude Code**, **OpenCode**, **Gemini CLI**, and **DeepSeek Harness**. Instead of just swapping config files and hoping your upstream stays alive, it actively shields long coding sessions from `429 Too Many Requests` storms, dead backup providers, silent model downgrades (`Anti-Luna Guard`), and protocol mismatches.

## Core Capabilities

<table>
  <tr>
    <td width="50%" valign="top">
      <h3>Dedicated 429 Rate-Limit Absorption</h3>
      Absorbs upstream <code>429</code> bursts locally (up to 30 retries / 180s wall-clock on primary) instead of surfacing errors to your IDE. Parses <code>retry-after-ms</code>, <code>retry-after</code>, <code>x-ratelimit-reset-requests</code>, and JSON body hints, coordinates a shared <code>pacer_backoff</code>, and rotates across multiple API keys per provider.
    </td>
    <td width="50%" valign="top">
      <h3>Strict Verified-Live Failover &amp; Circuit Breaker</h3>
      Never fails over into a dead or unprobed backup. Backup candidates must have a verified <code>online</code>/<code>degraded</code> probe state and an <code>ok</code> model result. Live runtime failures write back into <code>probe_states</code> immediately and trip an exponential circuit breaker (<code>90s → 6m → 18m → 1h</code>).
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>Hard Anti-Luna Guard (7 Enforcement Points)</h3>
      Blocks silent upstream model swaps (e.g., routing a frontier model request to a downgraded <code>luna</code> model) across outbound payloads, response headers, bridged/native/forced SSE streams (including malformed SSE frames), JSON responses, and <code>/v1/models</code> filtering.
    </td>
    <td width="50%" valign="top">
      <h3>Responses ↔ Chat Completions Bridge &amp; Context Shaping</h3>
      Translates OpenAI Responses API traffic seamlessly for Chat Completions-only upstreams, trims oversized multi-turn history via configurable <code>turn_limit_max</code> / <code>turn_limit_keep_recent</code>, and optionally redacts outbound secrets (<code>sk-</code>, <code>ghp_</code>, AWS keys, JWTs).
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>Native Multi-Tool Token &amp; Cost Analytics</h3>
      Reads historical local session logs from Codex, Claude, Gemini, and Exo Switch's own proxy log (<code>src/usage_sync.rs</code>) to reconstruct all-time token burn, cache hit rates, and estimated API cost — including sessions from before you installed Exo Switch.
    </td>
    <td width="50%" valign="top">
      <h3>Ultra-Low Footprint Native Rust + System Tray</h3>
      Compiled with fat LTO, single codegen unit, and stripped symbols on a 2-thread Tokio runtime with a 48-byte <code>Copy</code> <code>CompactEvent</code> analytics store. Closes cleanly to the Windows System Tray without Electron's RAM overhead.
    </td>
  </tr>
</table>

---

## Interface & Live Workflows

> The screenshots below are from v1.3. Version 1.4 has a new neutral theme and these additions:
>
> - **Routing:** live map from provider to Exo to tool, with token counts while they stream, and a load card measured against your busiest minute.
> - **Context meters:** how full each wired tool's context window is. Codex and Claude Code are read from their own session logs, other tools from proxied requests.
> - **Usage:** scrub any day or hour on the chart, with cost, requests, tokens and cache as tiles.
> - **Server locations:** a map of where your providers answer from. Each server's IP address, never a key, is looked up at geojs.io (or ipwho.is) and kept for a week in `~/ExoProxy/server_locations.json`.
> - **Appearance:** transparency, accent color and a compact provider list, from the bottom left corner.
> - **Changelog:** notes from this build plus GitHub Releases.

### 1. Multi-Provider Switcher & Live Health / Latency Probes
Switch active providers and models in one click, inspect per-model live probes and response latencies, and see immediately which backup gateways are degraded or offline before traffic hits them.

<p align="center">
  <img src="assets/screenshots/01-providers-health.png" alt="Exo Switch Providers and Live Health Probes" width="96%" />
</p>

### 2. Live Traffic Monitor, Failover & Anti-Luna Shield
Track total requests, failover events, bridged protocol calls, redacted secrets, and blocked silent model swaps (`502` amber highlight) in real time via Server-Sent Events (`/_api/events`).

<p align="center">
  <img src="assets/screenshots/02-traffic-shield.png" alt="Exo Switch Live Traffic and Anti-Luna Shield" width="96%" />
</p>

### 3. Native Token, Cache Hit & Cost Analytics
Inspect hourly, daily, or 53-week heatmap breakdowns across Codex, Claude, Gemini, and Exo Proxy logs — with fresh vs. cached input splits and per-request TTFT.

<p align="center">
  <img src="assets/screenshots/03-tokens-analytics.png" alt="Exo Switch Token and Cache Analytics" width="96%" />
</p>

### 4. SHA-256 Verified Auto-Update Flow
Check GitHub Releases directly from the topbar version pill or **Wiring & Engine**, review release notes, verify the downloaded binary against `SHA256SUMS.txt` using pure-Rust SHA-256, and atomically swap & restart.

<p align="center">
  <img src="assets/screenshots/04-auto-update.png" alt="Exo Switch SHA-256 Verified Auto-Updater" width="96%" />
</p>

---

## Exo Switch vs. CC Switcher

Both tools help Windows developers manage AI coding providers, but they solve fundamentally different problems: **CC Switcher** focuses on switching client configuration files and basic usage tracking, while **Exo Switch** combines one-click multi-tool wiring with a resilient local routing proxy.

| Capability | Exo Switch (`v1.4.0`) | CC Switcher |
| :--- | :--- | :--- |
| **Local Routing Proxy** | Built-in `127.0.0.1:8791` OpenAI-compatible Rust proxy (`axum` + `reqwest`) with live SSE dashboard | Config-file switcher (traffic goes directly to upstream unless manually proxied) |
| **429 Rate-Limit Absorption** | Dedicated 30-retry / 180s absorption loop, full `Retry-After` / reset header parsing, shared pacer backoff, multi-key rotation | Surface upstream `429` directly to the coding client |
| **Failover & Circuit Breaker** | Strict verified-live failover (`online`/`degraded` + `ok` model probe required), live failure writeback, exponential breaker (`90s → 1h`) | Manual provider switching when an endpoint goes down |
| **Silent Downgrade Protection** | Hard **Anti-Luna Guard** across 7 request/stream/response checkpoints | None |
| **Protocol & Context Control** | Automatic Responses API ↔ Chat Completions bridge + configurable turn-limit history trimming | None |
| **Outbound Secret Redaction** | Optional regex masking for `sk-`, `ghp_`, AWS keys, and JWTs before leaving localhost | None |
| **Multi-Tool Wiring** | One-click wiring for Codex (`config.toml` + automatic first-time backup), Claude Code, OpenCode, Gemini CLI, DeepSeek Harness | Primarily Claude Code / Codex config management |
| **Historical Token Analytics** | Native local log scanner across Codex, Claude, Gemini, and Exo Proxy logs (including pre-install history) | Built-in usage viewer for supported tool logs |
| **Auto-Update Verification** | GitHub Releases checker + strict GitHub host allowlist + pure-Rust RFC 6234 `SHA256SUMS.txt` verification + atomic Windows self-replace | Standard manual or installer-based updates |
| **Runtime Architecture** | Native Rust backend (`lto = "fat"`, 2 worker threads, System Tray) + separate Tauri window that uses no RAM once closed | Desktop wrapper / multi-file runtime |

---

## Installation & Reproducible Build

### Option A — Download a Prebuilt Release (Windows x64)
1. Download `ExoSwitch-Setup-v<version>.exe` and `SHA256SUMS.txt` from the [GitHub Releases](../../releases) page. It installs for your user only and needs no administrator rights.
2. Verify the checksum in PowerShell:
   ```powershell
   Get-FileHash .\ExoSwitch-Setup-v*.exe -Algorithm SHA256
   Get-Content .\SHA256SUMS.txt
   ```
3. Run it. The app opens its Tauri window, binds `http://127.0.0.1:8791`, and stays in the Windows System Tray when closed.

Prefer no installer? Extract `exo-switch-v<version>-windows-x64.zip` and run `exo-switch.exe`, keeping `exo-switch-ui.exe` next to it.

### Option B — Build from Source (Reproducible Release Profile)
**Prerequisites:** Windows 10/11 x64, [Rust toolchain](https://rustup.rs) (MSVC), and Microsoft Edge WebView2 Runtime (pre-installed on Windows 11).

```powershell
# Quick build + install to %LOCALAPPDATA%\ExoSwitch\exo-switch.exe
.\build.bat
```

Or build manually with Cargo using the exact release flags defined in `Cargo.toml` (`opt-level = 3`, `lto = "fat"`, `codegen-units = 1`, `strip = true`):

```powershell
cargo build --release --locked
cargo build --release --locked --manifest-path src-tauri/Cargo.toml --target-dir src-tauri/target
# Output: target\release\exo-switch.exe          (proxy, API, dashboard, tray)
#         src-tauri\target\release\exo-switch-ui.exe (Tauri window)
```

Keep both files in the same folder. `exo-switch.exe` opens `exo-switch-ui.exe` as its window; if that file is missing it falls back to an Edge/Chrome app window. Closing the window leaves the proxy running in the tray. The in-app updater replaces `exo-switch.exe` only.

---

## SHA-256 Verified Auto-Updates

Exo Switch includes a minimal, zero-extra-dependency updater (`src/updater.rs`):

1. **Configure Repository:** Set `EXO_SWITCH_REPO=owner/repo` in your environment or enter `owner/repo` under **Wiring & Engine → Auto-Updates (GitHub Releases)**.
2. **Version Check (`GET /_api/update/check`):** Queries `https://api.github.com/repos/<owner>/<repo>/releases/latest` with clean graceful fallbacks if offline, unconfigured, `404` (no releases yet), or GitHub API rate-limited (`403`/`429`).
3. **Cryptographic Verification (`POST /_api/update/apply`):**
   - Enforces a strict HTTPS download host allowlist (`github.com`, `objects.githubusercontent.com`, `release-assets.githubusercontent.com`, `github-releases.githubusercontent.com`).
   - Validates the downloaded binary starts with the Windows PE `MZ` header.
   - Computes a pure-Rust RFC 6234 SHA-256 digest and verifies it against the release's `SHA256SUMS.txt`. A release without a matching checksum is refused.
4. **Silent Install:** Runs the verified `ExoSwitch-Setup` installer silently once the app has exited, which replaces the proxy and the window together and starts Exo Switch again. If the installer fails, the current version is started again. Releases without an installer replace `exo-switch.exe` on its own.

---

## Security, Privacy & Exact File Paths

- **Loopback-Only Binding by Default:** The local proxy and control API bind to `127.0.0.1:8791` (overridable via `EXO_SWITCH_HOST` / `EXO_SWITCH_PORT`).
- **Local-Only Credential Storage:** Provider API keys are never hardcoded in source control and never sent to any telemetry endpoint. They are stored locally in `~/ExoProxy/proxy_config.json`.
- **Sanitized Placeholder Token:** Wired coding clients send a local placeholder bearer token (`EXO_PROXY_KEY`, default `exo-local-proxy`) that `src/proxy.rs` strips before forwarding to the selected upstream with your real key.
- **First-Time Config Backup:** Before wiring `~/.codex/config.toml`, Exo Switch creates a one-time backup at `~/ExoProxy/codex_config.backup.toml` that you can restore in one click.

> [!NOTE]
> **Windows SmartScreen & VirusTotal False Positives**
>
> `exo-switch.exe` is currently unsigned, and because it is a stripped native Rust binary that binds a local HTTP proxy (`127.0.0.1:8791`), updates local CLI configs, and includes a self-updater, Windows SmartScreen ("Unknown publisher") or a few heuristic/ML engines on VirusTotal may flag it.
>
> Every release is verifiable end-to-end:
> - **Built publicly by GitHub Actions:** Prebuilt binaries are compiled directly on GitHub's clean `windows-latest` runners via [`.github/workflows/release.yml`](.github/workflows/release.yml) — never uploaded from a personal machine.
> - **Reproducible checksums:** Verify `Get-FileHash .\exo-switch.exe -Algorithm SHA256` against `SHA256SUMS.txt` and the public Actions build log for that release tag.
> - **Build from source:** Inspect the codebase and run `cargo build --release` locally if you prefer to compile your own binary.

<details>
<summary><strong>Exact File Paths &amp; Wired Client Targets</strong></summary>

| Purpose | Path |
| :--- | :--- |
| Installed Binary (`build.bat`) | `%LOCALAPPDATA%\ExoSwitch\exo-switch.exe` |
| Proxy &amp; Provider Config | `~/ExoProxy/proxy_config.json` (template: [`proxy_config.example.json`](proxy_config.example.json)) |
| Usage Stats Cache | `~/ExoProxy/usage_stats.json` |
| Proxy Request Event Log | `~/ExoProxy/proxy_events.jsonl` |
| Rotating Engine Trace (2 MB cap) | `~/ExoProxy/turbo_trace.log` |
| Codex Config &amp; Backup | `~/.codex/config.toml` · `~/ExoProxy/codex_config.backup.toml` |
| Claude Code Wiring | `~/.claude/settings.json` |
| OpenCode Wiring | `~/.config/opencode/opencode.json` |
| Gemini CLI Wiring | `~/.gemini/.env` |
| DeepSeek Harness Wiring | `~/.deepseek/config.json` |

</details>

<details>
<summary><strong>Environment Variables (<code>.env.example</code>)</strong></summary>

Copy [`.env.example`](.env.example) to `.env` (gitignored) or set Windows User Environment Variables:

```dotenv
# Local proxy bind address and port
EXO_SWITCH_HOST=127.0.0.1
EXO_SWITCH_PORT=8791

# Local placeholder bearer token stripped before forwarding upstream
EXO_PROXY_KEY=exo-local-proxy

# GitHub repository for SHA-256 verified auto-updates (owner/repo)
EXO_SWITCH_REPO=Exortal/exo-switch
```

</details>

---

## Automated GitHub Releases & CI

This repository ships with both GitHub Actions automation and a local PowerShell release CLI:

- **Continuous Integration (`.github/workflows/ci.yml`):** Runs on every push/PR to `main` — audits the repo for leaked keys or personal paths and verifies a clean Windows release build.
- **Automated Releases (`.github/workflows/release.yml`):** Triggers on `v*.*.*` tags or manual `workflow_dispatch` (including a `dry_run` mode). Builds `exo-switch.exe` with fat LTO, builds the installer from `installer/ExoSwitch.iss`, packages `exo-switch-v<version>-windows-x64.zip`, generates `SHA256SUMS.txt` and structured `RELEASE_NOTES.md`, uploads workflow artifacts, and publishes the GitHub Release via `softprops/action-gh-release@v2`.
- **Local CLI Release (`scripts/release.ps1`):** Supports `-DryRun` for local pre-flight hygiene + build + checksum verification before publishing with `gh release create`.

---

## Troubleshooting

<details>
<summary><strong>Port 8791 is already in use</strong></summary>

Set `EXO_SWITCH_PORT=8792` (or any free port) before launching `exo-switch.exe`, then re-click **Wire Via Proxy** in **Wiring & Engine** so your coding tools point to the updated local URL.

</details>

<details>
<summary><strong>Upstream still returns 429 during extreme provider outages</strong></summary>

Exo Switch absorbs up to 30 `429` responses (180 seconds wall-clock) on the primary provider while honoring upstream `Retry-After` headers. If a single API key is hard-throttled for several minutes, add a second key to that provider (automatic round-robin rotation) or add a verified-live backup provider to your **Failover Queue**.

</details>

<details>
<summary><strong>Auto-Updater reports "Rate limited" or "Not configured"</strong></summary>

GitHub's unauthenticated REST API allows 60 requests/hour per IP. Wait briefly or click **View on GitHub ↗** to download manually. If it reports "Not configured", enter `owner/repo` in **Wiring & Engine → Auto-Updates** or set `EXO_SWITCH_REPO`.

</details>

<details>
<summary><strong>Need to revert Codex back to its original configuration</strong></summary>

Open **Wiring & Engine** and click **Restore Backup** on the Codex Desktop card. Exo Switch restores `~/ExoProxy/codex_config.backup.toml` directly back to `~/.codex/config.toml`.

</details>

---

## License

Released under the [MIT License](LICENSE).
