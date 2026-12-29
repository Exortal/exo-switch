# OAuth Quota Viewer (demo plugin)

A sample **provider plugin** for Exo Switch. It fetches the subscription usage
windows of imported OAuth accounts from the official Codex and Anthropic usage
endpoints and returns them as stable JSON. It demonstrates the
`provider.quota` capability: a provider-scoped action can receive the OAuth
accounts imported into the current Exo Switch session on stdin — no browser
login, no token files written by Exo Switch and no token printing.

The plugin itself is a dependency-free Node.js script. Exo Switch does not
ship this plugin as a built-in feature; it is a reference implementation.

## Requirements

- **Node.js 18 or newer** (uses built-in `fetch`; Node 22+ also works).
- Exo Switch **Local plugins** enabled and this plugin enabled.
- For per-session quotas: at least one Codex or Claude OAuth account imported
  through **Import auth.json / session credentials** in Exo Switch (tokens stay
  in memory for the current Exo Switch run).
- Or standalone use: local `~/.codex/auth.json` /
  `~/.claude/.credentials.json`, or explicit `accounts` / `authFiles` input.

## Install and use

1. Copy this folder to `~/ExoProxy/plugins/oauth-quota/`.
2. In Exo Switch, open **Apps → Codex & model tools → Plugins**,
   enable **local plugins**, and reload the catalog.
3. Import Codex `auth.json` and/or Claude credentials through the normal
   **Import auth.json** dialog (see the main README). Up to 64 credentials per
   session provider are supported by Exo Switch; this plugin queries each one.
4. Click **Fetch OAuth quotas**. The result appears in the Plugins pane as
   JSON. No input is required; the host supplies the imported accounts in
   `context.oauth_accounts`.
5. For a dry run that lists accounts and endpoints without network calls or
   tokens in the output, enter `{"dryRun": true}` as the action input.

Click **Explain quota sources** (action `explain`) to see which local files
exist, the endpoints used and the supported input fields — without reading
tokens or making requests.

### Example: quota from imported session accounts

Action: `quota`, input: `{}` (or click the button with the text area empty).

```json
{
  "ok": true,
  "dryRun": false,
  "timeoutMs": 6000,
  "fetchedAt": "2026-12-27T16:40:00.000Z",
  "accounts": [
    {
      "provider": "anthropic-session",
      "providerKind": "anthropic",
      "slot": "7a1c...",
      "source": "session",
      "windows": [
        { "id": "five_hour", "name": "5-hour", "usedPercent": 23.5, "resetsAt": "2026-12-27T18:00:00.000Z" },
        { "id": "seven_day", "name": "7-day", "usedPercent": 7, "resetsAt": "2027-01-02T00:00:00.000Z" }
      ],
      "extraUsage": { "enabled": true, "monthlyLimit": 500, "usedCredits": 42.5, "utilization": 8.5 }
    },
    {
      "provider": "codex-session",
      "providerKind": "codex",
      "slot": "3f9d...",
      "accountId": "acct_...",
      "source": "session",
      "plan": "pro",
      "windows": [
        { "id": "primary", "name": "5-hour", "usedPercent": 42, "windowSeconds": 18000, "resetsAt": "2026-12-27T19:00:00.000Z" },
        { "id": "secondary", "name": "7-day", "usedPercent": 84, "windowSeconds": 604800, "resetsAt": "2027-01-02T19:00:00.000Z" },
        { "id": "codex_other:primary", "name": "codex_other · 5-hour", "usedPercent": 70, "windowSeconds": 18000, "resetsAt": "2026-12-27T19:00:00.000Z" }
      ],
      "credits": { "hasCredits": true, "unlimited": false, "balance": "12.50" },
      "reached": null,
      "additional": [ { "name": "codex_other", "windows": [ "..." ] } ]
    }
  ],
  "errors": [],
  "notes": []
}
```

Tokens are never present in this output. `slot` is Exo Switch's random
per-run credential slot ID; `accountId` is the ChatGPT account ID when the
imported file included one.

### Example: dry run

Input: `{"dryRun": true}`

```json
{
  "ok": true,
  "dryRun": true,
  "timeoutMs": 6000,
  "filesChecked": [],
  "accounts": [
    { "provider": "codex-session", "providerKind": "codex", "slot": "3f9d...", "accountId": "acct_...", "source": "session", "hasAccessToken": true }
  ],
  "requests": [
    { "provider": "codex", "method": "GET", "url": "https://chatgpt.com/backend-api/wham/usage" }
  ],
  "notes": ["Dry run: no network requests were made and access tokens are not included in this output."]
}
```

### Example: read local auth files instead of session imports

Run with input `{}` when no session accounts are imported (or pass
`"readLocalAuth": true` explicitly). The plugin checks:

- **Codex:** `$CODEX_HOME/auth.json` (default `~/.codex/auth.json`) — reads
  `tokens.access_token` / `tokens.account_id` (or root `access_token`).
- **Claude Code:** `~/.claude/.credentials.json` — reads
  `claudeAiOauth.accessToken`.

```json
{ "readLocalAuth": true, "timeoutMs": 5000 }
```

Only OAuth access tokens are used. Refresh tokens, ID tokens and API-key-only
files (`OPENAI_API_KEY`, `api_key`) are ignored.

### Example: explicit accounts or auth files

```json
{
  "authFiles": ["C:\\Users\\me\\.codex\\auth.json", "C:\\Users\\me\\.claude\\.credentials.json"]
}
```

```json
{
  "accounts": [
    { "provider": "codex", "accessToken": "...", "accountId": "acct_..." },
    { "provider": "anthropic", "accessToken": "..." }
  ]
}
```

Prefer session imports or local files over pasting tokens into `accounts`:
the action input textarea is part of the dashboard UI, even though Exo Switch
does not log it.

## Input reference

| Field | Default | Meaning |
| --- | --- | --- |
| `dryRun` | `false` | Build the account/request plan without network calls; omits tokens. |
| `readLocalAuth` | `true` only when no session/explicit/`authFiles` accounts exist | Read `~/.codex/auth.json` and `~/.claude/.credentials.json`. |
| `accounts` | `[]` | Explicit accounts: `{ "provider": "codex"|"anthropic", "accessToken": "...", "accountId": "..." }` or `{ "provider": "...", "authFile": "path" }`. |
| `authFiles` | `[]` | Paths to Codex `auth.json` or Claude credentials JSON files (shape auto-detected). |
| `timeoutMs` | `6000` | Per-request timeout, clamped to `1000`–`12000` ms. Requests run concurrently. |
| `userAgent` | `claude-code/2.1.88` | Optional `User-Agent` for the Anthropic usage request. Codex uses `codex-cli`. |

Provider aliases accepted: `codex`, `codex-session`, `openai-codex`, `chatgpt`
and `anthropic`, `anthropic-session`, `claude`, `claude-code`.

## What the host sends (`provider.quota`)

When this plugin's manifest declares both `actions` and `provider.quota`, the
plugin host attaches the current session's imported **OAuth** accounts to the
action payload for actions whose scope is **`provider`**:

```json
{
  "hook": "action",
  "slug": "oauth-quota",
  "action": "quota",
  "input": {},
  "context": {
    "app_version": "2.0.4",
    "platform": "windows",
    "provider_ids": ["codex-session", "anthropic-session", "..."],
    "oauth_accounts": [
      { "provider": "codex-session", "slot": "3f9d...", "account_id": "acct_...", "access_token": "<session-only>" },
      { "provider": "anthropic-session", "slot": "7a1c...", "access_token": "<session-only>" }
    ]
  }
}
```

Rules enforced by the host:

- `oauth_accounts` is present **only** for plugins that declare
  `provider.quota` **and** only for actions with `"scope": "provider"`.
  The `explain` action in this plugin has scope `app` and receives no tokens.
- Only `codex-session` and `anthropic-session` OAuth imports are included.
  API-key imports (`openai-session`) and providers are never included.
- Tokens are sent on **stdin** to the reviewed plugin command only; they are
  not placed in the environment, state files, trace log or dashboard state.
- The host does not log action input or output; the plugin's JSON output is
  displayed in the Plugins result pane.
- The action runs with Exo Switch's normal command limits (minimal environment,
  15 s timeout, 1 MiB output cap).

## Endpoints and normalization

| Provider | Request | Headers (besides `Accept: application/json`) |
| --- | --- | --- |
| Codex / ChatGPT OAuth | `GET https://chatgpt.com/backend-api/wham/usage` | `Authorization: Bearer <access_token>`, `chatgpt-account-id: <account_id>` when known, `User-Agent: codex-cli` |
| Anthropic / Claude OAuth | `GET https://api.anthropic.com/api/oauth/usage` | `Authorization: Bearer <access_token>`, `anthropic-beta: oauth-2025-04-20`, `Content-Type: application/json`, `User-Agent: claude-code/2.1.88` (override with `userAgent`) |

Requests are `GET` with `redirect: "error"` — credentials are never forwarded
to another host. The two URLs are fixed constants; there is no input to
redirect a token elsewhere.

### Codex response mapping

- `plan_type` → `plan`
- `rate_limit.primary_window` / `secondary_window` →
  `{ id, name, usedPercent, windowSeconds, resetsAt }` (window names by
  `limit_window_seconds`: 18000 → `5-hour`, 604800 → `7-day`, etc.; `reset_at`
  is Unix seconds, `reset_after_seconds` fallback)
- `additional_rate_limits[]` → extra windows prefixed with `limit_name` (for
  example `codex_other · 5-hour`) and an `additional[]` grouping
- `credits` → `{ hasCredits, unlimited, balance }` when present
- `rate_limit_reached_type.kind` → `reached`
- `rate_limit_reached_type`, `credits`, `spend_control` and any unmodelled
  fields stay available in the raw response only; only the normalized shape is
  printed.

### Anthropic response mapping

- `five_hour`, `seven_day`, `seven_day_oauth_apps`, `seven_day_opus`,
  `seven_day_sonnet` → `{ id, name, usedPercent, resetsAt }` when present
  (`utilization` is already a percentage 0–100)
- `extra_usage` → `{ enabled, monthlyLimit, usedCredits, utilization }`
- Empty/null windows are omitted.

### Errors

Per-account failures never abort other accounts. Each failed account appears
in `accounts[]` with an `error` object and in `errors[]`:

```json
{ "provider": "codex-session", "slot": "3f9d...", "status": 401, "kind": "auth", "message": "[redacted]", "retryAfter": null }
```

`kind` is `auth` (401/403), `rate_limit` (429, with `retryAfter` from
`Retry-After` when present), `http`, `network`, `timeout`,
`invalid_response` or `unsupported`. Error messages are truncated to 300
characters and the account token plus `Bearer …` and common token-like
`key=value` patterns are redacted before output.

## Security notes

- Access tokens are used only for the two official HTTPS endpoints above.
- No token is printed, cached, logged or written to disk by this plugin. The
  normalized output and dry-run plan intentionally omit token values.
- The plugin never refreshes tokens. An expired token returns `401`; re-import
  a fresh `auth.json` / credentials file into Exo Switch and run the action
  again.
- The plugin runs with your filesystem permissions (local plugin commands are
  not sandboxed). Review `quota.mjs` before enabling it; only import OAuth
  accounts you are willing to send to the plugin for this action.
- The action is explicit: it does not run on the request path and is not
  triggered automatically by traffic.
- If you paste tokens through `input.accounts`, they are visible in the
  dashboard's action input box while it is open; prefer session imports or
  local auth files.

## Files

| File | Purpose |
| --- | --- |
| `exo-plugin.json` | Manifest: `actions` + `provider.quota`, `quota` (scope `provider`) and `explain` (scope `app`). |
| `quota.mjs` | Dependency-free implementation and CLI entry point. |
| `quota.test.mjs` | `node --test` suite with a fake `fetch` (headers, normalization, redaction, local files, dry run). |
| `README.md` | This document. |

## Troubleshooting

| Symptom | Fix |
| --- | --- |
| `Node.js 18+ is required` / no built-in `fetch` | Install Node.js 18+ (22+ recommended) and ensure `node` is on `PATH`. |
| `No OAuth accounts were available` | Import Codex/Claude session accounts first, or add `~/.codex/auth.json` / `~/.claude/.credentials.json`, or pass `accounts`/`authFiles`. |
| `status: 401, kind: "auth"` | The access token expired or is invalid; re-import it (this plugin does not refresh tokens). |
| `status: 429, kind: "rate_limit"` | Wait for `retryAfter` (or the provider window reset) and run the action again. |
| `kind: "timeout"` | Increase `timeoutMs` up to 12000 or retry when the network is responsive. |
| Codex 403 on `chatgpt-account-id` | The imported auth file lacked `account_id` or the account does not have subscription access; re-import a current `auth.json`. |
| No output change on dry run | Expected: dry run never calls the endpoints. Remove `dryRun` or set it to `false`. |

## Limitations

- The `/wham/usage` (Codex) and `/api/oauth/usage` (Anthropic) endpoints are the
  same unofficial endpoints their CLIs use; they can change or be restricted
  without notice.
- Only OAuth subscription accounts are supported. API-key imports (`openai-session`)
  and third-party providers have no equivalent here.
- Each invocation queries every account concurrently (up to the per-session
  import limit) and does not cache results. Repeated clicks make new requests.
- No refresh-token flow, no automatic rotation on 401, no reset-credit
  consumption and no billing/credit purchase actions. This plugin is
  read-only with respect to provider accounts.
- Usage semantics (windows, percentages, plan names, credits) are shown as the
  provider returns them; `usedPercent` is a 0–100 number and can exceed 100
  when a provider reports overage.
- `reset`/`apply` state from the themer plugin is unrelated; this plugin has no
  state and nothing to reset.

## Self-tests

```powershell
node --test plugins/oauth-quota/quota.test.mjs
```

The suite uses a fake `fetch` and covers response normalization, required
headers, redirect refusal, token redaction in errors, dry-run omission of
tokens, local auth-file parsing, and the `provider.quota` payload shape. Exo
Switch's Rust tests run it automatically when `node` is available.
