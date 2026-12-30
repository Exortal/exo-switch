// Test the embedded dashboard and production guards, not the mock API. The
// test binary redirects profiles to a disposable directory and starts no tray.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import fs from 'node:fs/promises';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { withBrowser } from './smoke-browser.mjs';
import { build, environment } from './test-router.mjs';

const prefix = path.join(os.tmpdir(), 'exo-pairing-');
const dir = await fs.mkdtemp(prefix);
const data = path.join(dir, 'home', 'ExoProxy');
const occupied = net.createServer(socket => socket.destroy());
let backend, stopped;
try {
  const program = await build(dir);
  await new Promise((ok, fail) => occupied.once('error', fail).listen(0, '127.0.0.1', ok));
  const preferred = occupied.address().port;
  const env = { ...environment(dir, preferred), EXO_DEMO_EMBEDDED: '1' };
  backend = spawn(program, ['--exact', 'demo::serve', '--ignored', '--nocapture'], {
    env, cwd: dir, stdio: ['ignore', 'inherit', 'inherit'], windowsHide: true
  });
  stopped = new Promise(resolve => { backend.once('exit', resolve); backend.once('error', resolve); });
  let port;
  for (let i = 0; i < 200; i++) {
    if (backend.exitCode !== null) throw Error('The test router exited at startup.');
    try {
      port = Number(await fs.readFile(path.join(data, 'demo.port'), 'utf8'));
      if (port) break;
    } catch (error) { if (error.code !== 'ENOENT') throw error; }
    await sleep(80);
  }
  assert.ok(port && port !== preferred, 'the router must select another port');
  const base = 'http://127.0.0.1:' + port;
  const request = name => fetch(base + name, { signal: AbortSignal.timeout(6000) });
  assert.equal((await (await request('/_api/health')).json()).app, 'exo-switch');
  for (const name of ['state', 'events', 'export']) {
    const response = await request('/_api/' + name);
    assert.equal(response.status, 401);
    assert.equal(response.headers.get('cache-control'), 'no-store');
  }
  assert.equal((await request('/_ui/exa')).status, 204, 'no overlay before onboarding');
  const dashboard = await request('/_ui');
  const csp = dashboard.headers.get('content-security-policy');
  assert.match(csp, /frame-ancestors 'none'/);
  assert.match(csp, /script-src 'self' 'nonce-/);
  assert.equal(dashboard.headers.get('referrer-policy'), 'no-referrer');
  assert.equal(dashboard.headers.get('cache-control'), 'no-store');
  const html = await dashboard.text();
  assert.ok(!html.includes('#exo=') && !html.includes('X-Exo-Session:'));
  const launcher = pathToFileURL(path.join(data, 'demo.html')).href;
  await withBrowser(async ({ send, evaluate, inPage, until, problems }) => {
    await send('Page.navigate', { url: base + '/_ui' });
    await until("document.querySelector('dialog[aria-label=\"Pair Exo Switch\"]')?.open");
    assert.equal(await evaluate('document.title'), 'Exo Switch', 'an unpaired window cannot be reused by the tray');
    // Do not put the session itself in a browser argument, URL log or assertion.
    await send('Page.navigate', { url: launcher });
    await until("location.pathname === '/_ui' && document.querySelector('#guideBg')?.open");
    assert.equal(await evaluate('location.hash.length'), 0);
    assert.equal(await evaluate('S.local_url'), base);
    const title = await evaluate('document.title');
    assert.match(title, /^Exo Switch \[[a-f0-9]{12}\]$/);
    assert.equal(await evaluate('S.window_title'), title);
    assert.ok(await evaluate("!!sessionStorage.getItem('exo.management') && !localStorage.getItem('exo.management')"));
    assert.ok(await inPage(async () => {
      const state = await fetch('/_api/state');
      const stream = await fetch('/_api/events');
      const ok = stream.ok && stream.headers.get('content-type').startsWith('text/event-stream');
      await stream.body.cancel();
      return ok && state.ok && !(await state.json()).onboarding_seen &&
        (await fetch('/_api/export')).status === 403;
    }));
    await evaluate("byId('guideNext').click()");
    await until("!byId('guidePrev').hidden");
    await evaluate('finishGuide()');
    await until("!byId('guideBg').open && S.onboarding_seen");
    await evaluate("window.beforeSmokeReload = true");
    await send('Page.reload');
    await until("!window.beforeSmokeReload && typeof S !== 'undefined' && S.local_url && S.onboarding_seen");
    assert.equal(await inPage(async () => (await fetch('/_api/state')).status), 200);
    assert.equal(await evaluate('document.title'), title, 'the same backend keeps its paired window identity');
    assert.deepEqual(problems, []);
  });
  const overlay = await request('/_ui/exa');
  assert.equal(overlay.status, 200);
  assert.match(overlay.headers.get('content-security-policy'), /script-src 'self' 'nonce-/);
  assert.match(await overlay.text(), /session\.js[\s\S]+<script nonce=/);
  console.log('PASS: occupied port, unpaired denial, private launcher, CSP, dashboard, SSE, export confirmation, onboarding, reload and overlay.');
} finally {
  occupied.close();
  if (backend) {
    if (backend.exitCode === null && backend.signalCode === null) backend.kill();
    await Promise.race([stopped, sleep(3000)]);
  }
  if (path.dirname(dir) === path.dirname(prefix) && dir.startsWith(prefix)) {
    await fs.rm(dir, { recursive: true, force: true, maxRetries: 20, retryDelay: 150 });
  }
}
