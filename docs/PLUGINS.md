# Local plugins

Exo Switch plugins are local, opt-in extension folders. They can route
inference deterministically, record provider telemetry, expose explicit
actions for harness, provider or app integrations, and receive imported OAuth
accounts for provider-scoped quota actions. The plugin layer is loaded from
`~/ExoProxy/plugins/` and is **disabled by default**.

## Folder layout

```text
~/ExoProxy/plugins/
  demo-router-telemetry/     # routing + telemetry + action sample (cmd/sh; optional .ps1)
  harness-themer/            # native-first themer demo (Codex/OpenCode TUI + Desktop, Claude Desktop)
  oauth-quota/               # provider.quota demo (Codex + Anthropic OAuth usage)
```

Copy a checked-in sample folder from `plugins/` into `~/ExoProxy/plugins/`, open
**Apps → Plugins**, enable the master switch, and click **Reload
catalog**. A malformed manifest is shown as a catalog error and is not loaded.
The `harness-themer` and `oauth-quota` demos use dependency-free Node.js
scripts; see their READMEs for runtime requirements.

## Manifest

`exo-plugin.json` is strict JSON. Unknown fields are ignored so the format can
grow, but the fields below are validated:

| Field | Meaning |
| --- | --- |
| `slug` | Stable identifier, 1–64 characters: letters, digits, `-`, `_`. Must start with a letter or digit. |
| `name` | Display name, required, at most 120 bytes. |
| `version`, `author`, `description` | Optional metadata (bounded lengths). |
| `capabilities` | Subset of `provider.route`, `provider.observe`, `provider.quota`, `actions`. Capabilities are advisory: the host only invokes declared hooks, except that `provider.quota` controls whether `context.oauth_accounts` is attached to provider-scoped actions (see below). |
| `routes` | Ordered deterministic route rules for `provider.route`. |
| `actions` | Explicit user-triggered commands for `actions`. |
| `commands` | Platform command arrays: `windows`, `linux`, `macos`. Each is an argv array, not a shell string. Commands run with the plugin folder as cwd. |
| `timeout_ms` | Action/command timeout, clamped to 100–15000 ms (default 1500). |

### Deterministic routes

```json
{
  "capabilities": ["provider.route"],
  "routes": [
    {
      "model_regex": "^demo-route/([a-z0-9_-]+)/(.+)$",
      "provider_capture": 1,
      "model_capture": 2,
      "path_prefix": "responses"
    }
  ]
}
```

The first matching enabled plugin and rule wins. `provider` can be a fixed
provider ID, or `provider_capture` can select capture group `N` from
`model_regex`. `model_capture` optionally rewrites the model to that capture.
The selected provider must already exist in Exo Switch; an unknown provider is
skipped and written to the trace log. `exo/<provider>/<model>` aggregation
routes are pinned before plugin routing and are never overridden.

With the sample rule, a client request whose model is
`demo-route/relay/gpt-5` routes to provider `relay` with model `gpt-5`.
Routes are evaluated before failover selection and work for native and bridged
protocols. A route with `path_prefix` only matches paths beginning with that
string (`responses`, `messages`, and so on).

### Telemetry

Declaring `provider.observe` makes the host append one JSON object per request
to `events.jsonl` beside the manifest. Records include:

```json
{"event":"request","provider":"relay","model":"gpt-5","path":"responses","status":200,"stream":true,"cache_hit":false,"duration_ms":412,"observed_at":"...","plugin":"demo-router-telemetry"}
```

The host owns this file. It caps it at 5 MiB and rotates the previous file to
`events.prev.jsonl`. Telemetry does not include prompts, response bodies, API
keys or authorization headers.

### Actions (harness and app integrations)

`actions` are never run automatically. When the plugin is enabled, the user
clicks an action in the Plugins dialog (or calls the local editor API). The
host sends one JSON object on stdin:

```json
{
  "hook": "action",
  "slug": "demo-router-telemetry",
  "action": "report",
  "input": {},
  "context": {
    "app_version": "2.0.4",
    "platform": "windows",
    "provider_ids": ["relay", "local"]
  }
}
```

The command must write one JSON value to stdout. Plain text is wrapped as
`{"ok":true,"output":"..."}`. A non-zero exit, timeout, invalid UTF-8 or output
over 1 MiB fails the action. The process receives a minimal environment
(`PATH`, platform shell variables and `EXO_PLUGIN_*`), not inherited provider
API keys. It still runs with the user's filesystem permissions and can read
files; only install plugins you trust.

Actions are the extension point for harness work such as theming Codex,
OpenCode or Claude Desktop, or redirecting Claude Desktop to standalone Claude
Code; for provider work such as usage/quota viewers; and for app work such as
additional model-test checks. Keep destructive harness changes explicit,
backed up by the action, and gated by a preview in the plugin UI.

**Native first:** harness actions should prefer the harness's own configuration
whenever it exposes the option (for example Codex `[tui]` + custom `.tmTheme`,
OpenCode `cli.json` + theme JSON). Use probes and style injection only when the
harness has no native surface for that option — Claude Desktop is the example
included here. Report which fields were applied natively and which were
unsupported instead of silently faking them.

### Provider-scoped actions and `provider.quota`

Actions may declare `"scope": "app" | "harness" | "provider"` (empty defaults to
`app`). When a plugin declares the `provider.quota` capability **and** the
selected action has `"scope": "provider"`, the host adds the current session's
imported OAuth accounts to the action payload:

```json
{
  "context": {
    "app_version": "2.0.4",
    "platform": "windows",
    "provider_ids": ["codex-session", "anthropic-session"],
    "oauth_accounts": [
      { "provider": "codex-session", "slot": "3f9d...", "account_id": "acct_...", "access_token": "<session-only>" },
      { "provider": "anthropic-session", "slot": "7a1c...", "access_token": "<session-only>" }
    ]
  }
}
```

- Only `codex-session` and `anthropic-session` OAuth imports are included;
  API-key imports (`openai-session`) and normal providers are never included.
- `oauth_accounts` is attached only to provider-scoped actions of plugins that
  declare `provider.quota`; app/harness-scoped actions never receive tokens.
- Tokens are written to the reviewed command's **stdin** only — never to its
  environment, state files, trace log or dashboard state.
- Refresh tokens are never retained by Exo Switch and are never passed.
- The plugin command is still a local process with the user's permissions.
  Only enable plugins you have reviewed; `provider.quota` is not a sandbox.
- Actions receive the imported accounts of the current Exo Switch run; session
  imports are memory-only and must be re-imported after restarting Exo Switch.

## Local API

`GET /_api/plugins` is a local read-only discovery route. Mutating routes
require the same `X-Exo-Editor: 1` local-editor guard as the dashboard's other
tools:

| Route | Purpose |
| --- | --- |
| `GET /_api/plugins` | Reload/scan the catalog and return manifests, errors, capability/action metadata and the plugin directory (local read-only). |
| `POST /_api/plugins/toggle` | `{ "slug": "...", "enabled": true|false }`; persists the per-plugin disabled list. |
| `POST /_api/plugins/action` | `{ "slug": "...", "action": "...", "input": {...} }`; invokes a declared action. |

The master switch is stored as `settings.plugins_enabled` (the normal
`/_api/settings` endpoint). A plugin is runnable only when the master switch
is on, the plugin is not in `plugins_disabled`, and it declares the relevant
capability.

## Safety and limits

- There is no remote installation or marketplace execution in this version;
  copy a reviewed folder into the plugin directory and reload.
- Commands are direct argv execution (no shell interpolation), have a timeout,
  run with a minimal environment and are not started for route lookups or
  telemetry.
- Capability manifests are not a sandbox. A local command can access files as
  the current user; review source before enabling it.
- `provider.quota` actions receive imported session OAuth access tokens on
  stdin. Install such plugins only from sources you trust, and keep their
  output free of token values.
- Route rules are intentionally small and deterministic. They do not evaluate
  arbitrary code or inspect prompt contents.
- Plugin changes take effect after **Reload catalog** or an app restart.

## Included sample plugins

Three checked-in samples demonstrate the three extension surfaces. Each has its
own detailed README with installation, input reference, examples and
troubleshooting.

### Routing + telemetry + actions: `demo-router-telemetry`

[`plugins/demo-router-telemetry`](../plugins/demo-router-telemetry) provides a
working `provider.route` rule (`demo-route/<provider>/<model>`), host-written
`provider.observe` JSONL telemetry, two explicit actions and Windows/Unix
command examples. It is the smallest starting point for a provider-routing
plugin.

### Native-first harness theming: `harness-themer`

[`plugins/harness-themer`](../plugins/harness-themer) applies one theme/layout
request across five harnesses — Codex CLI/TUI, Codex Desktop (GUI), OpenCode
TUI, OpenCode Desktop (GUI) and Claude Desktop — using **native configuration
whenever the harness exposes it** and falling back to injection only for Claude
Desktop:

| Harness | Method | Native surface |
| --- | --- | --- |
| Codex CLI/TUI | `native-config` | `$CODEX_HOME/themes/<name>.tmTheme` + `[tui]` keys in `config.toml` (`theme`, `max_conversation_width`, `sidebar_width_percent`, `animations`, `effects.*`, `status_line_use_colors`) |
| Codex Desktop (GUI) | `native-config` | `[desktop]` in the same `config.toml` (`appearanceTheme`, `sansFontSize`, `codeFontSize`, `appearanceDiffMarkerStyle`, `useFontSmoothing`, `usePointerCursors`, `reduced-motion-preference`) plus `[desktop.appearanceDarkChromeTheme]` / `[desktop.appearanceLightChromeTheme]` (`accent`, `accentSource`, `contrast`, `ink`, `opaqueWindows`, `surface`, `fonts`, `semanticColors`) |
| OpenCode TUI | `native-config` | `<configDir>/themes/<name>.json` (OpenCode `theme.json` schema) + `cli.json` (`theme`, `prompt.max_height/max_width`, `diff_style`, `scroll_speed`, `scroll_acceleration.enabled`, `mouse`) |
| OpenCode Desktop (GUI) | `native-theme-plugin` | Generated local GUI theme plugin `<configDir>/plugins/exo-switch-theme/` (`plugin.toml` + `init.js` calling `ctx.AddTheme(...)`, contract 1.15); listed in Settings > Appearance as `exo-switch-theme:exo-switch` |
| Claude Desktop | `style-injection` (live DevTools port) or `patched-config` (ASAR-patched copy) | No native appearance config (confirmed by REA on `app.asar`): injects `--cds-*` CSS variables (foreground, main/sidebar/panel/popover/user-message backgrounds, accent/clay/orange ramp, borders, border thickness, corner radius, selection) or writes `resources/claude-desktop-patch.json` + runtime hook |

The plugin reports per-harness `applied` and `unsupported` fields so native
limitations stay visible (for example, Codex/OpenCode TUIs are terminal UIs that
leave cell borders/margins/radius to the terminal emulator, and Codex Desktop
chrome themes have no corner radius or border width). It edits `[tui]` and
`[desktop]` tables in place with comments preserved using a shared TOML table
editor (`toml-table.mjs`), refuses inline/dotted TOML shapes it cannot safely
rewrite, requires strict JSON for `cli.json`, records previous values for
`reset`, and backs up the first files it changes under its state directory. The
Codex Desktop adapter manages only the chrome theme for the palette's effective
mode (dark for the default palette) because the app derives different light/dark
tint ramps. The OpenCode Desktop adapter writes the documented `plugin.toml`
GUI plugin folder and probes `resources/app.asar` for the desktop version:
OpenCode Desktop 2.4.1 and older still use the legacy Electron GUI bundle API
and report `legacyBundleApi: true` until updated; the theme selection itself
lives in renderer `localStorage`, so it is picked once in Settings > Appearance.
`preview` is a side-effect-free dry run; pass `includeCss: true` to receive the
generated Claude Desktop CSS. Live Claude theming launches or attaches to Claude
Desktop with a loopback DevTools port (`launch: true` is required to start the
app; default is attach-only) and runs a detached watcher that re-injects after
reloads until `reset` or about two minutes after Claude closes. Patched mode
requires a copy whose `app.asar` launcher already loads
`resources/claude-desktop-patch.js` (the same hook as the `D:\newharness`
`build-instance.py` builder).

See [`plugins/harness-themer/README.md`](../plugins/harness-themer/README.md)
for the full theme/layout field reference, capability matrix, examples, state
layout and troubleshooting.

### Provider quota action: `oauth-quota`

[`plugins/oauth-quota`](../plugins/oauth-quota) declares `provider.quota` and a
provider-scoped `quota` action. It queries the same official usage endpoints
the Codex and Claude Code CLIs use:

- **Codex OAuth:** `GET https://chatgpt.com/backend-api/wham/usage` with
  `Authorization: Bearer <token>`, `chatgpt-account-id` and `User-Agent:
  codex-cli`.
- **Anthropic OAuth:** `GET https://api.anthropic.com/api/oauth/usage` with
  `Authorization: Bearer <token>`, `anthropic-beta: oauth-2025-04-20` and a
  Claude Code style user agent.

It accepts the host-supplied `context.oauth_accounts` (imported session
accounts), explicit `accounts`/`authFiles`, or the default local files
(`$CODEX_HOME/auth.json`, `~/.claude/.credentials.json`). Results are
normalized to `{ provider, slot, accountId, source, windows:
[{ id, name, usedPercent, resetsAt }], ... }` with Codex plan/credits and
additional limits and Anthropic `extra_usage` when present. `dryRun: true`
returns the account/request plan without network calls or tokens. Tokens are
used only against the two fixed HTTPS endpoints with redirects disabled,
never printed, and redacted from error text. It does not refresh tokens or
consume reset credits.

See [`plugins/oauth-quota/README.md`](../plugins/oauth-quota/README.md) for the
input reference, endpoint mappings, example output, security notes and
troubleshooting.
