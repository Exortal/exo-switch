# OAuth Quota Viewer

This sample formats usage for one imported Codex or Anthropic subscription.
Exo Switch makes the request. The plugin receives the result, not an OAuth
token, account ID or session slot. It does not sign in or refresh credentials.

## Try it

1. Install Node.js 24 and put its executable on the desktop app's PATH.
2. Review this directory, then copy it to `~/ExoProxy/plugins/oauth-quota/`.
   Replace any older copy: version 1 expects a different action payload.
3. Import an OAuth account through the dashboard. API-key imports do not
   have subscription windows. Session imports expire when Exo exits.
4. In **Apps → Plugins**, enable local plugins and reload the catalog.
   Choose a provider and account by its position in the current import.
5. Select **Fetch OAuth quotas**. To check the selection without contacting a
   provider, first enter `{"dryRun":true}` in the action input.
   **Explain quota sources** does not read accounts or contact a provider.

## Host contract

For a provider-scoped action in a manifest declaring both `actions` and
`provider.quota`, the dashboard sends a selection such as
`{"provider":"codex-session","account":2}`. Positions start at 1. Select again
after reimporting; positions are not stable identities. Only `codex-session`
and `anthropic-session` are eligible. Missing providers and invalid positions
fail before launching the command. Exo uses the selected account at its fixed
official HTTPS endpoint, with redirects disabled, and normalizes the reply.

Example stdin, abbreviated:

```json
{
  "hook": "action",
  "action": "quota",
  "slug": "oauth-quota",
  "input": {"provider": "codex-session", "account": 2},
  "context": {
    "oauth_quota": {
      "provider": "codex-session", "account": 2, "status": "ok",
      "windows": [{"name": "Week", "left": 75, "resets_at": 1800000000}],
      "amounts": [], "plan": "Plus", "low": false, "checked_at": 1799999000
    }
  }
}
```

`left` is a percentage **remaining** for a usage window. Timestamps are Unix
seconds. A missing reset, plan or amount is not a zero balance. `refused`,
`not_shared` and `unreachable` distinguish permission, missing data and
transport problems. Dry runs include only the provider, position and dry-run
flag. The plugin writes a single JSON result. Managed calls never fall back to
local auth files, even if their input asks for a file.

Exo's commands are ordinary local processes, **not sandboxes**. Only install
reviewed code. Do not paste secrets into the action input. Installing this
sample is optional; the Providers page also has a built-in balance reader.

## Standalone Node usage

The standalone reader remains available outside the dashboard. Use explicit
input on stdin, for example a dry run with an explicitly chosen file:

```sh
echo '{"input":{"authFiles":["/path/to/your/auth.json"],"dryRun":true}}' | node plugins/oauth-quota/quota.mjs
```

Implicit credential discovery is off. Only `"readLocalAuth":true` opts into
the standalone Codex and Claude home paths. A dry run with an explicit file
**reads that file** but makes no requests. Do not use real credentials in
tests, arguments, issue reports or shared logs. The following mappings refer
to the standalone reader, not the managed report above.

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

## Self-tests

```powershell
node --test plugins/oauth-quota/quota.test.mjs
```

The suite uses a fake `fetch` and covers response normalization, required
headers, redirect refusal, token redaction in errors, dry-run omission of
tokens, local auth-file parsing, and the `provider.quota` payload shape. Exo
Switch's Rust tests run it automatically when `node` is available.
