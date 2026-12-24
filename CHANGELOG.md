# Changelog

## Unreleased

### New
- **Import from CC Switch**: bring providers over from a CC Switch SQL backup or its legacy `config.json` — base URL, API keys, wire protocol, default model, headers and alternate endpoints — without overwriting existing providers
- **AGENTS.md per provider and per model**: notes about an endpoint's limits or a model's habits, shipped ahead of your harness's own `AGENTS.md` on every request — across Responses, Chat Completions, Anthropic and Gemini formats, and on failover
- **URL suffix per provider**: base URLs on paths other than `/v1` (such as `/plan/v3`) are used exactly as typed instead of getting `/v1` appended, and import from CC Switch that way
- **Gemini and Anthropic protocol bridges**: accept Anthropic `/v1/messages` and Gemini `generateContent` requests at the local proxy, bridge them to Responses, and bridge Responses answers back with text, images, tools, usage and streaming preserved
- **Multiple credentials per provider**: rotate API keys and `oauth:`/`bearer:` access tokens on authentication failures and rate limits, with a configurable auth-failure cooldown
- **Material 3-aligned dashboard cleanup**: shared surface, outline, shape and focus-state tokens keep panels, controls and provider editing surfaces consistent
- **Batch actions**: multi-select providers in the sidebar to Scan, Test or Remove them together, with All listed/Clear plus Done and Escape

### Fixed
- Choosing "Anthropic /v1/messages" as a provider's protocol now survives saving the provider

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
