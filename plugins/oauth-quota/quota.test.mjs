import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {
  ANTHROPIC_USAGE_URL,
  CODEX_USAGE_URL,
  collectAccounts,
  explain,
  normalizeAnthropicUsage,
  normalizeCodexUsage,
  parseAuthJson,
  redact,
  runQuota
} from './quota.mjs';

function response(status, body, headers = {}) {
  return {
    ok: status >= 200 && status < 300,
    status,
    headers: { get(name) { return headers[String(name).toLowerCase()] ?? null; } },
    async text() { return typeof body === 'string' ? body : JSON.stringify(body); }
  };
}

test('normalizes Codex primary, secondary, additional, credits and reached windows', () => {
  const normalized = normalizeCodexUsage({
    plan_type: 'pro',
    rate_limit: {
      allowed: true,
      primary_window: { used_percent: 42, limit_window_seconds: 18000, reset_after_seconds: 0, reset_at: 1893456000 },
      secondary_window: { used_percent: 84, limit_window_seconds: 604800, reset_after_seconds: 0, reset_at: 1893542400 }
    },
    additional_rate_limits: [{
      limit_name: 'codex_other',
      metered_feature: 'codex_other',
      rate_limit: { primary_window: { used_percent: 70, limit_window_seconds: 18000, reset_at: 1893456000 } }
    }],
    credits: { has_credits: true, unlimited: false, balance: '12.5' },
    rate_limit_reached_type: { kind: 'primary' }
  });
  assert.equal(normalized.plan, 'pro');
  assert.deepEqual(normalized.windows.map(w => [w.id, w.name, w.usedPercent]), [
    ['primary', '5-hour', 42],
    ['secondary', '7-day', 84],
    ['codex_other:primary', 'codex_other · 5-hour', 70]
  ]);
  assert.equal(normalized.windows[0].resetsAt, new Date(1893456000 * 1000).toISOString());
  assert.deepEqual(normalized.credits, { hasCredits: true, unlimited: false, balance: '12.5' });
  assert.equal(normalized.reached, 'primary');
  assert.equal(normalized.additional.length, 1);
});

test('normalizes Anthropic OAuth utilization windows and extra usage', () => {
  const normalized = normalizeAnthropicUsage({
    five_hour: { utilization: 23.5, resets_at: '2026-12-27T18:00:00Z' },
    seven_day: { utilization: 7, resets_at: '2027-01-02T00:00:00+00:00' },
    seven_day_sonnet: { utilization: null, resets_at: null },
    extra_usage: { is_enabled: true, monthly_limit: 500, used_credits: 42.5, utilization: 8.5 }
  });
  assert.deepEqual(normalized.windows.map(w => [w.id, w.name, w.usedPercent]), [
    ['five_hour', '5-hour', 23.5],
    ['seven_day', '7-day', 7]
  ]);
  assert.equal(normalized.windows[0].resetsAt, '2026-12-27T18:00:00.000Z');
  assert.deepEqual(normalized.extraUsage, { enabled: true, monthlyLimit: 500, usedCredits: 42.5, utilization: 8.5 });
});

test('parses Codex and Claude auth files without importing refresh tokens', () => {
  assert.deepEqual(parseAuthJson({
    tokens: { access_token: 'synthetic-codex', account_id: 'acct-1', refresh_token: 'ignored' }
  }), [{ provider: 'codex', accessToken: 'synthetic-codex', accountId: 'acct-1' }]);
  assert.deepEqual(parseAuthJson({
    claudeAiOauth: { accessToken: 'synthetic-claude', refreshToken: 'ignored' }
  }), [{ provider: 'anthropic', accessToken: 'synthetic-claude' }]);
  assert.deepEqual(parseAuthJson({ OPENAI_API_KEY: 'synthetic-api-key' }), []);
});

test('collects host session OAuth accounts and keeps session labels', () => {
  const payload = {
    context: {
      oauth_accounts: [
        { provider: 'codex-session', slot: 'slot-codex', account_id: 'acct-1', access_token: 'synthetic-codex' },
        { provider: 'anthropic-session', slot: 'slot-claude', access_token: 'synthetic-claude' },
        { provider: 'openai-session', slot: 'slot-api', access_token: 'synthetic-api-key' }
      ]
    },
    input: {}
  };
  const { accounts, filesChecked } = collectAccounts(payload, { homedir: os.tmpdir(), env: {} });
  assert.deepEqual(accounts.map(a => [a.provider, a.providerLabel, a.slot, a.accountId, a.source]), [
    ['anthropic', 'anthropic-session', 'slot-claude', undefined, 'session'],
    ['codex', 'codex-session', 'slot-codex', 'acct-1', 'session']
  ]);
  assert.deepEqual(filesChecked, [], 'local credential files are not read when session accounts exist');
});

test('dry run reports account shape and endpoints without tokens or network calls', async () => {
  let calls = 0;
  const result = await runQuota({
    context: {
      oauth_accounts: [
        { provider: 'codex-session', slot: 'slot-codex', account_id: 'acct-1', access_token: 'synthetic-codex-secret' }
      ]
    },
    input: { dryRun: true }
  }, { fetchImpl: async () => { calls += 1; throw new Error('must not fetch'); } });
  assert.equal(calls, 0);
  assert.equal(result.ok, true);
  assert.equal(result.dryRun, true);
  assert.deepEqual(result.requests, [
    { provider: 'codex', method: 'GET', url: CODEX_USAGE_URL }
  ]);
  assert.deepEqual(result.accounts, [{
    provider: 'codex-session',
    providerKind: 'codex',
    slot: 'slot-codex',
    accountId: 'acct-1',
    source: 'session',
    hasAccessToken: true
  }]);
  const text = JSON.stringify(result);
  assert.ok(!text.includes('synthetic-codex-secret'));
  assert.ok(!text.includes('tokenLength'));
});

test('fetches official endpoints with the expected headers and redacts tokens in failures', async () => {
  const seen = [];
  const fakeFetch = async (url, init) => {
    seen.push({ url, headers: init.headers });
    assert.equal(init.redirect, 'error');
    if (url === CODEX_USAGE_URL) {
      assert.equal(init.headers.Authorization, 'Bearer synthetic-codex-secret');
      assert.equal(init.headers['chatgpt-account-id'], 'acct-1');
      assert.equal(init.headers['User-Agent'], 'codex-cli');
      return response(200, {
        plan_type: 'plus',
        rate_limit: { primary_window: { used_percent: 12, limit_window_seconds: 18000, reset_at: 1893456000 } }
      });
    }
    if (url === ANTHROPIC_USAGE_URL) {
      assert.equal(init.headers.Authorization, 'Bearer synthetic-claude-secret');
      assert.equal(init.headers['anthropic-beta'], 'oauth-2025-04-20');
      return response(200, {
        five_hour: { utilization: 44, resets_at: '2026-12-27T18:00:00Z' },
        seven_day: { utilization: 10, resets_at: '2027-01-02T00:00:00Z' }
      });
    }
    return response(404, 'unexpected');
  };
  const result = await runQuota({
    context: {
      oauth_accounts: [
        { provider: 'codex-session', slot: 'slot-codex', account_id: 'acct-1', access_token: 'synthetic-codex-secret' },
        { provider: 'anthropic-session', slot: 'slot-claude', access_token: 'synthetic-claude-secret' }
      ]
    },
    input: {}
  }, { fetchImpl: fakeFetch });
  assert.equal(result.ok, true);
  assert.equal(result.errors.length, 0);
  assert.deepEqual(result.accounts.map(a => [a.provider, a.providerKind, a.windows.length]), [
    ['anthropic-session', 'anthropic', 2],
    ['codex-session', 'codex', 1]
  ]);

  const failure = await runQuota({
    context: {
      oauth_accounts: [
        { provider: 'codex-session', slot: 'slot-codex', account_id: 'acct-1', access_token: 'synthetic-codex-secret' }
      ]
    },
    input: {}
  }, {
    fetchImpl: async () => response(401, 'invalid token synthetic-codex-secret', { 'retry-after': '5' })
  });
  assert.equal(failure.errors.length, 1);
  assert.equal(failure.errors[0].status, 401);
  assert.equal(failure.errors[0].kind, 'auth');
  assert.equal(failure.errors[0].retryAfter, '5');
  assert.ok(!JSON.stringify(failure).includes('synthetic-codex-secret'));
  assert.ok(JSON.stringify(failure).includes('[redacted]'));
});

test('reads local auth files only on explicit standalone opt-in', async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'exo-quota-test-'));
  try {
    fs.mkdirSync(path.join(home, '.codex'), { recursive: true });
    fs.mkdirSync(path.join(home, '.claude'), { recursive: true });
    fs.writeFileSync(path.join(home, '.codex', 'auth.json'), JSON.stringify({
      tokens: { access_token: 'synthetic-local-codex', account_id: 'acct-local', refresh_token: 'ignored-refresh' }
    }));
    fs.writeFileSync(path.join(home, '.claude', '.credentials.json'), JSON.stringify({
      claudeAiOauth: { accessToken: 'synthetic-local-claude', refreshToken: 'ignored-refresh' }
    }));
    const empty = await runQuota({ input: { dryRun: true } }, { homedir: home, env: {}, fsImpl: fs });
    assert.deepEqual(empty.accounts, []);
    assert.deepEqual(empty.filesChecked, []);
    const result = await runQuota({ context: {}, input: { dryRun: true, readLocalAuth: true } }, { homedir: home, env: {}, fsImpl: fs });
    assert.deepEqual(result.accounts.map(a => [a.provider, a.providerKind, a.accountId, a.source]), [
      ['anthropic', 'anthropic', undefined, 'local-file'],
      ['codex', 'codex', 'acct-local', 'local-file']
    ]);
    assert.ok(!JSON.stringify(result).includes('synthetic-local'));
    assert.ok(!JSON.stringify(result).includes('ignored-refresh'));
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test('explain documents endpoints without requesting tokens or network', () => {
  const result = explain({ input: {} }, { homedir: os.tmpdir(), env: {}, fsImpl: fs });
  assert.equal(result.ok, true);
  assert.deepEqual(result.endpoints.map(e => e.url), [CODEX_USAGE_URL, ANTHROPIC_USAGE_URL]);
  assert.ok(result.inputs.dryRun.includes('without making network calls'));
});

test('redact removes exact tokens and bearer values', () => {
  const text = redact('bad Bearer synthetic-secret and synthetic-secret', 'synthetic-secret');
  assert.equal(text.includes('synthetic-secret'), false);
  assert.ok(text.includes('[redacted]'));
});
test('a managed quota action only formats the selected account report', async () => {
  const deny = () => { throw Error('unexpected I/O'); };
  const deps = { fsImpl: { existsSync: deny, readFileSync: deny }, fetchImpl: deny };
  const payload = { hook: 'action', input: { readLocalAuth: true, authFiles: ['unused'] }, context: {} };
  assert.equal((await runQuota(payload, deps)).ok, false);
  assert.equal(explain(payload, deps).ok, true);
  payload.context.oauth_quota = { provider: 'codex-session', account: 2, status: 'ok',
    windows: [{ name: 'Week', left: 75 }], extra: 'private' };
  const view = await runQuota(payload, deps);
  assert.equal(view.ok, true);
  assert.equal(view.account, 2);
  assert.equal(view.windows[0].left, 75);
  assert.equal(view.extra, undefined);
  payload.context.oauth_quota.dryRun = true;
  assert.deepEqual(await runQuota(payload, deps), { ok: true, dryRun: true, provider: 'codex-session', account: 2 });
});
