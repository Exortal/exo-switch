<div align="center">

<br />

<img src="assets/icon.png" alt="Exo Switch" width="96" height="96" />

# Exo Switch

**A native Windows & Linux desktop proxy, provider switcher, and live traffic console for AI coding tools.**

Keep long coding sessions alive across **Codex**, **Claude Code**, **OpenCode**, **Gemini CLI**, **DeepSeek Harness**, and 13 additional harnesses—with real-time token routing, verified failover, model-integrity protection, and a zero-bloat Tauri interface.

<br />

[![Version](https://img.shields.io/badge/version-2.0.4-7B5BFB?style=for-the-badge)](https://github.com/Exortal/exo-switch/releases/latest)
[![Windows](https://img.shields.io/badge/Windows-x64-15181E?style=for-the-badge&logo=windows11&logoColor=ECEEF2)](#download--install)
[![Linux](https://img.shields.io/badge/Linux-x64-15181E?style=for-the-badge&logo=linux&logoColor=ECEEF2)](#linux-x64)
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

## First launch and migration

First launch opens **Setup** with artwork suppressed. Choose **Hide mascot and desktop artwork** and finish to keep Exa hidden, including the desktop overlay. Palette (primary, secondary and tertiary), corner radius, blur and expressive motion are local to the browser or desktop window profile; mascot visibility and setup completion are saved by the proxy. Returning users can reopen Setup with **?**. Skipping does not import, probe or wire a provider.

- **Bring providers from CC Switch:** choose the detected SQLite database (opened read-only) or a provider JSON file, including per-app configurations. Provider IDs, selected Codex endpoint, models, supported protocol metadata, keys, mirrors and failover order are used where available. Custom base paths are preserved. Database usage totals are a separate opt-in in Setup. The result counts new, updated, unchanged and skipped entries and those needing credentials. Entries with ambiguous or missing addresses are skipped instead of guessing where to send their keys. This is not a full restore of CC Switch prompts, skills, MCPs, vendor OAuth sessions or opaque metadata.
- **Bring providers from 9Router or OmniRoute.** Choose a 9Router database JSON export or an OmniRoute legacy settings JSON export. Setup previews custom OpenAI Chat, Responses and Anthropic nodes, matches active API keys by node ID, and reports skipped nodes and unmapped accounts. Confirm to save. Existing provider IDs are preserved. Built-in services, OAuth sessions, client-facing gateway keys, combos and usage history are excluded.
- **Connect session accounts.** Choose Codex `auth.json`, Claude Code credentials JSON containing `claudeAiOauth.accessToken`, or enter an access token and select its service. Tokens stay in memory and go to the corresponding fixed official endpoint with redirects disabled. Reimport after expiry or restart. Codex requires streaming Responses. Select **Allow rotation** to use additional imported accounts. For a self-hosted subscription gateway, choose **Local sub2api** (`http://127.0.0.1:8080/v1`) in the provider drawer and enter a key issued by your gateway; for a web-backed model bridge choose **Local web2api** (`http://127.0.0.1:8081/v1`) and select the protocol that build exposes. Sub2API accepts `responses`, `anthropic` and compatible groups; Gemini-web2api commonly exposes `chat_completions` plus native Gemini and optionally Responses. If a local server disables authentication, enter a placeholder key such as `none`.

## Chats and shared tools

- **Chats:** search and read old chats from every supported app in one place, then continue one in a terminal or copy its command. Exo only reads the apps' files. Its search index is `chats.db` in Exo's data folder and holds the text of your chats, so treat it like the chats themselves.
- **Tools:** set up MCP servers, instructions (`CLAUDE.md`, `AGENTS.md`, `GEMINI.md`) and skills once, then switch them on per app. Exo never replaces an app's own entry with the same name. Changes to servers and instructions can be undone; a removed skill is moved to `removed_skills` in Exo's data folder. Rules that CC Switch keeps in the same files stay where they are.
- **Find skills:** browse the skills in a list of GitHub repositories that you can change, or search the public directory at skills.sh. Exo keeps one copy and switches it on for the apps you choose. **Check for updates** in Skills shows newer versions. Your old copy moves to `removed_skills`. Exo downloads from GitHub only when you open or refresh this list, install, update or check for updates. A search sends your words to skills.sh.
- **App plugins:** install, switch, update and remove the plugins of Claude Code, Codex, Grok Build, MCode, OpenClaw and Pi. Exo runs the app's own command for this, so the app must be installed as a terminal command. MCode has no command for updates. Marketplaces can be changed for Claude Code, Codex and Grok Build. If a Claude Code plugin wants to run a command to install itself, Exo gives you the line to run in a terminal instead of agreeing for you.

## Usage, Apps and Settings

- **Usage:** cost, requests, tokens and cache hits for any period, from Exo's own log and the apps' logs. Filter by app, provider, model or status, open a request to see what each part cost, set your own prices, and save what you see as a CSV file. Costs are estimates at list prices.
- **Apps:** connect an app, choose its models from several providers, undo the last change or take Exo out.
- **Settings:** backup providers, model upgrades, long chats, request limits, privacy, updates and backups. Release notes open from the tag icon in the footer.

## Routing and workspace tools

| Control | Behavior |
| --- | --- |
| Align Codex history | After wiring Codex, quit its clients and review **Align Codex history** on the Apps page. Exo calls the separately installed [codex-threadripper CLI](https://github.com/Wangnov/codex-threadripper) on PATH with the stable `custom` provider. Its backups are in `backups/` beside each database; its rollout journal covers session metadata. Busy or unsafe files can be skipped: check the report before retrying. No chats are moved by Setup. |
| Edit workspace | Edit Codex, Claude Code, Gemini CLI and OpenCode user instructions, skills and MCP sections. Pi, Oh My Pi and Copilot have instruction and skill editors. OpenClaw uses its default workspace. Hermes and the shared agents directory have skill editors. For the other wired harnesses, the picker discovers existing AGENTS.md files, skills directories and conventional mcp.json files. The JSON editor recognizes the mcpServers section. JSON MCP editing preserves unrelated settings and requires strict JSON. Saves check for stale edits and back up the original. |
| Local plugin marketplaces | Select a checked-out Codex or Claude Code marketplace directory in **Edit workspace** to resolve local entries to their plugin manifests and versions. External references are labeled. This is separate from Exo Switch's own local plugin host below. |
| Local plugins | Open **Apps → Plugins** to load reviewed folders from `~/ExoProxy/plugins/`. Declarative `provider.route` rules pin a provider/model, `provider.observe` writes bounded JSONL telemetry, explicit actions integrate harnesses, providers or app workflows, and `provider.quota` lets a provider-scoped action format a host-provided quota report for one selected account, without receiving credentials. Included samples: routing + telemetry, a native-first harness themer (Codex `.tmTheme` + `[tui]` and Desktop `[desktop]` chrome themes, OpenCode theme JSON + `cli.json` and an OpenCode Desktop GUI theme plugin, Claude Desktop injection/patch only where no native config exists) and an OAuth quota viewer for Codex/Anthropic usage. The host is off by default, validates manifests and runs commands with a minimal environment and timeout. See [docs/PLUGINS.md](docs/PLUGINS.md) and [plugins/](plugins/). |
| OpenCode wiring | Rewiring the same provider preserves model capabilities, limits, variants and adapter settings. See [OpenCode wiring](docs/OPENCODE.md) for per-provider overrides in `~/ExoProxy/opencode-overrides.json`. |
| Provider and model notes | Edit the provider note under **Edit / Keys** and a model note from its catalog entry. The route prepends the provider note, then the matching model note, before the harness instructions. Failover selects notes from the provider and model that receive the request. |
| Batch actions | Choose **Select providers** to scan, test or remove a subset. **All listed** follows the current filter. |
| Model picker and aggregation | Keep using the dashboard filters and the ordered, model-aware failover queue. **Aggregation** publishes selected IDs at `/v1/models` as `exo/<provider>/<model>`. These pin **both** provider and model; no silent fallback to another relay. Clear the selection to restore ordinary listing. |
| Wire formats | Clients can use Chat Completions, Responses, Anthropic Messages and Gemini `generateContent` / `streamGenerateContent`. Select a native upstream protocol in the provider editor to bridge other clients. Matching-native paths preserve vendor fields such as signed thinking blocks. Cross-format adapters support ordinary text, streaming and common tool calls, but cannot promise vendor-specific reasoning/signatures or server-tool parity. Token counting requires a matching native provider. |
| Stealth Protection | Strict routing caps retries and speculative protocol changes. The provider drawer has separate controls for key pinning and activation probes. Session accounts follow their import-time rotation choice. |
| Privacy Guard | Choose credential, email, IP and labeled-name masking and whether tool arguments and results are scanned. By default, matched values in a result are masked while surrounding text remains readable. Replies restore known placeholders. Recognized write/edit tools restore file contents and keep paths masked. An additional switch restores all decoded tool argument values, including paths and commands. Matching is heuristic. Images, opaque reasoning, arbitrary names and unrecognized values can pass through. |
| Decacher | Opt-in cache-busting strategies: `prompt_cache_key` for Responses, `session_affinity` for relays that key on request/session headers, `prompt_nonce` for prompt-prefix caches, or `aggressive` for all three. A per-provider override can disable or select a strategy independently. This raises costs and quota usage. See [docs/DECACHER.md](docs/DECACHER.md). |
| External Cache | Opt-in disk-backed exact-response cache for repeated POSTs, with configurable directory, TTL, entry cap and local hit/miss/write stats. Privacy Guard and active Decacher modes bypass it. Streaming responses are cached only after completion. It is not a semantic cache or a provider prompt cache. See [docs/EXTERNAL_CACHE.md](docs/EXTERNAL_CACHE.md). |
| Silent Compaction | Automatic long-session compaction on `/v1/responses` (including inbound `zstd`/`gzip`/`deflate`/`br` Codex payloads). Stays zero-touch below 86 model turns, then folds older steps into a bounded summary (long messages, tool arguments and results can be truncated) behind a monotonic prefix-cached watermark, repairs mid-chat `encrypted_content` errors, rotates RFC 9562 UUIDv7 session aliases on per-session caps, and recovers from HTTP 200 SSE `response.failed` or premature stream closes. |
| Reasoning-loop guard | The always-on native Responses protection from [upstream #6](https://github.com/Exortal/exo-switch/issues/6) stops repeated empty reasoning events and reports `reasoning_loop_detected`. It does not replay the interrupted stream. |
| Blocked models | Add exact IDs alongside the built-in Luna rule. Disable **Notify on blocked fallbacks** for quiet enforcement; disallowed models are still blocked and excluded from catalogs. |
| Provider User-Agent | Set **Upstream User-Agent** under **Edit / Keys** for a provider that documents a particular client header. Blank uses the normal client/compatibility behavior. This changes only a header, not harness capabilities or account permissions. |

Codex wiring, the workspace editor and history alignment use an absolute `CODEX_HOME` if set, otherwise `~/.codex`. Review the history status report before syncing.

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

### Windows x64 (Installer or Portable)

1. Download **`ExoSwitch-Setup-v2.0.4.exe`** and **`SHA256SUMS.txt`** from the [GitHub Releases](https://github.com/Exortal/exo-switch/releases/latest) page.
2. *(Optional)* Verify the checksum in PowerShell:
   ```powershell
   Get-FileHash .\ExoSwitch-Setup-v2.0.4.exe -Algorithm SHA256
   Get-Content .\SHA256SUMS.txt
   ```
3. Run **`ExoSwitch-Setup-v2.0.4.exe`**. It installs per-user under `%LOCALAPPDATA%\ExoSwitch` (no administrator rights required), creates Start Menu and Desktop shortcuts, and opens Exo Switch immediately.

Prefer a portable folder? Download **`exo-switch-v2.0.4-windows-x64.zip`**, extract it, and run **`exo-switch.exe`** while keeping **`exo-switch-ui.exe`** in the same folder.

> **Prerequisite:** Windows 10/11 x64 with Microsoft Edge WebView2 Runtime (pre-installed on Windows 11).

### Linux x64

1. Download **`exo-switch-v2.0.4-linux-x64.tar.gz`** and **`SHA256SUMS.txt`** from [GitHub Releases](https://github.com/Exortal/exo-switch/releases/latest).
2. Extract and install per-user (`~/.local/lib/exo-switch`, `~/.local/bin/exo-switch`, desktop launcher, icon, StatusNotifierItem tray):
   ```bash
   sha256sum -c --ignore-missing SHA256SUMS.txt
   tar -xzf exo-switch-v2.0.4-linux-x64.tar.gz
   cd exo-switch-v2.0.4-linux-x64
   ./install-linux.sh          # add --autostart to enable XDG login autostart
   ```
3. **Headless / server / browser-only**: download **`exo-switch-linux-x64`** directly (`chmod +x exo-switch-linux-x64 && ./exo-switch-linux-x64 --headless`) — zero GTK/WebKitGTK dependencies required.

> **Desktop window prerequisite on Linux:** `libwebkit2gtk-4.1` and `gtk3` (e.g. `sudo apt install libwebkit2gtk-4.1-0 libgtk-3-0`). Without them, `exo-switch` still runs natively in the system tray and opens the dashboard in your browser.

<br />

## SHA-256 Verified Auto-Updates

Exo Switch checks GitHub Releases directly from the footer or **Settings → Startup and updates**:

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
| `%LOCALAPPDATA%\ExoSwitch` | Default install directory (`exo-switch.exe`, `exo-switch-ui.exe`) |
| `~/ExoProxy/proxy_config.json` | Providers, API keys, routing rules, and engine settings |
| `~/ExoProxy/turbo_trace.log` | Live proxy request & retry diagnostic trace |
| `~/ExoProxy/usage_stats.json` | Local token & cost analytics cache |
| `~/ExoProxy/plugins/` | Reviewed local plugin folders (`<slug>/exo-plugin.json`) |
| `~/ExoProxy/external-cache/` | Default disk-backed exact-response cache directory |
| `~/ExoProxy/codex_config.backup.toml` | Automatic first-time backup of `~/.codex/config.toml` |
| `EXO_SWITCH_HOST` / `EXO_SWITCH_PORT` | Override default `127.0.0.1` / `8791` bind address |
| `EXO_SWITCH_REPO` | Override GitHub auto-update repository (default: `Exortal/exo-switch`) |

</details>

<br />

## Build from Source

**Windows:** Windows 10/11 x64, [Rust (MSVC)](https://rustup.rs), and [Inno Setup 6](https://jrsoftware.org/isinfo.php) (only for the installer):

```powershell
# Quick build + install to %LOCALAPPDATA%\ExoSwitch
.\build.bat
```

**Linux:** Ubuntu/Debian (`sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev pkg-config`) + [Rust](https://rustup.rs):

```bash
# Quick build + install to ~/.local/lib/exo-switch
./build-linux.sh
```

Or compile manually with the exact release flags (`opt-level = 3`, `lto = "fat"`, `codegen-units = 1`, `strip = true`):

```powershell
cargo build --release --locked
cargo build --release --locked --manifest-path src-tauri/Cargo.toml --target-dir src-tauri/target

# Outputs:
#   target/release/exo-switch[.exe]              (proxy, API, dashboard, tray)
#   src-tauri/target/release/exo-switch-ui[.exe] (native Tauri window)
```

To validate without real providers, credentials, or chat history:

```powershell
cargo test --locked
cargo test --locked -- --ignored      # optional: internet, Claude Code and codex-threadripper on PATH, disposable history
node scripts/demo.mjs                 # the page with made-up data on http://127.0.0.1:8977
node scripts/smoke-dashboard.mjs      # Node 22+ and Chromium; CHROME_BIN can select a binary
```

<br />

## Troubleshooting

- **Window doesn't open in the native Tauri shell** — Make sure `exo-switch-ui.exe` sits in the same folder as `exo-switch.exe` (the installer handles this automatically). If missing, Exo falls back to an Edge/Chrome app window.
- **Port `8791` already in use** — Exo Switch automatically chooses another local port. Re-run wiring for tools that cached the previous route; the active address is shown in the dashboard and tray tooltip.
- **Codex still pointing to an old provider** — Open **Apps** and connect Codex again, or click **Restore Backup** to revert `~/.codex/config.toml`.
- **Need help or want to share a provider preset?** Join the [Exo Switch Discord](https://discord.gg/mp72DbHSK).

<br />

## License

Released under the [MIT License](LICENSE). See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for bundled library licenses.
