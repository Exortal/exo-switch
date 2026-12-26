# Changelog

## Unreleased

- Restore provider and model instructions and provider multi-select actions from PR #4.
- Preview custom provider imports from 9Router and OmniRoute and import Claude Code session credentials.
- Edit additional harness workspaces, resolve local marketplace entries, and configure a local sub2api gateway.
- Configure redaction categories, tool handling, Stealth key pinning and activation probes.
- Carry JSON output schemas, tool choices and supported image parts across protocol bridges.

## v2.0.3 | 2026-12-26 | Bulletproof Auto-Update, Security & Full-Stack Polish

Delivers a completely rebuilt SHA-256 verified auto-update pipeline for Windows (Installer & Portable) and Linux x64, along with comprehensive proxy, wire-adapter, CC Switch, Dubias, Linux, and UI hardening.

### New
- **Bulletproof Cross-Platform Auto-Updater**: Dedicated HTTPS-only updater client that follows GitHub release asset redirects (`github.com` to `objects.githubusercontent.com`) with strict repo & host binding, live SSE download progress bar, 200 MiB size cap, automatic GitHub API rate-limit fallback (`/releases/latest` redirect + `SHA256SUMS.txt`), and smart Windows Installer vs Portable `.zip` selection
- **Seamless Update Recovery**: Dedicated `exo-switch.updating` marker, Tauri live version-change detection (auto-reloads on upgrade), browser `/_api/health` restart polling (no more `ERR_CONNECTION_REFUSED`), clean native tray icon removal on restart, and `UsePreviousAppDir=no` + process-exit polling in Inno Setup
- **Claude 4.6 / 5.x Adaptive Thinking Bridge**: Maps reasoning effort (`none`/`minimal`/`low` to `low`) and omits `temperature` when adaptive thinking is active on Anthropic Messages requests
- **Aggregated Compaction Routing**: Routes `POST /v1/responses/compact` through `exo/<provider>/<model>` aggregation targets seamlessly

### Improved
- **CC Switch 4.0.62 Round-Trip Compatibility**: Resilient JSON import (handles `null` fields, integer booleans, object-shaped endpoints, and stringified `settingsConfig`) plus lossless protocol preservation (`auto`, `responses`, `chat_completions`, `anthropic`, `gemini`) on export/import
- **Deterministic Privacy Guard**: Process-salted SHA-256 redaction markers preserve upstream prompt caching across turns, with `github_pat_` fast-path detection and `responses/compact` + `responses/input_tokens` coverage
- **Linux Native Reliability**: Thread-safe mutex + tombstone Unix environment management, clean tray/SSE shutdown (`notify_waiters`), proper child process reaping, GUI-only desktop app restart detection, and atomic Linux `.tar.gz` bundle updates with `exo-switch-ui` exit polling

### Fixed
- Fixed GitHub Releases HTTP 302 redirect failure during in-app updates and UTF-8 BOM handling in `SHA256SUMS.txt`
- Fixed invisible update badge CSS specificity in the footer corner and added automatic silent startup & periodic update checks
- Fixed Dubias `(pid, model)` endpoint caching, stopped OpenAI models on `Auto` from falling back to `/v1/messages`, serialized fingerprint loading, and resolved `exo/<pid>/<model>` in auto-verify
- Fixed loopback `Host`/`Origin` spoofing edge cases, Anthropic/Gemini `response.failed` stream errors, parallel tool-call buffering, Gemini `functionCall`-before-text index collision, single-auth `x-api-key` header parity, `pin_key` empty-key handling, `429` wait cap, `wire_codex` TOML escaping + atomic writes, Hermes YAML list indentation, and UI `Ribbon`/`Shredder`/shortcut/`no-mascot` edge cases

## v2.0.2 | 2026-12-25 | Stealth Anti-Detect Proxy & Runaway Reasoning Guard

Hardens upstream proxy traffic so strict relays see clean, native client requests out of the box, and stops runaway upstream reasoning loops before they freeze Codex.

### New
- **Full Native Linux Support (x64)**: StatusNotifierItem D-Bus system tray (`ksni`) with desktop notifications, XDG autostart, persistent user env vars (`env.sh` + `environment.d`), native Tauri WebKitGTK 4.1 window & overlay, Linux in-app auto-updater, and `install-linux.sh` / `build-linux.sh`
- **Stealth Protection (ON by default for all providers)**: Native HTTP/2 (`h2`) negotiation, `gzip`/`brotli` compression, JSON key-order preservation (`preserve_order`), real client `User-Agent` passthrough & caching, single-auth header parity (`Authorization` vs `x-api-key`), pinned primary key (no multi-key polling), capped retries, and zero silent cross-protocol conversion on `400` errors
- **Runaway Reasoning Loop Guard**: Detects stuck Responses SSE streams emitting 96+ consecutive empty, identical-length encrypted reasoning items within 30s and aborts cleanly with an SSE error frame—no partial-response retries, protecting Codex session history from multi-megabyte bloat
- **Multi-Protocol Routing, Model Aggregation & Workspace Tools**: Gemini/Anthropic/Chat cross-protocol adapters, `exo/<provider>/<model>` exact-provider aggregation, per-provider `User-Agent` override, exact-ID blocked model policy, opt-in Decacher, reversible Privacy Guard, improved CC Switch migration, session-only `auth.json` import, and loopback Codex workspace / history tools

### Fixed
- Preserved real `claude-cli/...` User-Agent instead of overwriting it with Chrome UA on Anthropic requests
- Preserved outbound `Content-Encoding` header for compressed client requests while stripping proxy-identifying headers (`x-forwarded-*`, `via`, `forwarded`)
- Cleaned up probe, balance, speedtest, and verify-identity headers (removed `originator`/`session_id` leaks on Anthropic probes and added cached real User-Agent everywhere)
- Prevented stale cached probe failures from blocking `Wire Via Proxy` in Stealth Mode

## v2.0.1 | 2026-12-25 | Dubias Model Check & Faster Proxy

Check whether a provider really gives you the model it claims, plus a much faster proxy.

### New
- **Dubias page**: tests a model's fingerprint, by hand or automatically, with a history and a report picture you can copy
- **Prompt test** with drawings side by side, and buttons that open the live pelican results on mozhenzhen.com
- **Exa pop-up** that shows each model being checked before a tool is wired
- **Hide my provider in pictures** option for shared reports
- **New mascots** and a glow around the window while Exo is working

### Improved
- **No forced wait between requests**, and many requests can run at the same time
- **More provider errors are retried**, including 408 and 520 to 530
- **Faster sign of life** when a provider is slow to answer

### Fixed
- **Codex tools now run on chat-only providers**
- **Answers that get cut off** are reported as failed instead of finished
- **CC Switch import**
- **Requests coming from other websites are refused**. Using your own domain name? Add it to `EXO_ALLOWED_HOSTS`

## v2.0.0 | 2026-12-24 | Native Tauri Desktop, Live Traffic Map & Full-App Installer

A ground-up evolution of Exo Switch: native desktop window, live token routing & world map, concurrent multi-stream proxy, Exa Anti-Luna overlay, new v2.0 brand identity, and a one-click Windows installer with full-app silent updates.

### New
- **Native Tauri desktop window** (`exo-switch-ui.exe`) with custom title bar and zero-RAM close-to-tray, replacing the Edge/Chrome app window
- **New v2.0 brand logo & icon set** across the Windows installer, taskbar, system tray, Tauri window, and README
- **Live Routing map** showing active token flow from providers through Exo to each wired tool
- **Load card** tracking requests/min, tokens/min against your busiest minute, and a 5-minute histogram
- **Server locations world map** displaying provider server regions
- **Context meters** for every wired tool
- **Mirror speed test** benchmarking the primary endpoint and every configured mirror
- **Model catalog grouped by maker**, with vendor icons
- **Exa**, an always-on-top mascot overlay that alerts you when a Luna model swap is blocked
- **Provider Auto-Check watchdog** for chosen providers: alerts on new/missing models, outages, and recoveries
- **Working glow** highlighting active items in your chosen accent color
- **Appearance settings** with transparency, accent color, and animation controls
- **Built-in Changelog tab** and Discord community link
- **Windows installer (`ExoSwitch-Setup-v2.0.0.exe`)** with per-user install and silent auto-updates that replace both the proxy and Tauri window together

### Improved
- **Concurrent SSE streaming**: multiple answers can now stream simultaneously on a single API key
- **Strict update security**: updates without a matching SHA-256 checksum are refused
- **Neutral dark theme** without heavy blur or glow layers, and web fonts removed
- **Collapsible provider sidebar** (`Ctrl+B`) down to compact letter icons
- **Faster startup**: session logs load after the window is already up, and only the open tab redraws during traffic
- **Masked API keys** with hold-to-reveal protection

### Fixed
- Saving Wiring & Engine settings no longer silently turns history trimming back on (`0` fallback bug)
- Build script now halts cleanly if any output file fails to copy

## v1.3.1 | 2026-12-23 | Steadier streams and faster recovery

Fixes for long Codex sessions: background compaction, dropped streams and slow rate limit recovery.

### Improved
- Rate limit retries wait 10 seconds at most, so open slots are caught sooner
- Requests are paced for a moment after a rate limit
- 30 second TCP keepalive for long thinking turns

### Fixed
- Background Luna requests are upgraded to your active model instead of blocked
- Empty or dropped streams are retried before Codex notices

## v1.3.0 | 2026-12-22 | Claude and DeepSeek inside Codex

Codex can now talk to Claude and DeepSeek providers through the built-in bridge.

### New
- Bridge from Codex to Claude and DeepSeek

### Improved
- Dashboard polish
- Updates come from Exortal/exo-switch by default

### Fixed
- Conversations no longer lose earlier context

## v1.2.0 | 2026-12-21 | First public release

The local proxy, provider switcher and token analytics, with verified updates.

### New
- In-app updates checked against SHA-256 sums
- Automated Windows builds on GitHub

### Fixed
- Wiring & Engine scrolls without cutting off panels
