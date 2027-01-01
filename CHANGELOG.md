# Changelog

## Unreleased | Model-check evidence

### New
- Add an opt-in emulated read-only shell tripwire with an independent
  **Potentially unsafe** subverdict. Inspect commands and destination hints
  without executing them, reading real files or fetching payloads. No findings
  is not a safety guarantee; flagged behavior does not establish provider intent.
- Add opt-in count-only wrapper profiles, passive transport-marker observations,
  benign bilingual behavioral profiles and category-normalized review weights.
  No hidden instructions are requested/recovered, raw behavioral answers are not
  retained, and neither political behavior nor review weights identify a model.
- Use dynamic per-provider concurrency for model checks, or set a fixed cap and
  optional RPM limit. Independent rounds/checks can overlap; dependent tool and
  tokenizer steps stay ordered. Throttles lower either mode's working limit and
  use bounded, cancelable retries and supported reset headers (addresses #16).
- Configure Dubias score/agreement thresholds, independent rounds, capability
  passes and opt-in automatic extension without enabling optional checks on
  existing schedules. Rejected-request retries can add attempts.
- Select static SVG, SMIL, CSS-keyframe SVG, static or animated HTML with inline
  SVG, three-frame loops, or mixed Pelican challenges. Reports include animation
  bindings, primitive/frame diversity and exact/partial template-reuse evidence.
- Optionally compare artwork fingerprints with bounded, fixed-origin public
  PelicanBenchmark references. Save provenance, not source artwork; contributor
  labels and similarity never establish model identity.
- Run actual isolated Chromium, curl, Codex or Claude Code clients through a
  one-request loopback bridge. Provider credentials stay in Exo. Missing clients
  never silently fall back to HTTP, and original User-Agent presets remain
  clearly labeled as header-only options.
- Optionally classify differential input counts against Dubias's complete,
  pinned tokenizer bank with adaptive probes, repeated controls and conservative
  unknown-family handling. Tokenizer lineage does not identify model weights.
- Add independently scored dated knowledge questions with older controls and
  authoritative source links, separate from the reported training-cutoff probe.

### Reliability
- Exclude repeated fingerprint samples and keep protocol metadata separate from
  identity votes. Preserve provider authentication/rate-limit errors through
  headless clients and cancel owned processes and bridge work on Stop.
- Keep the Windows test rig noninteractive, use disposable harness/browser
  profiles, and close owned Chromium before smoke-profile cleanup.

See [Model checks](docs/MODEL_CHECKS.md),
[optional evidence and local execution](docs/DUBIAS_EXECUTION.md),
[tokenizer provenance and scoring](docs/DUBIAS_TOKENIZER.md), and
[concurrency and provider limits](docs/DUBIAS_CONCURRENCY.md) for limits and costs.
See [wrapper and behavior profiles](docs/DUBIAS_PROFILES.md) for methods, research
provenance, opt-ins and interpretation of weighted review coverage.

## v2.1.0 | 2026-12-29 | Many Providers, Balances & Safer Tool Calls

This proposed release combines BrokenDecoder’s Alpha (A1), PR #15 and the changes on main since v2.0.4. Choose models from several providers for one app; apps with a single model slot keep a separate list in Exo. Cross-provider tool calls use the selected wire format.

### New
- Connect an app to models from several providers at once, undo changes to its settings step by step, or remove Exo from it.
- Connect **b3 code**, T3 Code's server written in Blood, like any other app: pick its models from any provider, and see its requests on the Routing page. It needs a b3 code build that has the Exo Switch provider.
- See what is left at each provider in the list and on its page: money, or the 5 hour, weekly and monthly quota of a plan and when it starts again. Exo warns when little is left, and says why when a provider doesn't share it. Works with DeepSeek, OpenRouter, Kimi, GLM, MiniMax, SiliconFlow, StepFun, Novita, MiMo, OpenCode Go, Ollama Cloud, common relays, and signed-in ChatGPT and Claude accounts.
- Set a reasoning level per app and model. Exo translates it for compatible providers and can try a lower level after an explicit effort rejection.
- Offer low, medium and high thinking in OpenCode, and keep your own model settings and adapter there when the same provider is connected again (#14).
- Stop showing Exo's own address and "Proxy On" in the window. Pause and copy the address under Apps.
- The Routing page shows which app uses which model from which provider, with requests moving along the lines. Click an app, model or provider to follow it.
- Choose round, slight or square corners for the whole window under Appearance. Labels are plain text instead of pills, and dropdown lists match the rest of the page.
- Wire apps on the Providers page: providers on the left, then models, then the rules each app adds (ECC, instructions, skills, agents, MCP servers, hooks) and Exo's own, then apps, with lines between them. Click an app, tick models from any provider, pick a thinking level for each, and save. This replaces "Use in Codex" and the app buttons.
- Say why a model, provider or app can't be used, right where it is listed.
- Read chats with code blocks and grouped by day or folder, hide the steps in between, copy a message or the whole chat, and save it as Markdown or JSON.
- See which skills were really called, in which app and how many tokens they added, and how many tokens each app spends on its list of skills.
- Choose how many prompts Dubias sends (1, 2 or 3) and whether they go together or one by one, for providers with limits.
- Compare up to six providers and models with one prompt, side by side.
- Settings has one clear layout with plain words, and a change Exo can't save is no longer shown as saved.
- Choose the light around the window while Exo works: a flowing frame, the classic ring, or off.
- **On this PC** in Tools scans for skills, MCP servers and plugins that other programs, projects and plugins already have. Tick what you want in Exo; the originals stay as they are.
- Sync puts everything that is switched on under Tools back into the apps.
- Tools is a table with one column for each app. Tick single apps, or switch something in every app or everything in one app with one click.
- Add a searchable list of provider presets.
- Add Usage, Chats and Tools pages, and split Wiring & Engine into Apps and Settings.
- Find, install and update skills from GitHub repositories and skills.sh, for any app.
- Install, switch, update and remove the plugins of Claude Code, Codex, Grok Build, MCode, OpenClaw and Pi, and choose their marketplaces.
- Add `scripts/demo.mjs`, which runs Exo with made-up data to work on the page.
- Keep headers, unrelated settings and newer options when importing an older settings file, and say so when settings cannot be saved.
- Synchronize OpenCode V2 and existing legacy routes and preserve malformed configs for manual repair (#12, fixes #10).
- Limit Linux shutdown and relaunch to the current user, retry rejected launchers and honor XDG defaults (#9, #11).
- Check model policy before cache hits, skip failed streams and fallback writes, and preserve unrelated files when clearing the cache.
- Preview custom provider imports from 9Router and OmniRoute and import Claude Code session credentials.
- Edit additional harness workspaces, resolve local marketplace entries, and configure a local sub2api gateway.
- Configure redaction categories, tool handling, Stealth key pinning and activation probes.
- Carry JSON output schemas, tool choices and supported image parts across protocol bridges.
- Add local `web2api` alongside the existing `sub2api` provider preset and document their default local ports/protocol choices.
- Add opt-in local plugins with deterministic regex routes, JSONL provider telemetry, explicit harness/provider/app actions, a `provider.quota` bridge for session OAuth accounts, a native-first harness themer demo (native Codex/OpenCode TUI + Desktop config and an OpenCode Desktop GUI theme plugin, Claude Desktop injection/patch fallback), an OAuth quota viewer demo (Codex/Anthropic usage) and detailed docs.
- Add an opt-in External Cache for exact repeated responses with TTL/entry limits, streaming capture, Privacy Guard bypass and local status/clear controls.
- Expand Decacher into prompt-key, session-affinity, prompt-nonce and aggressive modes with per-provider overrides.

### Safety and compatibility
- Open the management dashboard from the tray, desktop window or private local launcher. A bare loopback address no longer grants access to keys, settings, history or event streams.
- Keep saved keys and custom header values out of provider reads and key-free backups. Confirm exports, mirror promotion and desktop restarts. Restore profile-specific Codex backups and roll back incomplete wiring.
- Choose which local histories can be read. Automatic network checks, catalog scans and on-wire model tests require a local opt-in. A catalog refresh never sends inference prompts. Restrict disk cache files to named buckets and rotate usage logs.
- Review provider counts, address changes and affected settings before importing a backup. Protect against concurrent edits; importing a file cannot grant local permissions. Ask separately before bringing in CC Switch usage history.
- Choose a new protocol per upstream candidate before the first response byte. In strict Auto mode, trying other protocols on the same provider is opt-in. Support keyless loopback endpoints, service-specific OAuth wiring, Gemini schemas and honest HTTP stream errors.
- In-app installation requires a newer official stable release and GitHub CLI verification of the release workflow's attested checksum manifest. Quit the tray and window before a manual upgrade. The updater no longer force-closes processes by name.
- Silent Compaction is lossy. Older messages, tool arguments and results can be shortened or omitted. Turn compaction off if exact history is required.
- Treat failed, cancelled and interrupted streams as such even after HTTP 200. Release idle streams when clients disconnect, reject empty model probes and include Gemini cached and thinking tokens in usage.

### Fixed
- Fix ZCode not showing the models Exo gave it, also when its data folder was moved. Save the models for ZCode again under Apps to repair its settings.
- Fix Gemini CLI asking for a Google sign-in and never using Exo, Hermes on Windows not finding Exo's settings, and Grok Build failing with Claude and Chat Completions providers. Save the models for Gemini CLI and Hermes again under Apps to repair their settings.
- Fix Codex being unable to run commands or edit files with models from Claude, Chat Completions and Gemini providers. Save the models for Codex again under Apps to repair its model list.
- Fix Claude Code and Gemini CLI getting the same tool call twice when a model from another provider used a tool without writing any text first.
- Fix chats with Gemini 3 models stopping after the first tool call in Codex, Claude Code and other apps. Exo now gives Gemini the signature of its own calls back.
- Fix tool calls from Google and some relays being mixed into one, losing their input or getting a doubled name.
- Let newer Claude models write up to 32,000 tokens when an app such as Codex names no limit; answers were cut at 8,192. Count tokens that a provider only reports at the end of an answer.
- Update SQLite and zbus with their security fixes (#15).
- Keep the thinking level when a Responses request goes to a Chat Completions provider (#14).
- Restore provider and model instructions and provider multi-select actions from PR #4.
- Preserve route notes through Silent Compaction and model fallbacks, carry sampling/user metadata across adapters, and cover metadata, user IDs and common editor tool payloads in Privacy Guard.

## v2.0.4 | 2026-12-26 | Silent Compaction & Long-Session Reliability

Keeps long Codex coding sessions running past upstream 100-turn limits, encrypted-history errors, and sudden stream drops automatically—without breaking prompt caching or slowing down normal turns.

### New
- **Silent Compaction (On by Default in Auto Mode)**: Automatically protects long coding sessions from hitting upstream 100-turn ceilings. Normal sessions under 86 model turns stay 100% untouched for full Stealth parity and maximum prompt-cache speed. Once a session grows past 86 model turns, Exo silently folds older completed steps into a single compact history block behind a fixed watermark so consecutive turns keep a >95% prompt-cache hit rate—preserving all facts, tool outcomes, dynamic tool declarations (`additional_tools`), and native image attachments
- **Inbound Compressed Request Support (`zstd`, `gzip`, `deflate`, `br`)**: Automatically decodes compressed requests sent by Codex CLI and Codex Desktop (including multi-frame `zstd` and multi-member `gzip`) so Silent Compaction, live context meters, Privacy Guard, and stream recovery work reliably on every request
- **Mid-Chat Encrypted History Repair**: Automatically recovers from `encrypted_content` / `amsg_*` / `rs_*` decryption errors when switching providers mid-thread—stripping only undecryptable blobs while keeping visible reasoning summaries, messages, and tool outputs intact
- **Automatic Session Rotation & Compact Fallback**: Rotates valid RFC 9562 UUIDv7 session IDs across all headers and body fields when a relay hits a per-session call cap, and can escalate to `/v1/responses/compact` with turn-aligned slicing when needed
- **Per-Provider & Global Silent Compaction Controls**: Configure Silent Compaction modes (`Auto`, `Windowed`, `Maximal`, or `Off`), quick presets, fold thresholds, and live counters in **Wiring & Engine → Silent Compaction** or override per provider in **Edit Provider**

### Improved
- **Faster First-Token Response on Long Reasoning Turns**: Added a 2-second SSE peek deadline so long silent reasoning phases flush immediately to Codex with full native headers instead of waiting for visible output text
- **Smarter Tool & Parallel-Burst Handling**: Recognizes all modern Codex item types (`custom_tool_call`, `local_shell_call`, `shell_call`, `apply_patch_call`, `computer_call`, `mcp_approval_request`, `agent_message`), removes repetitive `<current_time_reminder>` clutter from compacted archives, keeps parallel tool bursts well below turn ceilings, and automatically resets watermarks after Codex's own auto-compact or thread rewind
- **Cleaner Engine Toggles & Layout**: Removed default browser button borders around switch toggles (`Auto-Compact Escalation`, `Privacy Guard`, `Decacher`), aligned Silent Compaction preset spacing, and fixed initial default-on toggle state

### Fixed
- Fixed Windows Portable `.zip` in-app auto-updates (guards `for /R` lookup with `if exist`, flattens `icon.ico` in the release archive so `v2.0.3` portable installs upgrade cleanly, and reopens `exo-switch-ui.exe` automatically when restarting headless)
- Fixed sudden `stream disconnected before completion: stream closed before response.completed` errors on long sessions by intercepting HTTP 200 SSE `response.failed`, split-chunk `event: error`, and premature stream closes before headers flush, then compacting and retrying cleanly
- Fixed reactive retries and tight fallbacks from ever re-folding an already-compacted archive or clamping session limits too low
- Fixed `Decacher` session-key extraction order and synced session headers with body metadata when both Decacher and session rotation are active
- Fixed false-positive folding on schema `400` errors and false-positive session rotation on standard per-minute `429` rate limits
- Fixed fallback model retries reverting to the failed model if a second rescue retry triggered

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
