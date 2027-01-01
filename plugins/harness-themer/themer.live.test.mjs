import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { withBrowser } from '../../scripts/smoke-browser.mjs';
import { spawnSync } from 'node:child_process';
import { testProcess } from '../../scripts/test-process.mjs';
import { fileURLToPath } from 'node:url';

// Headless Chromium integration test for the Claude Desktop live path.
// Run with:  node --test plugins/harness-themer/themer.live.test.mjs
// (skipped automatically when no Chromium-based browser is installed).

const here = path.dirname(fileURLToPath(import.meta.url));
const THEMER = path.join(here, 'themer.mjs');
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const tempDir = (prefix) => fs.mkdtempSync(path.join(os.tmpdir(), prefix));

function runThemer(stateDir, payload) {
  const result = spawnSync(process.execPath, [THEMER, '--state-dir', stateDir], {
    ...testProcess(), input: JSON.stringify(payload), encoding: 'utf8', timeout: 14000
  });
  assert.equal(result.status, 0, result.stderr || result.stdout);
  return JSON.parse(result.stdout);
}
function findChrome() {
  const candidates = [
    process.env.CHROME_BIN,
    process.platform === 'win32' ? path.join(process.env.ProgramFiles || 'C:\\Program Files', 'Google', 'Chrome', 'Application', 'chrome.exe') : null,
    process.platform === 'win32' ? path.join(process.env['ProgramFiles(x86)'] || 'C:\\Program Files (x86)', 'Microsoft', 'Edge', 'Application', 'msedge.exe') : null,
    '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', '/usr/bin/google-chrome', '/usr/bin/chromium', '/usr/bin/chromium-browser'
  ].filter(Boolean);
  return candidates.find((candidate) => { try { return fs.statSync(candidate).isFile(); } catch { return false; } }) || null;
}

test('Claude Desktop live mode injects, watches across a reload, reports status and resets', { timeout: 60000 }, async (t) => {
  if (typeof fetch !== 'function' || typeof WebSocket !== 'function') return t.skip('Node.js 22+ built-in fetch/WebSocket required');
  const chrome = findChrome();
  if (!chrome) return t.skip('No Chromium-based browser found for the live CDP test');
  await withBrowser(async ({ port, send }) => {
    const temp = tempDir('exo-themer-live-');
    const stateDir = path.join(temp, 'state');
    t.after(() => fs.rmSync(temp, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }));
    let reset;
    try {
      const applied = runThemer(stateDir, { action: 'apply', input: { harness: 'claude-desktop', port, launch: false, watch: true, theme: { sidebarBackground: '#101A2A', accent: '#D97756', borderThickness: 2, cornerRadius: 12 } } });
      assert.equal(applied.ok, true, JSON.stringify(applied));
      const result = applied.results[0];
      assert.equal(result.method, 'style-injection');
      assert.ok(result.injectedCount >= 1);
      assert.equal(result.watcher.running, true);

      await wait(1800);
      const status = runThemer(stateDir, { action: 'status', input: { harness: 'claude-desktop', port } });
      const live = status.harnesses['claude-desktop'].live;
      assert.equal(live.listening, true);
      assert.equal(live.watcher.running, true);
      assert.ok(live.pages.some((page) => page.ok && page.hasTheme));

      await send('Page.reload');
      await wait(3200);
      const afterReload = runThemer(stateDir, { action: 'status', input: { harness: 'claude-desktop', port } });
      assert.ok(afterReload.harnesses['claude-desktop'].live.pages.some((p) => p.ok && p.hasTheme));
    } finally {
      // Stop the fixture watcher even if a reload or assertion failed.
      reset = runThemer(stateDir, { action: 'reset', input: { harness: 'claude-desktop', port } });
    }
    assert.equal(reset.ok, true);
    assert.equal(reset.results[0].watcherStopped, true);
    assert.ok(reset.results[0].removed.some((p) => p.removed));
    await wait(400);
    const after = runThemer(stateDir, { action: 'status', input: { harness: 'claude-desktop', port } });
    assert.equal(after.harnesses['claude-desktop'].live.watcher.running, false);
    assert.ok(after.harnesses['claude-desktop'].live.pages.every((p) => !p.hasTheme));
  }, chrome);
});
