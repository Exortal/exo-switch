<div align="center">

<br />

<img src="assets/icon.png" alt="Exo Switch" width="92" height="92" />

# Exo Switch

**Native Windows desktop proxy, provider switcher, and live traffic console for AI coding tools.**

Keep long coding sessions alive across **Codex**, **Claude Code**, **OpenCode**, **Gemini CLI**, and **DeepSeek Harness**—with real-time token routing, verified failover, model-integrity protection, and a zero-bloat Tauri window.

<br />

[![Release](https://img.shields.io/badge/release-v2.0.0-7B5BFB?style=for-the-badge)](https://github.com/Exortal/exo-switch/releases/latest)
[![Platform](https://img.shields.io/badge/Windows-x64-15181E?style=for-the-badge&logo=windows11&logoColor=ECEEF2)](#download--install)
[![Built with Rust](https://img.shields.io/badge/Rust-Native%20LTO-15181E?style=for-the-badge&logo=rust&logoColor=ECEEF2)](Cargo.toml)
[![License](https://img.shields.io/badge/License-MIT-15181E?style=for-the-badge)](LICENSE)
[![Discord](https://img.shields.io/badge/Discord-Join%20Community-5865F2?style=for-the-badge&logo=discord&logoColor=white)](https://discord.gg/mp72DbHSK)

<br />

[Download v2.0.0](#-download--install) · [Interface Tour](#-interface-tour) · [What's New](#-built-for-long-coding-sessions) · [Auto-Updates](#-sha-256-verified-auto-updates) · [Security & Privacy](#-security-privacy--local-paths) · [Build from Source](#-build-from-source)

<br />

<img src="assets/screenshots/02-traffic-shield.png" alt="Exo Switch v2.0 — Live Routing Map, Load Card, and Global Server Locations" width="100%" />

</div>

<br />

## Why Exo Switch

Third-party relays and AI coding tools are great until a `429` storm kills a 20-minute refactor, an upstream silently downgrades your model mid-session, or a heavy Electron app eats half a gigabyte of RAM in the background.

**Exo Switch** runs locally on `127.0.0.1:8791` as a fast native Rust proxy (`exo-switch.exe`) in your Windows System Tray, paired with a separate Tauri desktop window (`exo-switch-ui.exe`) that exits completely when closed—using **zero WebView2 RAM** while your proxy stays live. One click wires your coding tools, and every key, log, and metric stays strictly on your machine.

<br />

## Interface Tour

### 1. Multi-Provider Switcher & Grouped Model Catalog
Switch active providers and models in one click, scan `/v1/models` catalogs grouped cleanly by vendor (OpenAI, Claude, DeepSeek, Gemini, and more), benchmark primary + mirror endpoints, and see real-time model latencies before sending traffic.

<p align="center">
  <img src="assets/screenshots/01-providers-health.png" alt="Exo Switch v2.0 — Providers and Grouped Model Catalog" width="98%" />
</p>

<br />

### 2. Live Routing Console, Load Card & Server Locations Map
Watch prompts flow from Codex, Claude Code, OpenCode, and CLI tools through Exo in real time. Track requests/min and tokens/min against your busiest minute, and inspect where your configured provider endpoints respond from on an interactive dot-matrix world map.

<p align="center">
  <img src="assets/screenshots/02-traffic-shield.png" alt="Exo Switch v2.0 — Live Routing, Load Card, and Server Locations" width="98%" />
</p>

<br />

### 3. Native Token, Cache Hit & Spend Analytics
Reconstruct all-time token usage, cache hit rates, first-token latency (TTFT), and estimated API cost across Codex, Claude Code, Gemini CLI, and Exo's own proxy log—including sessions from before you installed Exo Switch. Scrub any hour or day, filter by provider or model, and inspect top models at a glance.

<p align="center">
  <img src="assets/screenshots/03-tokens-analytics.png" alt="Exo Switch v2.0 — Token, Cache Hit, and Cost Analytics" width="98%" />
</p>

<br />

### 4. One-Click Tool Wiring, Live Context Meters & Failover
Wire Codex Desktop, Claude Code, OpenCode, Gemini CLI, DeepSeek Harness, and Windows CLI environment variables in one click—with live circular context-window meters for every active session and strict model-locked circuit breakers underneath.

<p align="center">
  <img src="assets/screenshots/04-auto-update.png" alt="Exo Switch v2.0 — Multi-Tool Wiring, Context Meters, and Failover" width="98%" />
</p>

<br />

## Built for Long Coding Sessions

<table>
  <tr>
    <td width="50%" valign="top">
      <h3>Native Tauri Window + Zero-RAM Tray</h3>
      Clean neutral-dark desktop UI with custom accent colors, transparency controls, working glow, and a collapsible provider rail (<code>Ctrl+B</code>). Closing the window exits <code>exo-switch-ui.exe</code> completely while the lightweight Rust proxy stays active in the tray.
    </td>
    <td width="50%" valign="top">
      <h3>Concurrent Multi-Stream Proxy</h3>
      Multiple responses stream simultaneously on a single API key, so parallel tool calls, benchmarks, and coding subagents never serialize into timeouts.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>429 Absorption &amp; Stream Recovery</h3>
      Absorbs upstream rate limits with 10-second capped jittered backoff, honors <code>Retry-After</code> headers, holds 30-second TCP keepalives for long thinking turns, and transparently retries empty or prematurely closed streams.
    </td>
    <td width="50%" valign="top">
      <h3>Hard Anti-Luna Guard + Exa Overlay</h3>
      Blocks silent upstream model downgrades across 7 checkpoints and notifies you immediately with <strong>Exa</strong>, an always-on-top mascot overlay—while upgrading Codex's background helper Luna calls to your active model.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>Verified-Live Failover &amp; Provider Watchdog</h3>
      Never fails over into a dead backup—candidates must pass live model probes, while runtime faults trip an exponential circuit breaker (<code>90s → 6m → 18m → 1h</code>). Auto-check alerts you to new/missing models, outages, and recoveries.
    </td>
    <td width="50%" valign="top">
      <h3>Universal protocol bridges</h3>
      Run Anthropic (<code>/v1/messages</code>), Gemini (<code>generateContent</code>), and DeepSeek (<code>/v1/chat/completions</code>) providers natively inside Codex Desktop through Exo's built-in streaming protocol bridges.
    </td>
  </tr>
</table>

<br />

## Download & Install

### Recommended — Windows Installer (x64)

1. Download **`ExoSwitch-Setup-v2.0.0.exe`** and **`SHA256SUMS.txt`** from the [GitHub Releases](https://github.com/Exortal/exo-switch/releases/latest) page.
2. *(Optional)* Verify the SHA-256 checksum in PowerShell:
   ```powershell
   Get-FileHash .\ExoSwitch-Setup-v2.0.0.exe -Algorithm SHA256
   Get-Content .\SHA256SUMS.txt
   ```
3. Run **`ExoSwitch-Setup-v2.0.0.exe`**. It installs per-user into `%LOCALAPPDATA%\ExoSwitch` (no administrator rights required), creates Start Menu and Desktop shortcuts, registers cleanly in Windows Installed Apps, and launches right into the Tauri window.

### Portable Archive (No Installer)

Prefer a portable folder? Download **`exo-switch-v2.0.0-windows-x64.zip`**, extract it, and run **`exo-switch.exe`** while keeping **`exo-switch-ui.exe`** and **`WebView2Loader.dll`** in the same folder.

> **Prerequisite:** Windows 10/11 x64 with Microsoft Edge WebView2 Runtime (pre-installed on Windows 11).

<br />

## SHA-256 Verified Auto-Updates

Check for updates anytime from the topbar or **Wiring & Engine → Updates**:

1. **Strict Host Allowlist** — Downloads are restricted exclusively to official GitHub release hosts (`github.com`, `objects.githubusercontent.com`, `release-assets.githubusercontent.com`, `github-releases.githubusercontent.com`).
2. **Mandatory Checksum Enforcement** — Computes a pure-Rust RFC 6234 SHA-256 digest and verifies it against `SHA256SUMS.txt`. Any release without a matching checksum is refused.
3. **Full-App Silent Upgrade** — Runs the verified `ExoSwitch-Setup` installer silently after Exo closes, replacing both `exo-switch.exe` and `exo-switch-ui.exe` together and relaunching automatically. If anything fails, your previous version restarts safely.

<br />

## Security, Privacy & Local Paths

- **Loopback-Only by Default** — Binds strictly to `127.0.0.1:8791` (overrideable via `EXO_SWITCH_HOST` / `EXO_SWITCH_PORT`).
- **Zero Telemetry, Local Keys** — API keys stay on your machine in `~/ExoProxy/proxy_config.json`, remain masked in the UI with hold-to-reveal, and are sent only to the upstream provider you select.
- **Placeholder Local Token** — Wired tools send a sanitized placeholder token (`EXO_PROXY_KEY`) that Exo strips before forwarding your real key upstream.
- **One-Click Config Backup** — Before modifying `~/.codex/config.toml`, Exo creates an automatic backup at `~/ExoProxy/codex_config.backup.toml` that you can restore in one click.
- **Public Reproducible CI Builds** — Every official release is compiled on GitHub's clean `windows-latest` runners via [`.github/workflows/release.yml`](.github/workflows/release.yml) with published `SHA256SUMS.txt` hashes.

> **Note on Windows SmartScreen:** Exo Switch is an open-source, currently unsigned native Rust binary that runs a local proxy and self-updater, so Windows SmartScreen may show an "Unknown publisher" prompt on first launch. You can verify the SHA-256 checksum against the public GitHub Actions build log or compile directly from source below.

<details>
<summary><strong>Exact Local File Paths &amp; Environment Variables</strong></summary>

| Path / Variable | Purpose |
| :--- | :--- |
| `%LOCALAPPDATA%\ExoSwitch\` | Default install directory (`exo-switch.exe`, `exo-switch-ui.exe`, `WebView2Loader.dll`) |
| `~/ExoProxy/proxy_config.json` | Providers, API keys, routing rules, and engine settings |
| `~/ExoProxy/turbo_trace.log` | Rotating live proxy diagnostic trace (2 MB cap) |
| `~/ExoProxy/usage_stats.json` | Local token & cost analytics cache |
| `~/ExoProxy/server_locations.json` | Cached server IP geolocation for the world map (7-day TTL; IPs only, never keys) |
| `~/ExoProxy/codex_config.backup.toml` | Automatic first-time backup of `~/.codex/config.toml` |
| `EXO_SWITCH_HOST` / `EXO_SWITCH_PORT` | Override default `127.0.0.1` / `8791` bind address |
| `EXO_SWITCH_REPO` | Override GitHub auto-update repository (default: `Exortal/exo-switch`) |

</details>

<br />

## Coming from CC Switch

Bring your [CC Switch](https://github.com/farion1231/cc-switch) providers along instead of retyping them. In **Wiring & Engine → Import from CC Switch**, pick either:

- the **SQL backup** CC Switch writes under *Settings → Data → Export SQL Backup* (CC Switch 3.10 and newer), or
- its older **`config.json`** from `~/.cc-switch`.

The file is read by the local proxy and never uploaded. Codex, Claude Code, OpenCode and Gemini CLI providers come across with their base URL, credentials, wire protocol, default model, static headers and alternate endpoints (as mirror URLs). A field CC Switch has no counterpart for starts at its Exo Switch default, and one Exo Switch has no place for is left behind. Providers already in Exo Switch are never overwritten, and anything that could not be imported is listed with its reason.

Base URLs that do not end in `/v1`, such as `…/plan/v3`, come across exactly as typed. Every provider has a **URL suffix** (`/v1` by default, under *Edit Provider*): it is what gets appended to the base URL and its mirrors when missing, another path can be set instead, and leaving it blank uses the URL as is.

<br />

## AGENTS.md per Provider and per Model

A harness's `AGENTS.md` tells the model how to work. Exo Switch adds a note layer for what the harness cannot know: the route a request takes.

- **Provider AGENTS.md** (*Edit Provider*) is for the endpoint: it stops at 100 turns a session, it drops images over 1 MB, it needs a particular working style to stay under its rate limit.
- **Model AGENTS.md** (select a model in the catalog, then **Model AGENTS.md**) is for one model's habits: it keeps failing the same task the same way, or it stands in for another model whose response shape it should copy.

Notes are shipped in front of everything else the harness sends, so they come ahead of harness-level `AGENTS.md` on every request that provider or model serves, whichever of the Responses, Chat Completions, Anthropic, and Gemini formats the upstream speaks. On failover, the notes of the provider that actually answers are the ones shipped. A blank note removes it, and models that carry one are marked in the catalog.

## Multiple credentials and batch actions

Each provider can hold several credentials in one list. Plain entries are API keys. Entries prefixed with `oauth:`, `oauth://` or `bearer:` are OAuth access tokens and are sent as `Authorization: Bearer …`. Exo rotates credentials after an authentication failure or rate limit when **Credential rotation** is enabled in **Wiring & Engine**. A credential that returns 401 or 403 is cooled down for the configured period before it is tried again. The setting applies to API keys and OAuth tokens together.

The checklist button in the provider sidebar turns the list into a multi-select batch view. Tick providers, then use **Scan**, **Test**, or **Remove** together; **All listed** selects the visible rows, or clears them when every visible row is already ticked. **Done** or `Escape` leaves selection mode, and the individual provider controls remain available for smaller runs.

<br />

## Build from Source

**Prerequisites:** Windows 10/11 x64, [Rust (MSVC)](https://rustup.rs), and [Inno Setup 6](https://jrsoftware.org/isinfo.php) (only needed to build the `.exe` installer).

```powershell
# Quick build + install to %LOCALAPPDATA%\ExoSwitch
.\build.bat
```

Or compile manually with the exact release profile (`opt-level = 3`, `lto = "fat"`, `codegen-units = 1`, `strip = true`):

```powershell
cargo build --release --locked
cargo build --release --locked --manifest-path src-tauri/Cargo.toml --target-dir src-tauri/target

# Outputs:
#   target\release\exo-switch.exe              (proxy, API, dashboard, tray)
#   src-tauri\target\release\exo-switch-ui.exe (native Tauri window)
```

<br />

## Troubleshooting

- **Native Tauri window doesn't open** — Make sure `exo-switch-ui.exe` and `WebView2Loader.dll` are in the same folder as `exo-switch.exe` (handled automatically by the installer). If missing, Exo falls back to an Edge/Chrome app window.
- **Port `8791` already in use** — Check the Windows System Tray for a running Exo Switch instance, or set `EXO_SWITCH_PORT=8792` and re-apply wiring in **Wiring & Engine**.
- **Want to revert Codex back to its original config** — Open **Wiring & Engine** and click **Restore Backup** on the Codex Desktop card.
- **Questions or provider presets?** Join the [Exo Switch Discord](https://discord.gg/mp72DbHSK).

<br />

## License

Released under the [MIT License](LICENSE). See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for bundled component licenses.
