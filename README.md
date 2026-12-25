<div align="center">

<br />

<img src="assets/icon.png" alt="Exo Switch" width="96" height="96" />

# Exo Switch

**A native Windows desktop proxy, provider switcher, and live traffic console for AI coding tools.**

Keep long coding sessions alive across **Codex**, **Claude Code**, **OpenCode**, **Gemini CLI**, and **DeepSeek Harness**—with real-time token routing, verified failover, model-integrity protection, and a zero-bloat Tauri interface.

<br />

[![Version](https://img.shields.io/badge/version-2.0.1-7B5BFB?style=for-the-badge)](https://github.com/Exortal/exo-switch/releases/latest)
[![Platform](https://img.shields.io/badge/Windows-x64-15181E?style=for-the-badge&logo=windows11&logoColor=ECEEF2)](#download--install)
[![Rust](https://img.shields.io/badge/Rust-Native%20LTO-15181E?style=for-the-badge&logo=rust&logoColor=ECEEF2)](Cargo.toml)
[![License](https://img.shields.io/badge/License-MIT-15181E?style=for-the-badge)](LICENSE)
[![Discord](https://img.shields.io/badge/Discord-Community-5865F2?style=for-the-badge&logo=discord&logoColor=white)](https://discord.gg/mp72DbHSK)

<br />

[Download](#-download--install) · [What's in v2.0](#-whats-new-in-v20) · [Features](#-built-for-long-coding-sessions) · [Auto-Updates](#-sha-256-verified-auto-updates) · [Security & Privacy](#-security-privacy--local-paths) · [Build from Source](#-build-from-source)

</div>

<br />

## Why Exo Switch

Third-party relays and coding harnesses are great until a `429` storm kills a 20-minute refactor, an upstream silently downgrades your model, or a bloated Electron wrapper eats half a gigabyte of RAM in the background.

**Exo Switch** sits locally on a loopback address (normally `127.0.0.1:8791`) as a fast native Rust proxy and Windows System Tray app, paired with a separate Tauri window that uses **zero RAM** the moment you close it. If the preferred port is occupied, the backend reserves an available loopback port, records it under `~/ExoProxy/`, and the desktop window follows it instead of killing or silently failing against the other process. One click wires your CLI and desktop coding tools, and everything stays on your machine.

## Codex history, workspace files, and credentials

Codex wiring uses one stable `custom` model provider id. The dashboard action **Align Codex history** performs the same provider-bucket repair as [codex-threadripper](https://github.com/Wangnov/codex-threadripper) for existing `state_5.sqlite` stores and rollout session metadata. Each store is copied to `ExoProxy/threadripper-backups/` before it is changed.

The **Import auth.json** action reads supported OpenAI or Codex `auth.json` files from the local profile, keeps access-token/account pairs in an in-memory session-only rotation, and never opens a browser. It does not import refresh tokens, persist bearer tokens, return them through JSON, or write them to the trace log. The session providers are restricted to their official OpenAI endpoints and require the local proxy. The workspace API edits `AGENTS.md`, `AGENTS.override.md`, MCP tables, and named `SKILL.md` files with validation, stale-write detection, atomic writes, and backups; it never executes or uploads them.

The optional **Decacher** setting adds a fresh `prompt_cache_key` to each Responses inference request. It is intended for quota and billing tests where prompt-cache reuse is undesirable. The **Runaway reasoning guard** is an opt-in circuit breaker for native Responses streams that stop producing visible output: it emits `response.failed` after 96 opaque reasoning items in 30 seconds and never retries a partially delivered response. The proxy accepts native Gemini `generateContent` and `streamGenerateContent` paths, adds the Google API-key header, and can translate Responses requests to a Gemini provider selected with the Gemini protocol mode. It also accepts Anthropic `/v1/messages` traffic and keeps the existing Responses bridges. The existing model filter in the dashboard remains available. CC Switch-style Aggregation is available through `GET /_api/aggregation/catalog` and `POST /_api/aggregation/catalog`; selected model IDs use the `exo/<provider>/<model>` namespace and are routed to the exact provider without silent failover.

**Privacy Guard** is deliberately reversible and per-request: it masks common API keys, bearer/JWT tokens, private keys, cloud tokens, and email addresses before a request enters retries or a third-party relay, then restores placeholders in ordinary text output and SSE deltas. Tool/function executable arguments remain masked by design, and this is not a complete DLP guarantee—review the patterns and provider logs before treating it as a compliance boundary. The generalized model blocker accepts additional exact IDs, filters model catalogs, and can enforce silently by turning off blocked-model notifications while keeping the anti-fallback response.

The appearance menu can **hide Exa everywhere** (including the overlay), change primary/secondary/tertiary colors, corner radius, backdrop blur, and expressive motion. These visual preferences are local to the browser/Tauri profile; routing settings stay in the proxy config. Every provider route supports OpenAI Responses/Chat Completions, Anthropic Messages, and Gemini `generateContent`/`streamGenerateContent` where the selected provider is native, with bidirectional bridges for providers that speak another format. If the preferred listener port is occupied, Exo keeps the existing process untouched, binds an available local port, and publishes the active port under `~/ExoProxy/` for the desktop window.

<br />

## What's New in v2.0

Version 2.0 is a ground-up evolution of the desktop experience and proxy engine:

- **Native Tauri Desktop App** — Runs in its own clean frameless window with a neutral dark theme, custom accent colors, transparency controls, and a collapsible provider rail (`Ctrl+B`) instead of an Edge/Chrome app window.
- **Live Routing & Load Console** — Watch prompts leave your tools and tokens stream back through Exo in real time, alongside requests/min, tokens/min against your busiest minute, and a dot-matrix world map of provider server locations.
- **Concurrent Multi-Stream Proxy** — Multiple answers now stream simultaneously on a single API key, so parallel tool calls and subagents never queue up behind each other.
- **Exa (Anti-Luna Overlay)** — An always-on-top mascot alert that notifies you immediately if an upstream tries to silently swap in a weaker Luna model.
- **Context Meters, Mirror Speed Tests & Provider Watchdog** — Track live context-window fill for every wired tool, benchmark primary + mirror endpoints, and get automatic alerts for new/missing models, outages, and recoveries.
- **One-Click Windows Installer & Full-App Updates** — Installs cleanly per-user with no admin prompt, and in-app updates verify SHA-256 checksums before silently updating both the proxy and the Tauri window together.

<br />

## Built for Long Coding Sessions

<table>
  <tr>
    <td width="50%" valign="top">
      <h3>Native Rust Proxy + Zero-RAM Tray</h3>
      Compiled with fat LTO and stripped symbols on a lightweight Tokio runtime. The Tauri window (`exo-switch-ui.exe`) exits completely when closed, leaving only the tiny proxy daemon (`exo-switch.exe`) running in the Windows System Tray.
    </td>
    <td width="50%" valign="top">
      <h3>Verified-Live Failover &amp; Circuit Breaker</h3>
      Never fails over into a dead or unprobed backup. Backup providers must pass live model probes, while runtime failures trip an exponential circuit breaker (<code>90s → 6m → 18m → 1h</code>) and recover automatically.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>Resilient Streaming &amp; 429 Absorption</h3>
      Absorbs upstream rate limits with 10-second capped jittered backoff and brief post-429 pacing, holds 30-second TCP keepalives for long thinking turns, and transparently retries empty or prematurely closed streams.
    </td>
    <td width="50%" valign="top">
      <h3>Hard Anti-Luna Guard &amp; Auto-Upgrade</h3>
      Blocks silent upstream model downgrades with Exa overlay alerts, while cleanly upgrading Codex's background helper/compaction Luna requests to your active model instead of breaking long threads.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>Universal Claude &amp; DeepSeek Bridge</h3>
      Use Claude (<code>/v1/messages</code>) and DeepSeek (<code>/v1/chat/completions</code>) providers directly inside Codex Desktop through Exo's built-in streaming protocol bridge.
    </td>
    <td width="50%" valign="top">
      <h3>Historical Token &amp; Cost Analytics</h3>
      Reads local session logs from Codex, Claude Code, Gemini CLI, and Exo's own proxy log to reconstruct all-time token burn, cache hit rates, and estimated spend—including sessions from before you installed Exo Switch.
    </td>
  </tr>
</table>

<br />

## Download & Install

### Recommended: Windows Installer (x64)

1. Download **`ExoSwitch-Setup-v2.0.1.exe`** and **`SHA256SUMS.txt`** from the [GitHub Releases](https://github.com/Exortal/exo-switch/releases/latest) page.
2. *(Optional)* Verify the checksum in PowerShell:
   ```powershell
   Get-FileHash .\ExoSwitch-Setup-v2.0.1.exe -Algorithm SHA256
   Get-Content .\SHA256SUMS.txt
   ```
3. Run **`ExoSwitch-Setup-v2.0.1.exe`**. It installs per-user under `%LOCALAPPDATA%\ExoSwitch` (no administrator rights required), creates Start Menu and Desktop shortcuts, and opens Exo Switch immediately.

### Portable Archive (No Installer)

Prefer a portable folder? Download **`exo-switch-v2.0.1-windows-x64.zip`**, extract it, and run **`exo-switch.exe`** while keeping **`exo-switch-ui.exe`** and **`WebView2Loader.dll`** in the same folder.

> **Prerequisite:** Windows 10/11 x64 with Microsoft Edge WebView2 Runtime (already pre-installed on Windows 11).

<br />

## SHA-256 Verified Auto-Updates

Exo Switch checks GitHub Releases directly from the topbar or **Wiring & Engine → Updates**:

1. **Strict Host Allowlist** — Downloads are restricted exclusively to official GitHub release hosts (`github.com`, `objects.githubusercontent.com`, `release-assets.githubusercontent.com`, `github-releases.githubusercontent.com`).
2. **Mandatory Checksum Verification** — Computes a pure-Rust RFC 6234 SHA-256 digest and matches it against `SHA256SUMS.txt`. Any release without a matching checksum is refused.
3. **Atomic Silent Upgrade** — Runs the verified `ExoSwitch-Setup` installer silently once Exo closes, updating both `exo-switch.exe` and `exo-switch-ui.exe` together and relaunching automatically. If anything fails, your previous version starts right back up.

<br />

## Security, Privacy & Local Paths

Exo Switch is designed to be auditable, local-first, and transparent:

- **Loopback-Only by Default** — Binds strictly to loopback (normally `127.0.0.1:8791`, overrideable via `EXO_SWITCH_HOST` / `EXO_SWITCH_PORT`). If that port is already occupied, Exo Switch allocates and advertises another local port.
- **Zero Telemetry, Local Keys** — Your API keys stay on your machine in `~/ExoProxy/proxy_config.json`, remain masked in the UI with hold-to-reveal, and are never sent anywhere except the upstream provider you select.
- **Placeholder Local Token** — Wired tools send a local placeholder bearer token (`EXO_PROXY_KEY`) that Exo strips before forwarding your real key upstream.
- **One-Click Config Restore** — Before wiring `~/.codex/config.toml`, Exo creates a one-time backup at `~/ExoProxy/codex_config.backup.toml` that you can restore anytime.
- **Public Reproducible CI Builds** — Every official release binary is compiled on GitHub's clean `windows-latest` runners via [`.github/workflows/release.yml`](.github/workflows/release.yml) with published `SHA256SUMS.txt` hashes.

> **Note on Windows SmartScreen:** Because Exo Switch is an open-source, currently unsigned native Rust binary that runs a local proxy and self-updater, Windows SmartScreen may show an "Unknown publisher" prompt on first run. You can verify the SHA-256 hash against the GitHub Actions build log or compile directly from source below.

<details>
<summary><strong>Exact Local File Paths &amp; Environment Variables</strong></summary>

| Path / Variable | Purpose |
| :--- | :--- |
| `%LOCALAPPDATA%\ExoSwitch\` | Default install directory (`exo-switch.exe`, `exo-switch-ui.exe`, `WebView2Loader.dll`) |
| `~/ExoProxy/proxy_config.json` | Providers, API keys, routing rules, and engine settings |
| `~/ExoProxy/turbo_trace.log` | Live proxy request & retry diagnostic trace |
| `~/ExoProxy/usage_stats.json` | Local token & cost analytics cache |
| `~/ExoProxy/codex_config.backup.toml` | Automatic first-time backup of `~/.codex/config.toml` |
| `EXO_SWITCH_HOST` / `EXO_SWITCH_PORT` | Override default `127.0.0.1` / `8791` bind address |
| `EXO_SWITCH_REPO` | Override GitHub auto-update repository (default: `Exortal/exo-switch`) |

</details>

<br />

## Build from Source

**Prerequisites:** Windows 10/11 x64, [Rust (MSVC)](https://rustup.rs), and [Inno Setup 6](https://jrsoftware.org/isinfo.php) (only if building the installer).

```powershell
# Quick build + install to %LOCALAPPDATA%\ExoSwitch
.\build.bat
```

Or compile manually with the exact release flags (`opt-level = 3`, `lto = "fat"`, `codegen-units = 1`, `strip = true`):

```powershell
cargo build --release --locked
cargo build --release --locked --manifest-path src-tauri/Cargo.toml --target-dir src-tauri/target

# Outputs:
#   target\release\exo-switch.exe              (proxy, API, dashboard, tray)
#   src-tauri\target\release\exo-switch-ui.exe (native Tauri window)
```

<br />

## Troubleshooting

- **Window doesn't open in the native Tauri shell** — Make sure `exo-switch-ui.exe` and `WebView2Loader.dll` sit in the same folder as `exo-switch.exe` (the installer handles this automatically). If missing, Exo falls back to an Edge/Chrome app window.
- **Port `8791` already in use** — Exo Switch automatically chooses another local port. Re-run wiring for tools that cached the previous route; the active address is shown in the dashboard and tray tooltip.
- **Codex still pointing to an old provider** — Open **Wiring & Engine** and re-apply wiring, or click **Restore Backup** to revert `~/.codex/config.toml`.
- **Need help or want to share a provider preset?** Join the [Exo Switch Discord](https://discord.gg/mp72DbHSK).

<br />

## License

Released under the [MIT License](LICENSE). See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for bundled library licenses.
