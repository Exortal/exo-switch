#!/usr/bin/env node
// Exo Switch demo provider plugin: fetch per-OAuth subscription usage windows.
//
// A managed action formats the single normalized report supplied by Exo.
// Standalone invocation can still use explicit inputs. Never auto-discover
// credentials or combine managed actions with filesystem/network access.

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { fileURLToPath } from 'node:url';

export const CODEX_USAGE_URL = 'https://chatgpt.com/backend-api/wham/usage';
export const ANTHROPIC_USAGE_URL = 'https://api.anthropic.com/api/oauth/usage';
export const DEFAULT_TIMEOUT_MS = 6000;
export const MIN_TIMEOUT_MS = 1000;
export const MAX_TIMEOUT_MS = 12000;
export const DEFAULT_CLAUDE_USER_AGENT = 'claude-code/2.1.88';
const MAX_ERROR_MESSAGE = 300;

function clamp(value, min, max, fallback) {
  const n = Number(value);
  if (!Number.isFinite(n)) return fallback;
  return Math.min(max, Math.max(min, Math.round(n)));
}

function numberOrNull(value) {
  return typeof value === 'number' && Number.isFinite(value) ? value : null;
}

function isoOrNull(value) {
  if (typeof value !== 'string' || !value.trim()) return null;
  const time = Date.parse(value);
  return Number.isFinite(time) ? new Date(time).toISOString() : null;
}

/** Map session provider ids and friendly aliases to the two supported kinds. */
export function providerKind(raw) {
  const value = String(raw ?? '').trim().toLowerCase();
  if (['codex', 'codex-session', 'openai-codex', 'chatgpt'].includes(value)) return 'codex';
  if (['anthropic', 'anthropic-session', 'claude', 'claude-code'].includes(value)) return 'anthropic';
  return null;
}


/** Extract OAuth accounts from a Codex auth.json or Claude credentials file. */
export function parseAuthJson(data) {
  const out = [];
  if (!data || typeof data !== 'object') return out;
  const claude = data.claudeAiOauth;
  if (claude && typeof claude === 'object' && typeof claude.accessToken === 'string' && claude.accessToken.trim()) {
    out.push({ provider: 'anthropic', accessToken: claude.accessToken.trim() });
  }
  const tokens = data.tokens && typeof data.tokens === 'object' ? data.tokens : data;
  const codexToken = tokens && typeof tokens.access_token === 'string' ? tokens.access_token.trim() : '';
  if (codexToken && !(claude && claude.accessToken === codexToken)) {
    const accountId = typeof tokens.account_id === 'string' && tokens.account_id.trim() ? tokens.account_id.trim() : undefined;
    out.push({ provider: 'codex', accessToken: codexToken, ...(accountId ? { accountId } : {}) });
  }
  return out;
}

function localAuthPaths(env, homedir) {
  const codexHome = env.CODEX_HOME && String(env.CODEX_HOME).trim()
    ? String(env.CODEX_HOME).trim()
    : path.join(homedir, '.codex');
  return [
    { provider: 'codex', file: path.join(codexHome, 'auth.json') },
    { provider: 'anthropic', file: path.join(homedir, '.claude', '.credentials.json') }
  ];
}

function safeReadJson(file, fsImpl) {
  try {
    return JSON.parse(fsImpl.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));
  } catch {
    return null;
  }
}

function fingerprint(account) {
  return createHash('sha256').update(`${account.provider}\0${account.accessToken}`).digest('hex');
}

/**
 * Collect accounts from the host session context, explicit input and/or local
 * credential files. Never returns duplicate tokens or API-key-only entries.
 */
export function collectAccounts(payload, deps = {}) {
  const fsImpl = deps.fsImpl || fs;
  const homedir = deps.homedir || os.homedir();
  const env = deps.env || process.env;
  const input = payload && typeof payload.input === 'object' && payload.input !== null ? payload.input : {};
  const context = payload && typeof payload.context === 'object' && payload.context !== null ? payload.context : {};
  const accounts = [];
  const warnings = [];
  const filesChecked = [];
  const seen = new Set();

  const push = (account) => {
    if (!account.accessToken || !account.provider) return false;
    const key = fingerprint(account);
    if (seen.has(key)) return false;
    seen.add(key);
    accounts.push(account);
    return true;
  };

  const fromSession = Array.isArray(context.oauth_accounts) ? context.oauth_accounts : [];
  for (const item of fromSession) {
    if (!item || typeof item !== 'object') continue;
    const kind = providerKind(item.provider);
    const token = typeof item.access_token === 'string' ? item.access_token.trim() : '';
    if (!kind || !token) continue;
    push({
      provider: kind,
      providerLabel: String(item.provider),
      slot: typeof item.slot === 'string' ? item.slot : undefined,
      accountId: typeof item.account_id === 'string' && item.account_id.trim() ? item.account_id.trim() : undefined,
      accessToken: token,
      source: 'session'
    });

  }

  const explicit = Array.isArray(input.accounts) ? input.accounts : [];
  for (const item of explicit) {
    if (!item || typeof item !== 'object') continue;
    let entries = [];
    if (typeof item.accessToken === 'string' && item.accessToken.trim()) {
      entries = [{ provider: providerKind(item.provider) || 'codex', accessToken: item.accessToken.trim(), accountId: item.accountId }];
    } else if (typeof item.authFile === 'string' && item.authFile.trim()) {
      filesChecked.push(item.authFile);
      entries = parseAuthJson(safeReadJson(item.authFile, fsImpl));
    }
    for (const entry of entries) {
      const kind = providerKind(entry.provider || item.provider);
      if (!kind) continue;
      push({
        provider: kind,
        accountId: typeof entry.accountId === 'string' && entry.accountId.trim() ? entry.accountId.trim() : undefined,
        accessToken: entry.accessToken,
        source: 'input'
      });

    }
  }

  const authFiles = Array.isArray(input.authFiles) ? input.authFiles : [];
  for (const file of authFiles) {
    if (typeof file !== 'string' || !file.trim()) continue;
    filesChecked.push(file);
    for (const entry of parseAuthJson(safeReadJson(file, fsImpl))) {
      push({
        provider: entry.provider,
        accountId: entry.accountId,
        accessToken: entry.accessToken,
        source: 'file',
        sourceFile: file
      });

    }
  }

  if (input.readLocalAuth === true) {
    for (const { provider, file } of localAuthPaths(env, homedir)) {
      filesChecked.push(file);
      if (!fsImpl.existsSync(file)) continue;
      const entries = parseAuthJson(safeReadJson(file, fsImpl));
      if (!entries.length) {
        warnings.push(`${file} did not contain a supported OAuth access token.`);
        continue;
      }
      for (const entry of entries) {
        push({
          provider: entry.provider,
          accountId: entry.accountId,
          accessToken: entry.accessToken,
          source: 'local-file',
          sourceFile: file
        });
      }
    }
  }

  accounts.sort((a, b) => `${a.provider}\0${a.accountId ?? ''}\0${a.slot ?? ''}`.localeCompare(`${b.provider}\0${b.accountId ?? ''}\0${b.slot ?? ''}`));
  return { accounts, filesChecked: [...new Set(filesChecked)], warnings };
}

/** Remove the account token and bearer values from any text shown to the user. */
export function redact(text, token) {
  let out = String(text ?? '');
  if (token) out = out.split(token).join('[redacted]');
  out = out.replace(/Bearer\s+[A-Za-z0-9._~+/=-]+/gi, 'Bearer [redacted]');
  out = out.replace(/(access_token|refresh_token|id_token|api_key)["']?\s*[:=]\s*["']?[^"'\s,}]+/gi, '$1=[redacted]');
  return out.length > MAX_ERROR_MESSAGE ? `${out.slice(0, MAX_ERROR_MESSAGE)}...` : out;
}

function windowName(seconds, fallback) {
  if (seconds === 18000) return '5-hour';
  if (seconds === 604800) return '7-day';
  if (seconds === 3600) return '1-hour';
  if (typeof seconds === 'number' && seconds > 0) {
    if (seconds % 86400 === 0) return `${seconds / 86400}-day`;
    if (seconds % 3600 === 0) return `${seconds / 3600}-hour`;
    if (seconds % 60 === 0) return `${seconds / 60}-minute`;
    return `${seconds}-second`;
  }
  return fallback;
}

function codexWindow(raw, id, prefix) {
  if (!raw || typeof raw !== 'object') return null;
  const used = numberOrNull(raw.used_percent);
  const seconds = numberOrNull(raw.limit_window_seconds);
  let resetsAt = null;
  if (typeof raw.reset_at === 'number' && Number.isFinite(raw.reset_at) && raw.reset_at > 0) {
    // reset_at is Unix epoch seconds; accept milliseconds defensively.
    const ms = raw.reset_at > 1e12 ? raw.reset_at : raw.reset_at * 1000;
    resetsAt = new Date(ms).toISOString();
  } else if (typeof raw.reset_after_seconds === 'number' && Number.isFinite(raw.reset_after_seconds)) {
    resetsAt = new Date(Date.now() + Math.max(0, raw.reset_after_seconds) * 1000).toISOString();
  }
  const baseName = windowName(seconds, id);
  return {
    id: prefix ? `${prefix}:${id}` : id,
    name: prefix ? `${prefix} · ${baseName}` : baseName,
    usedPercent: used,
    windowSeconds: seconds,
    resetsAt
  };
}

/** Normalize the ChatGPT/Codex `/wham/usage` payload into a stable shape. */
export function normalizeCodexUsage(raw) {
  if (!raw || typeof raw !== 'object') return { provider: 'codex', windows: [], credits: null, plan: null, reached: null, additional: [] };
  const windows = [];
  const limit = raw.rate_limit && typeof raw.rate_limit === 'object' ? raw.rate_limit : {};
  const primary = codexWindow(limit.primary_window, 'primary', '');
  const secondary = codexWindow(limit.secondary_window, 'secondary', '');
  if (primary) windows.push(primary);
  if (secondary) windows.push(secondary);
  const additional = [];
  const extras = Array.isArray(raw.additional_rate_limits) ? raw.additional_rate_limits : [];
  for (const extra of extras) {
    if (!extra || typeof extra !== 'object') continue;
    const label = typeof extra.limit_name === 'string' && extra.limit_name.trim()
      ? extra.limit_name.trim()
      : (typeof extra.metered_feature === 'string' && extra.metered_feature.trim() ? extra.metered_feature.trim() : 'additional');
    const details = extra.rate_limit && typeof extra.rate_limit === 'object' ? extra.rate_limit : {};
    const first = codexWindow(details.primary_window, 'primary', label);
    const second = codexWindow(details.secondary_window, 'secondary', label);
    if (first) windows.push(first);
    if (second) windows.push(second);
    additional.push({ name: label, windows: [first, second].filter(Boolean) });
  }
  const creditsRaw = raw.credits && typeof raw.credits === 'object' ? raw.credits : null;
  const credits = creditsRaw ? {
    hasCredits: typeof creditsRaw.has_credits === 'boolean' ? creditsRaw.has_credits : null,
    unlimited: typeof creditsRaw.unlimited === 'boolean' ? creditsRaw.unlimited : null,
    balance: creditsRaw.balance ?? null
  } : null;
  const reachedRaw = raw.rate_limit_reached_type && typeof raw.rate_limit_reached_type === 'object' ? raw.rate_limit_reached_type : null;
  const reached = reachedRaw ? (reachedRaw.kind ?? reachedRaw.type ?? null) : null;
  return {
    provider: 'codex',
    plan: typeof raw.plan_type === 'string' ? raw.plan_type : null,
    windows,
    credits,
    reached,
    additional
  };
}

/** Normalize the Anthropic `/api/oauth/usage` payload into a stable shape. */
export function normalizeAnthropicUsage(raw) {
  if (!raw || typeof raw !== 'object') return { provider: 'anthropic', windows: [], extraUsage: null };
  const named = [
    ['five_hour', '5-hour'],
    ['seven_day', '7-day'],
    ['seven_day_oauth_apps', '7-day (OAuth apps)'],
    ['seven_day_opus', '7-day (Opus)'],
    ['seven_day_sonnet', '7-day (Sonnet)']
  ];
  const windows = [];
  for (const [id, name] of named) {
    const window = raw[id];
    if (!window || typeof window !== 'object') continue;
    const used = numberOrNull(window.utilization);
    const resetsAt = isoOrNull(window.resets_at);
    if (used === null && !resetsAt) continue;
    windows.push({ id, name, usedPercent: used, resetsAt });
  }
  const extraRaw = raw.extra_usage && typeof raw.extra_usage === 'object' ? raw.extra_usage : null;
  const extraUsage = extraRaw ? {
    enabled: typeof extraRaw.is_enabled === 'boolean' ? extraRaw.is_enabled : null,
    monthlyLimit: numberOrNull(extraRaw.monthly_limit),
    usedCredits: numberOrNull(extraRaw.used_credits),
    utilization: numberOrNull(extraRaw.utilization)
  } : null;
  return { provider: 'anthropic', windows, extraUsage };
}

async function fetchUsage(url, headers, token, timeoutMs, fetchImpl) {
  if (typeof fetchImpl !== 'function') {
    return { ok: false, error: { status: null, kind: 'unsupported', message: 'This Node.js runtime has no built-in fetch (Node.js 18+ is required).' } };
  }
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const response = await fetchImpl(url, {
      method: 'GET',
      headers,
      redirect: 'error',
      signal: controller.signal
    });
    const text = await response.text();
    if (!response.ok) {
      return {
        ok: false,
        error: {
          status: response.status,
          kind: response.status === 429 ? 'rate_limit' : (response.status === 401 || response.status === 403 ? 'auth' : 'http'),
          retryAfter: response.headers.get('retry-after') || undefined,
          message: redact(text.slice(0, 1000), token) || `HTTP ${response.status}`
        }
      };
    }
    try {
      return { ok: true, data: JSON.parse(text) };
    } catch {
      return { ok: false, error: { status: response.status, kind: 'invalid_response', message: redact(text.slice(0, 300), token) } };
    }
  } catch (error) {
    const aborted = error && (error.name === 'AbortError' || error.code === 'ABORT_ERR');
    return {
      ok: false,
      error: {
        status: null,
        kind: aborted ? 'timeout' : 'network',
        message: aborted ? `Request timed out after ${timeoutMs} ms.` : redact(error && error.message ? error.message : String(error), token)
      }
    };
  } finally {
    clearTimeout(timer);
  }
}

/** Query one account. Exported so tests can inject a fake fetch implementation. */
export async function probeAccount(account, { timeoutMs, fetchImpl = fetch, claudeUserAgent = DEFAULT_CLAUDE_USER_AGENT } = {}) {
  if (account.provider === 'codex') {
    const headers = {
      Authorization: `Bearer ${account.accessToken}`,
      Accept: 'application/json',
      'User-Agent': 'codex-cli'
    };
    if (account.accountId) headers['chatgpt-account-id'] = account.accountId;
    const response = await fetchUsage(CODEX_USAGE_URL, headers, account.accessToken, timeoutMs, fetchImpl);
    if (!response.ok) return response;
    const normalized = normalizeCodexUsage(response.data);
    return { ok: true, data: normalized };
  }
  if (account.provider === 'anthropic') {
    const headers = {
      Authorization: `Bearer ${account.accessToken}`,
      Accept: 'application/json',
      'Content-Type': 'application/json',
      'anthropic-beta': 'oauth-2025-04-20',
      'User-Agent': claudeUserAgent || DEFAULT_CLAUDE_USER_AGENT
    };
    const response = await fetchUsage(ANTHROPIC_USAGE_URL, headers, account.accessToken, timeoutMs, fetchImpl);
    if (!response.ok) return response;
    const normalized = normalizeAnthropicUsage(response.data);
    return { ok: true, data: normalized };
  }
  return { ok: false, error: { status: null, kind: 'unsupported', message: 'Unsupported provider.' } };
}

function publicAccount(account) {
  return {
    provider: account.providerLabel || account.provider,
    providerKind: account.provider,
    slot: account.slot,
    accountId: account.accountId,
    source: account.source,
    ...(account.sourceFile ? { sourceFile: account.sourceFile } : {})
  };
}

/** Entry point for the `quota` action. */
export async function runQuota(payload, deps = {}) {
  if (payload?.hook === 'action') {
    const quota = payload.context?.oauth_quota;
    if (!quota) return { ok: false, message: 'Choose one imported account in the current Exo Switch dashboard.' };
    const { provider, account, dryRun, status, checked_at, windows, amounts, plan, low } = quota;
    if (dryRun) return { ok: true, provider, account, dryRun: true };
    return { ok: status === 'ok', provider, account, status, checked_at, windows, amounts, plan, low };
  }
  const input = payload && typeof payload.input === 'object' && payload.input !== null ? payload.input : {};
  const { accounts, filesChecked, warnings } = collectAccounts(payload, deps);
  const notes = [...warnings];
  const timeoutMs = clamp(input.timeoutMs, MIN_TIMEOUT_MS, MAX_TIMEOUT_MS, DEFAULT_TIMEOUT_MS);
  const fetchImpl = deps.fetchImpl || fetch;
  const base = { ok: true, dryRun: input.dryRun === true, timeoutMs, filesChecked };

  if (input.dryRun === true) {
    return {
      ...base,
      accounts: accounts.map((account) => ({ ...publicAccount(account), hasAccessToken: true })),
      requests: [...new Set(accounts.map((a) => a.provider))].sort().map((kind) => ({
        provider: kind,
        method: 'GET',
        url: kind === 'codex' ? CODEX_USAGE_URL : ANTHROPIC_USAGE_URL
      })),
      notes: [...notes, 'Dry run: no network requests were made and access tokens are not included in this output.']
    };
  }

  if (!accounts.length) {
    return {
      ...base,
      fetchedAt: new Date().toISOString(),
      accounts: [],
      errors: [],
      notes: [
        ...notes,
        'No OAuth accounts were available. Import Codex/Claude session accounts first, pass input.accounts/authFiles, or explicitly enable readLocalAuth for standalone use.'
      ]
    };
  }

  const claudeUserAgent = typeof input.userAgent === 'string' && input.userAgent.trim() ? input.userAgent.trim().slice(0, 200) : DEFAULT_CLAUDE_USER_AGENT;
  const settled = await Promise.all(accounts.map(async (account) => {
    const result = await probeAccount(account, { timeoutMs, fetchImpl, claudeUserAgent });
    return { account, result };
  }));
  const results = [];
  const errors = [];
  for (const { account, result } of settled) {
    if (result.ok) {
      results.push({ ...result.data, ...publicAccount(account) });
      for (const window of result.data.windows || []) {
        if (typeof window.usedPercent === 'number' && window.usedPercent >= 100) {
          notes.push(`${publicAccount(account).provider}${account.accountId ? ` (${account.accountId})` : ''} reports ${window.name} at 100% or above.`);
        }
      }
    } else {
      const error = { ...publicAccount(account), ...result.error };
      errors.push(error);
      results.push({ ...publicAccount(account), error: result.error });
    }
  }
  return {
    ...base,
    fetchedAt: new Date().toISOString(),
    accounts: results,
    errors,
    ...(errors.length && results.length > errors.length ? { partial: true } : {}),
    notes
  };
}

/** Entry point for the `explain` action: no network, no token reads. */
export function explain(payload, deps = {}) {
  if (payload?.hook === 'action') {
    return { ok: true, action: 'explain', message: 'Select one imported Codex or Anthropic account. Exo checks its official usage endpoint and supplies only the normalized result. Set dryRun to true to skip the request.' };
  }
  const fsImpl = deps.fsImpl || fs;
  const homedir = deps.homedir || os.homedir();
  const env = deps.env || process.env;
  const input = payload && typeof payload.input === 'object' && payload.input !== null ? payload.input : {};
  const local = localAuthPaths(env, homedir).map((entry) => ({
    provider: entry.provider,
    file: entry.file,
    exists: (() => { try { return fsImpl.existsSync(entry.file); } catch { return false; } })()
  }));
  return {
    ok: true,
    action: 'explain',
    endpoints: [
      { provider: 'codex', method: 'GET', url: CODEX_USAGE_URL, auth: 'Bearer access_token + chatgpt-account-id' },
      { provider: 'anthropic', method: 'GET', url: ANTHROPIC_USAGE_URL, auth: 'Bearer access_token + anthropic-beta: oauth-2025-04-20' }
    ],
    localAuthFiles: local,
    inputs: {
      dryRun: 'Plan accounts and requests without making network calls.',
      readLocalAuth: 'Standalone only; false unless explicitly enabled.',
      accounts: '[{ "provider": "codex|anthropic", "accessToken": "...", "accountId": "..." }] or [{ "authFile": "path" }]',
      authFiles: 'Paths to Codex auth.json or Claude credentials JSON files.',
      timeoutMs: `Per-request timeout in milliseconds (${MIN_TIMEOUT_MS}-${MAX_TIMEOUT_MS}, default ${DEFAULT_TIMEOUT_MS}).`,
      userAgent: 'Optional User-Agent override for the Anthropic usage request.'
    },
    security: [
      'Access tokens are sent only to the two official HTTPS endpoints above with redirects disabled.',
      'Tokens are never printed, cached or written to disk; dryRun omits them from output.',
      'Managed actions receive only a normalized report for one selected account.'
    ],
    readLocalAuthDefault: false
  };
}

async function readStdin() {
  let raw = '';
  for await (const chunk of process.stdin) raw += chunk;
  return raw;
}

function isMain() {
  if (!process.argv[1]) return false;
  const a = path.resolve(process.argv[1]).toLowerCase();
  const b = fileURLToPath(import.meta.url).toLowerCase();
  return a === b;
}

if (isMain()) {
  try {
    const raw = await readStdin();
    let payload;
    try {
      payload = raw.trim() ? JSON.parse(raw) : {};
    } catch {
      console.log(JSON.stringify({ ok: false, message: 'Invalid JSON input.' }, null, 2));
      process.exit(0);
    }
    const action = typeof payload.action === 'string' ? payload.action : 'quota';
    const result = action === 'explain' ? explain(payload) : await runQuota(payload);
    console.log(JSON.stringify(result, null, 2));
  } catch (error) {
    console.log(JSON.stringify({ ok: false, message: error && error.message ? error.message : String(error) }, null, 2));
  }
}