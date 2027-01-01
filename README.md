<div align="center">

<br />

<img src="assets/icon.png" alt="Exo Switch" width="96" height="96" />

# Exo Switch

**A native Windows & Linux desktop proxy, provider switcher, and live traffic console for AI coding tools.**

Connect coding tools to one local endpoint. Choose providers and models per app, translate between four API formats, and inspect live traffic, usage and estimated costs.

<br />

[![Latest release](https://img.shields.io/github/v/release/Exortal/exo-switch?style=for-the-badge&color=7B5BFB)](https://github.com/Exortal/exo-switch/releases/latest)
[![Windows](https://img.shields.io/badge/Windows-x64-15181E?style=for-the-badge&logo=windows11&logoColor=ECEEF2)](#download--install)
[![Linux](https://img.shields.io/badge/Linux-x64-15181E?style=for-the-badge&logo=linux&logoColor=ECEEF2)](#linux-x64)
[![Rust](https://img.shields.io/badge/Rust-Native%20LTO-15181E?style=for-the-badge&logo=rust&logoColor=ECEEF2)](Cargo.toml)
[![License](https://img.shields.io/badge/License-MIT-15181E?style=for-the-badge)](LICENSE)
[![Discord](https://img.shields.io/badge/Discord-Community-5865F2?style=for-the-badge&logo=discord&logoColor=white)](https://discord.gg/mp72DbHSK)

<br />

[Download](#download--install) · [Setup](#first-launch-and-migration) · [Routing](#routing-and-workspace-tools) · [Privacy](#security-privacy--local-paths) · [Updates](#verified-updates) · [Build](#build-from-source)

</div>

> **Source vs. downloads:** The features below describe the proposed **2.1.0** source tree.
> The last published version at integration time was [v2.0.4](https://github.com/Exortal/exo-switch/releases/tag/v2.0.4).
> See the [change log](CHANGELOG.md) and [integration review](docs/INTEGRATION_REVIEW.md)
> for the changes from BrokenDecoder’s Alpha and [PR #15](https://github.com/Exortal/exo-switch/pull/15).

## Connect an app

1. Start **Exo Switch**. The Rust backend continues running when the Tauri window closes.
   Open the dashboard from the tray, the desktop app or the private local launcher described [below](#security-privacy--local-paths).
2. Add a provider, import one in Setup or choose a preset. Check the address and API format before entering a key.
   A catalog scan reads the model list; a live test sends a prompt that may use quota.
3. On **Providers**, select an app, choose models and reasoning levels, then save.
   **Apps** shows connected tools, the proxy address, undo and removal. Apps with a
   single native model slot keep their other choices in Exo. Save your work before
   accepting a restart; unsupported or ambiguous clients must be restarted manually.
4. Send a request from the app. **Routing** shows its provider and model.
   If port `8791` was busy, Exo allocates another local port. Reconnect any tool
   that still has the old address.

The wiring board covers 20 app and environment entries: Codex, Claude Desktop & Code,
OpenCode, Gemini CLI, DeepSeek Harness, CLI Environment, Grok Build, OpenClaw, Hermes,
Pi, Oh My Pi, MCode, Kimi Code, Antigravity, Copilot CLI, WorkBuddy, CodeBuddy, ZCode,
Qoder and b3 code. The latter requires a build that supports the Exo Switch provider.
Individual tools differ in what they can configure or undo.

## First launch and migration

First launch opens **Setup** with artwork suppressed. Choose **Hide mascot and desktop artwork** and finish to keep Exa hidden, including the desktop overlay. Palette (primary, secondary and tertiary), corner radius, blur and expressive motion are local to the browser or desktop window profile; mascot visibility and setup completion are saved by the proxy. Returning users can reopen Setup with **?**. Skipping does not import, probe or wire a provider.

- **Bring providers from CC Switch:** choose the detected SQLite database (opened read-only) or a provider JSON file, including per-app configurations. Provider IDs, selected Codex endpoint, models, supported protocol metadata, keys, mirrors and failover order are used where available. Custom base paths are preserved. Database usage totals are a separate opt-in in Setup and Settings. The result counts new, updated, unchanged and skipped entries and those needing credentials. Entries with ambiguous or missing addresses are skipped instead of guessing where to send their keys. This is not a full restore of CC Switch prompts, skills, MCPs, vendor OAuth sessions or opaque metadata.
- **Bring providers from 9Router or OmniRoute.** Choose a 9Router database JSON export or an OmniRoute legacy settings JSON export. Setup previews custom OpenAI Chat, Responses and Anthropic nodes, matches active API keys by node ID, and reports skipped nodes and unmapped accounts. Confirm to save. Existing provider IDs are preserved. Built-in services, OAuth sessions, client-facing gateway keys, combos and usage history are excluded.
- **Connect session accounts.** Choose Codex `auth.json`, Claude Code credentials JSON containing `claudeAiOauth.accessToken`, or enter an access token and select its service. Tokens stay in memory and go to the corresponding fixed official endpoint with redirects disabled. Reimport after expiry or restart. Codex requires streaming Responses and Claude accounts use native Anthropic Messages. Select **Allow rotation** to use additional imported accounts. For a self-hosted subscription gateway, choose **Local sub2api** (`http://127.0.0.1:8080/v1`) in the provider drawer and enter a key issued by your gateway; for a web-backed model bridge choose **Local web2api** (`http://127.0.0.1:8081/v1`) and select the protocol that build exposes. Sub2API accepts `responses`, `anthropic` and compatible groups; Gemini-web2api commonly exposes `chat_completions` plus native Gemini and optionally Responses. For an unauthenticated local server, leave the key field empty.

## Chats and shared tools

- **Chats:** search and read old chats from every supported app in one place, then continue one in a terminal or copy its command. Exo only reads the apps' files. Its search index is `chats.db` in Exo's data folder and holds the text of your chats, so treat it like the chats themselves.
- **Tools:** set up MCP servers, instructions (`CLAUDE.md`, `AGENTS.md`, `GEMINI.md`) and skills once, then switch them on per app. Exo never replaces an app's own entry with the same name. Changes to servers and instructions can be undone; a removed skill is moved to `removed_skills` in Exo's data folder. Rules that CC Switch keeps in the same files stay where they are.
- **Find skills:** browse the skills in a list of GitHub repositories that you can change, or search the public directory at skills.sh. Exo keeps one copy and switches it on for the apps you choose. **Check for updates** in Skills shows newer versions. Your old copy moves to `removed_skills`. Exo downloads from GitHub only when you open or refresh this list, install, update or check for updates. A search sends your words to skills.sh.
- **App plugins:** install, switch, update and remove the plugins of Claude Code, Codex, Grok Build, MCode, OpenClaw and Pi. Exo runs the app's own command for this, so the app must be installed as a terminal command. MCode has no command for updates. Marketplaces can be changed for Claude Code, Codex and Grok Build. If a Claude Code plugin wants to run a command to install itself, Exo gives you the line to run in a terminal instead of agreeing for you.

## Usage and network access

**Usage** breaks down requests, tokens, cache hits and estimated cost by app,
provider, model and status. Edit prices or export filtered results as CSV. Cost
estimates are not invoices. Balance and quota reports depend on the provider.

- **Settings → Data and connections** controls local history sources, request logging,
  location lookups, automatic catalog refresh, live checks before wiring and scheduled
  update checks. A backup cannot opt you into these local permissions.
- Opening **Chats** or **Skill usage** separately indexes private conversation text.
  Disabling an app's usage history does not remove that index or edit the original chats.
- Model discovery uses GET only. A missing `/models` endpoint is not proof that
  generation is broken. Use an explicit model test or compare up to six candidates.
  Probes, scheduled verification, comparisons and Dubias can use provider quota.
- **Dubias** compares model fingerprints across up to ten rounds. The default
  is one round. Optional audits test tool calls, token counts, thinking signals,
  fresh SVG challenges and short tasks without changing the identity vote.
  Scheduled audits and automatic extensions are separate opt-ins. See the
  [model check guide and offline benchmark](docs/MODEL_CHECKS.md) for costs,
  interpretation and known limitations.
  [Provider concurrency](docs/DUBIAS_CONCURRENCY.md) is dynamic by default;
  optional fixed/RPM caps still back off on explicit throttles.
  Optional [wrapper/behavior profiles and review weights](docs/DUBIAS_PROFILES.md)
  flag changes without claiming to recover hidden prompts or identify origin.
  The opt-in [emulated shell safety probe](docs/DUBIAS_SAFETY.md) flags unexpected
  commands/destinations without executing them or fetching a payload.
- Location lookup can share public IPs with geolocation services. Balance refresh,
  skill discovery, marketplace actions and release checks contact their respective
  services. Review **Show what is left** before enabling periodic balance requests.

## Routing and workspace tools

| Control | Behavior |
| --- | --- |
| Align Codex history | After wiring Codex, quit its clients and review **Align Codex history** on the Apps page. Exo calls the separately installed [codex-threadripper CLI](https://github.com/Wangnov/codex-threadripper) on PATH with the stable `custom` provider. Its backups are in `backups/` beside each database; its rollout journal covers session metadata. Busy or unsafe files can be skipped: check the report before retrying. No chats are moved by Setup. |
| Edit workspace | Edit Codex, Claude Code, Gemini CLI and OpenCode user instructions, skills and MCP sections. Pi, Oh My Pi and Copilot have instruction and skill editors. OpenClaw uses its default workspace. Hermes and the shared agents directory have skill editors. For the other wired harnesses, the picker discovers existing AGENTS.md files, skills directories and conventional mcp.json files. The JSON editor recognizes the mcpServers section. JSON MCP editing preserves unrelated settings and requires strict JSON. Saves check for stale edits and back up the original. |
| Local plugin marketplaces | Select a checked-out Codex or Claude Code marketplace directory in **Edit workspace** to resolve local entries to their plugin manifests and versions. External references are labeled. This is separate from Exo Switch's own local plugin host below. |
| Local plugins | Open **Apps → Plugins** to load trusted local code (not a sandbox) from reviewed folders from `~/ExoProxy/plugins/`. Declarative `provider.route` rules pin a provider/model, `provider.observe` writes bounded JSONL telemetry, explicit actions integrate harnesses, providers or app workflows, and `provider.quota` lets a provider-scoped action format a host-provided quota report for one selected account, without receiving credentials. Included samples: routing + telemetry, a native-first harness themer (Codex `.tmTheme` + `[tui]` and Desktop `[desktop]` chrome themes, OpenCode theme JSON + `cli.json` and an OpenCode Desktop GUI theme plugin, Claude Desktop injection/patch only where no native config exists) and an OAuth quota viewer for Codex/Anthropic usage. The host is off by default, validates manifests and runs commands with a minimal environment and timeout. See [docs/PLUGINS.md](docs/PLUGINS.md) and [plugins/](plugins/). |
| OpenCode wiring | Rewiring the same provider preserves model capabilities, limits, variants and adapter settings. See [OpenCode wiring](docs/OPENCODE.md) for per-provider overrides in `~/ExoProxy/opencode-overrides.json`. |
| Provider and model notes | Edit the provider note under **Edit / Keys** and a model note from its catalog entry. The route prepends the provider note, then the matching model note, before the harness instructions. Failover selects notes from the provider and model that receive the request. |
| Batch actions | Choose **Select providers** to scan, test or remove a subset. **All listed** follows the current filter. |
| Model picker and aggregation | Keep using the dashboard filters and the ordered, model-aware failover queue. **Aggregation** publishes selected IDs at `/v1/models` as `exo/<provider>/<model>`. These pin **both** provider and model; no silent fallback to another relay. Clear the selection to restore ordinary listing. |
| Wire formats | Clients can use Chat Completions, Responses, Anthropic Messages and Gemini `generateContent` / `streamGenerateContent`. Select a native upstream protocol in the provider editor to bridge other clients. Matching-native paths preserve vendor fields such as signed thinking blocks. Cross-format adapters support ordinary text, streaming and common tool calls, but cannot promise vendor-specific reasoning/signatures or server-tool parity. Token counting requires a matching native provider. |
| Failover | Automatic selection requires a successful live check. With strict model matching, that result must cover the requested model. An ordered queue can use an untested backup (with a matching catalog/default when strict); known failures and open circuits are skipped. A pinned route never silently substitutes a different provider. |
| Stealth Protection | Controls retries, key pinning, activation checks and protocol negotiation. An explicit provider format allows translation. Strict Auto does not try an alternate protocol unless allowed after an endpoint rejection. Session accounts follow their import-time rotation choice. |
| Privacy Guard | Choose credential, email, IP and labeled-name masking and whether tool arguments and results are scanned. By default, matched values in a result are masked while surrounding text remains readable. Replies restore known placeholders. Recognized write/edit tools restore file contents and keep paths masked. An additional switch restores all decoded tool argument values, including paths and commands. Matching is heuristic. Images, opaque reasoning, arbitrary names and unrecognized values can pass through. |
| Decacher | Opt-in cache-busting strategies: `prompt_cache_key` for Responses, `session_affinity` for relays that key on request/session headers, `prompt_nonce` for prompt-prefix caches, or `aggressive` for all three. A per-provider override can disable or select a strategy independently. This raises costs and quota usage. See [docs/DECACHER.md](docs/DECACHER.md). |
| External Cache | Opt-in disk-backed exact-response cache for repeated POSTs, with a private cache name, TTL, entry cap and local hit/miss/write stats. Privacy Guard and active Decacher modes bypass it. Streaming responses are cached only after completion. It is not a semantic cache or a provider prompt cache. See [docs/EXTERNAL_CACHE.md](docs/EXTERNAL_CACHE.md). |
| Silent Compaction | Long Responses conversations can fold older steps into a bounded summary. This is lossy: the UI and summary report shortened text and omitted attachments, including reused prefixes. Turn it off to keep the input intact. No proxy can recover context it has discarded or guarantee replay of a partially delivered stream. |
| Reasoning-loop guard | The always-on native Responses protection from [upstream #6](https://github.com/Exortal/exo-switch/issues/6) stops repeated empty reasoning events and reports `reasoning_loop_detected`. It does not replay the interrupted stream. |
| Blocked models | Add exact IDs alongside the built-in Luna rule. Disable **Notify on blocked fallbacks** for quiet enforcement; disallowed models are still blocked and excluded from catalogs. |
| Provider User-Agent | Set **Upstream User-Agent** under **Edit / Keys** for a provider that documents a particular client header. Blank uses the normal client/compatibility behavior. This changes only a header, not harness capabilities or account permissions. |

Codex wiring, the workspace editor and history alignment use an absolute `CODEX_HOME` if set, otherwise `~/.codex`. Review the history status report before syncing.

## Download & Install

Use [official releases](https://github.com/Exortal/exo-switch/releases/latest).
Download the asset for your platform and `SHA256SUMS.txt`. Set the example
version below to the release you chose. Check the file against the matching
line in the manifest **before** running or extracting it. Stop on any mismatch.

### Windows x64

Use Windows 10 or 11 and [Edge WebView2](https://developer.microsoft.com/microsoft-edge/webview2/).
The published v2.0.4 assets also need the
[Visual C++ x64 runtime](https://learn.microsoft.com/cpp/windows/latest-supported-vc-redist).
The proposed v2.1.0 package builds do not import the separately redistributed
VCRUNTIME/MSVCP DLLs, so those builds do not need a separate redistributable or a
loose `VCRUNTIME140.dll`. The desktop shell still uses the
[Universal CRT included with Windows 10 and 11](https://learn.microsoft.com/cpp/windows/universal-crt-deployment).

```powershell
$version = '2.0.4'  # replace with the release you downloaded
$file = "ExoSwitch-Setup-v$version.exe"  # or "exo-switch-v$version-windows-x64.zip"
Get-FileHash -LiteralPath $file -Algorithm SHA256
Select-String -Path .\SHA256SUMS.txt -Pattern "  $([regex]::Escape($file))$"
```

The installer defaults to `%LOCALAPPDATA%\ExoSwitch` for the current user.
For portable use, extract the ZIP first. Keep `exo-switch.exe` and
`exo-switch-ui.exe` together, then launch `exo-switch.exe`. The optional
`install-shortcuts.bat` prefers the executable next to it.

### Linux x64

```bash
version=2.0.4  # replace with the release you downloaded
bundle="exo-switch-v$version-linux-x64"
sha256sum --check --ignore-missing SHA256SUMS.txt
# Confirm the exact "$bundle.tar.gz" line says OK before continuing.
tar -xzf "$bundle.tar.gz"
cd "$bundle"
./install-linux.sh  # optional: --autostart
```

The per-user installer uses `~/.local/lib/exo-switch` and `~/.local/bin`.
The desktop window needs GTK 3 and WebKitGTK 4.1. For a browser-only setup,
verify the standalone `exo-switch-linux-x64` download, then run
`chmod +x exo-switch-linux-x64` and `./exo-switch-linux-x64 --headless`.

## Verified updates

Choose **Settings → Startup and updates**. Checking and installing are separate.
Scheduled lookups are opt-in. The new in-app installer accepts only a newer
official stable tag for the running OS and architecture. Changing `EXO_SWITCH_REPO`
can change where Exo checks for notes, not which repository may install software.

A recent, signed-in [GitHub CLI](https://cli.github.com/) verifies the attestation
of `SHA256SUMS.txt` against the official release workflow, source tag and hosted
runner. Exo then checks the exact asset and digest. For a release that publishes
attestations, the equivalent verification in PowerShell is:

```powershell
$tag = Read-Host 'Exact release tag, including v'
gh attestation verify SHA256SUMS.txt --repo Exortal/exo-switch --signer-workflow Exortal/exo-switch/.github/workflows/release.yml --source-ref "refs/tags/$tag" --deny-self-hosted-runners
```

If verification fails, Exo declines the update. Older releases may have only
checksums; a matching checksum alone does not establish who built the file.
GitHub provenance is not an Authenticode signature. For a manual upgrade, quit
the window and tray before replacing files. For an in-app upgrade, the backend
and adjacent window cooperate on shutdown. Portable swaps keep rollback copies
during replacement rather than killing unrelated processes by name.

## Security, privacy & local paths

**Use a trusted, single-user loopback address.** The default is `127.0.0.1:8791`.
The placeholder token `EXO_PROXY_KEY` used by wired clients is **not** an access
control for inference. Do not expose this service to an untrusted network.

For management, open the tray or desktop app. On the default binding you can
also open `~/ExoProxy/listener-127.0.0.1-8791.html` on the same machine. **Do not
share this file or its contents.** It pairs the browser tab with the current
backend. A bare HTTP address cannot edit settings. Reopen from the tray after
a backend restart. Management is disabled on non-loopback listeners.

Saved keys are write-only in normal provider reads, but **local settings and
backups are not encrypted**. Keyless exports can still contain private notes
and addresses. Protect the data folder. Review the effective changes before
merging or replacing an Exo backup; a stale preview must be refreshed.
Saving a provider does not set global keys in your shell. CLI environment
wiring is a separate choice. Only grant a mirror permission to receive keys
after checking the exact destination. Speed tests are anonymous.

| Path or variable | What it contains |
| --- | --- |
| `~/ExoProxy/proxy_config.json` | Provider addresses, API keys, routing and settings. Preserve any recovery files if a save fails. |
| `~/ExoProxy/listener-127.0.0.1-8791.port` | Actual port. This and the private launcher use the **preferred** address and port in their names. |
| `~/ExoProxy/codex_backups/<profile-id>.toml` | Original Codex settings for the specific profile. |
| `~/ExoProxy/proxy_events.jsonl` and `.old` | Two 16 MiB segments of request metadata. Disabling logging stops new rows, not aggregate counters. Reset usage removes both files. |
| `~/ExoProxy/chats.db` | Private searchable chat text. |
| `~/ExoProxy/external-cache/` | Optional exact-response cache. Treat stored output as sensitive. |
| `~/ExoProxy/plugins/` | Enabled local plugins run with your user permissions. Review their code first. |
| `EXO_SWITCH_HOST` / `EXO_SWITCH_PORT` | Override the preferred listener. Keep it on loopback. |
| `EXO_SWITCH_REPO` | Optional release lookup repository, default `Exortal/exo-switch`. |

## Build from Source

**Windows:** Windows 10/11 x64, [Rust (MSVC)](https://rustup.rs), and [Inno Setup 6](https://jrsoftware.org/isinfo.php) only when compiling the installer locally:

```powershell
# Quick local build + install to %LOCALAPPDATA%\ExoSwitch (not a release package)
.\build.bat
```

**Linux:** Ubuntu/Debian (`sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev pkg-config`) + [Rust](https://rustup.rs):

```bash
# Quick build + install to ~/.local/lib/exo-switch
./build-linux.sh
```

For a **Windows distribution build**, use a fresh PowerShell session. If the
checkout is under `Users`, first set `EXO_RELEASE_CARGO_HOME` to a clean,
absolute cache directory outside that tree. Use the same target directories
as the installer and only proceed if each command succeeds:

```powershell
. .\scripts\release-env.ps1 -Package
cargo build --release --locked --target-dir target
if ($LASTEXITCODE) { throw 'Backend build failed' }
cargo build --release --locked --manifest-path src-tauri/Cargo.toml --target-dir src-tauri/target
if ($LASTEXITCODE) { throw 'Desktop build failed' }
.\scripts\package-windows.ps1
```

The portable ZIP is under `dist/`. Alternatively, `.\scripts\release.ps1 -DryRun`
also compiles the installer with Inno Setup and writes local checksums.
It does not publish or create a tag.

For local verification use the [contribution guide](AGENTS.md). Typical checks:

```powershell
cargo test --locked --all-targets
cargo test --locked --manifest-path src-tauri/Cargo.toml
node scripts/smoke-dashboard.mjs  # Node 24 and Chromium; set CHROME_BIN if needed
node scripts/smoke-pairing.mjs    # isolated test router and browser profile
.\scripts\check-package.ps1
```

## Troubleshooting

- **Window doesn't open in the native Tauri shell** — Make sure `exo-switch-ui.exe` sits in the same folder as `exo-switch.exe` (the installer handles this automatically), and install WebView2. Published v2.0.4 assets also need the Visual C++ x64 runtime; the proposed v2.1.0 package builds do not. If the shell is unavailable, Exo falls back to a private browser launcher.
- **Port `8791` already in use** — Exo Switch chooses another loopback port and records it beside the private launcher as `.port`. Re-run wiring for tools that cached the previous route; copy the current address from **Apps**. The bare HTTP address cannot edit configuration.
- **Codex still pointing to an old provider** — Open **Apps** and connect Codex again, or use the profile-specific backup under `~/ExoProxy/codex_backups/<profile-id>.toml` after reviewing the undo/history report.
- **Import asks for credentials** — This is intentional when an address is ambiguous or changed. Review skipped entries or changed destinations before supplying a credential.
- **Need help or want to share a provider preset?** Join the [Exo Switch Discord](https://discord.gg/mp72DbHSK).

<br />

## License

Exo Switch's original code is [MIT licensed](LICENSE). See
[third-party notices](THIRD_PARTY_NOTICES.md) for bundled components,
including the additional Commons Clause terms on the React Bits adaptations.
