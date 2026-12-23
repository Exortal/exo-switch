# Changelog

## v1.4.0 | 2026-12-24 | A native window and a live view of your traffic

Exo Switch now runs in its own Tauri window, and the dashboard shows where tokens are going while they move.

### New
- Tauri window with its own title bar, in place of the Edge or Chrome app window
- Routing map with live token counts from provider to Exo to tool
- Load card with requests, tokens per minute and your busiest minute
- Context meter for every wired tool
- World map of provider server locations
- Speed test for the primary address and every mirror
- Model catalog grouped by maker, with icons
- Exa, a mascot who appears on top of your other windows when a Luna model is blocked
- Auto check for the providers you choose: new or missing models, outages and recoveries
- Working glow on everything that is running, in a color you choose
- Transparency, accent color and animation settings
- Changelog page and Discord link
- Windows installer, and updates that replace the app and its window together

### Improved
- Several answers can stream at once on a single API key
- Updates without a matching checksum are refused
- Neutral dark theme without blur or glow layers
- Provider list collapses to letter icons (Ctrl+B)
- Faster startup, with session logs read after the window is up
- Only the open tab is redrawn while traffic is flowing
- API keys stay masked, with hold to reveal
- Web fonts removed

### Fixed
- Saving engine settings no longer turns history trimming back on
- Build script stops when a file could not be copied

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
