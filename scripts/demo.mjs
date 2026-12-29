// Starts the real backend with made-up data on http://127.0.0.1:8977, to try and
// change the page. Changes to files in ui/ show after a reload; changes to Rust code
// need a restart. Nothing outside target/demo is read or changed. Needs Node 22+.
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { setTimeout as sleep } from 'node:timers/promises';

const PORT = Number(process.env.EXO_DEMO_PORT || 8977);
const root = fileURLToPath(new URL('../', import.meta.url));
const demo = path.join(root, 'target', 'demo'), home = path.join(demo, 'home'), bin = path.join(demo, 'bin');
const windows = process.platform === 'win32';
const MODELS = {
  sunrise: ['gpt-6.3-astra', 'gpt-6.3-mini', 'gpt-6-codex'],
  harbor: ['claude-opus-5-6', 'claude-sonnet-5-6', 'claude-haiku-5-5'],
  meadow: ['deepseek-v4', 'qwen4-coder', 'kimi-k3'],
  nightly: ['gpt-6.3-astra', 'claude-sonnet-5-6', 'grok-5-code'],
};

const TRAFFIC = 'Simulated demo request';

const write = (file, value) => {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, typeof value === 'string' ? value : JSON.stringify(value, null, 2));
};
const lines = (rows) => rows.map((r) => JSON.stringify(r)).join('\n') + '\n';
// The same numbers on every start.
let seed = 7;
const random = (n) => { seed = (seed * 48271) % 2147483647; return seed % n; };

/// Answers like a provider, so tests and chats in the page work.
function startProvider() {
  const text = 'Hello from the demo provider. Nothing here is real.';
  // For the Dubias page: a drawing that differs per model, and a list of made-up numbers.
  const sketch = (seed) => {
    const hue = [...seed].reduce((n, c) => (n * 31 + c.charCodeAt(0)) % 360, 7);
    return ['<svg viewBox="0 0 400 300" xmlns="http://www.w3.org/2000/svg">', `<rect width="400" height="300" fill="hsl(${hue} 70% 88%)"/>`, `<circle cx="${80 + hue / 2}" cy="80" r="38" fill="hsl(${hue} 80% 60%)"/>`,
      `<path d="M0 230 Q100 ${130 + hue / 6} 200 220 T400 200 V300 H0Z" fill="hsl(${(hue + 90) % 360} 45% 45%)"/>`, '</svg>'].flatMap((part) => [part, '\n']);
  };
  const numbers = () => Array.from({ length: 33 }, () => Array.from({ length: 10 }, () => 1 + Math.floor(355 * Math.random() ** 1.3)).join(', ') + ', ');
  const server = http.createServer(async (req, res) => {
    let raw = ''; for await (const piece of req) raw += piece;
    const { pathname } = new URL(req.url, 'http://x'), id = pathname.split('/')[1];
    let body;
    try { body = Object(JSON.parse(raw || '{}')); } catch {
      res.writeHead(400, { 'content-type': 'application/json' });
      return res.end('{"error":{"message":"This isn\'t JSON."}}');
    }
    const model = body.model || 'demo';
    // Simulated traffic gets a long answer, word by word. Everything else stays quick.
    const words = raw.includes(TRAFFIC) ? Array(3).fill(text.match(/\S+\s*/g)).flat() : /svg/i.test(raw) ? sketch(id + model) : /1 (to|and|through) 355|355/.test(raw) ? numbers() : [text];
    const usage = { input_tokens: 1200, output_tokens: 80, prompt_tokens: 1200, completion_tokens: 80, total_tokens: 1280 };
    const json = (value, code = 200) => { res.writeHead(code, { 'content-type': 'application/json' }); res.end(JSON.stringify(value)); };
    const stream = async (events) => {
      res.writeHead(200, { 'content-type': 'text/event-stream' });
      for (const e of events) {
        res.write(typeof e === 'string' ? `data: ${e}\n\n` : `${e.type ? `event: ${e.type}\n` : ''}data: ${JSON.stringify(e)}\n\n`);
        if (events.length > 9) await sleep(130);
      }
      res.end();
    };
    await sleep(120 + Math.random() * 400);
    if (id === 'nightly' && Math.random() < 0.3) return json({ error: { message: 'The demo provider is busy.' } }, 503);
    if (id === 'ferry') return json({ error: { message: 'This key was turned off.' } }, 401);
    // What is left: money that runs out, a plan with two parts, and the rest share nothing.
    if (id === 'sunrise' && pathname.endsWith('/v1/usage')) return json({ isValid: true, remaining: 18.42, unit: 'USD', planName: 'Pay as you go', quota: { limit: 50, used: 31.58 } });
    if (id === 'harbor' && pathname.endsWith('/v1/usage')) return json({ isValid: true, remaining: 0.6, unit: 'USD' });
    if (id === 'meadow' && pathname.endsWith('/user/balance')) return json({ balance_infos: [{ currency: 'CNY', total_balance: '3.20' }] });
    if (pathname.endsWith('/models')) return json({ object: 'list', data: (MODELS[id] || []).map((m) => ({ id: m, object: 'model' })) });
    if (pathname.endsWith('/chat/completions')) {
      const choice = (part) => ({ id: 'c1', object: 'chat.completion.chunk', model, choices: [{ index: 0, ...part }] });
      return body.stream ? stream([...words.map((content) => choice({ delta: { role: 'assistant', content } })), { ...choice({ delta: {}, finish_reason: 'stop' }), usage }, '[DONE]'])
        : json({ id: 'c1', object: 'chat.completion', model, choices: [{ index: 0, message: { role: 'assistant', content: text }, finish_reason: 'stop' }], usage });
    }
    if (pathname.endsWith('/messages')) {
      const message = { id: 'm1', type: 'message', role: 'assistant', model, content: [{ type: 'text', text }], stop_reason: 'end_turn', usage };
      return body.stream ? stream([{ type: 'message_start', message: { ...message, content: [] } }, { type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } },
        ...words.map((word) => ({ type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: word } })), { type: 'content_block_stop', index: 0 },
        { type: 'message_delta', delta: { stop_reason: 'end_turn' }, usage }, { type: 'message_stop' }]) : json(message);
    }
    if (pathname.endsWith('/responses')) {
      const item = { id: 'i1', type: 'message', role: 'assistant', status: 'completed', content: [{ type: 'output_text', text, annotations: [] }] };
      const response = { id: 'r1', object: 'response', model, status: 'completed', output: [item], usage };
      return body.stream ? stream([{ type: 'response.created', response: { ...response, status: 'in_progress', output: [] } }, { type: 'response.output_item.added', output_index: 0, item: { ...item, content: [] } },
        ...words.map((delta) => ({ type: 'response.output_text.delta', item_id: 'i1', output_index: 0, content_index: 0, delta })), { type: 'response.output_item.done', output_index: 0, item }, { type: 'response.completed', response }]) : json(response);
    }
    return json({ error: { message: 'Not in the demo.' } }, 404);
  });
  return new Promise((done) => server.listen(0, '127.0.0.1', () => done(server.address().port)));
}

function providers(port) {
  const entry = (id, name, sub, protocol, accent, model) => [id, { name, sub, base_url: `http://127.0.0.1:${port}/${id}/v1`,
    keys: id === 'lantern' ? [] : [`demo-${id}-key`], protocol, accent, default_model: model, fallback_model: '',
    // Harbor stays careful, so its balance waits for a press of the button.
    stealth_mode: id === 'harbor' }];
  write(path.join(home, 'ExoProxy', 'proxy_config.json'), {
    initialized: true, onboarding_seen: true, default_provider: 'sunrise', failover_queue: ['meadow', 'nightly'],
    providers: Object.fromEntries([
      entry('sunrise', 'Sunrise API', 'Main account', 'responses', '#E86A33', 'gpt-6.3-astra'),
      entry('harbor', 'Harbor Relay', 'Claude models', 'anthropic', '#6E8BFF', 'claude-sonnet-5-6'),
      entry('meadow', 'Meadow', 'Cheap open models', 'chat_completions', '#3FBF7F', 'deepseek-v4'),
      entry('nightly', 'Nightly Mirror', 'Fails now and then', 'chat_completions', '#C77DFF', 'grok-5-code'),
      // One without a key, and one whose address is wrong, to see how the page explains it.
      entry('lantern', 'Lantern', 'No key yet', 'chat_completions', '#E0B341', ''),
      entry('ferry', 'Old Ferry', 'Always refuses', 'chat_completions', '#D9637A', ''),
    ]),
  });
}

function usage() {
  const now = Math.floor(Date.now() / 1000), rows = [], models = new Map();
  for (let i = 0; i < 1400; i++) {
    const provider = Object.keys(MODELS)[[0, 0, 0, 1, 1, 2, 3][random(7)]], model = MODELS[provider][random(3)];
    const row = { ts: now - random(60 * 86400), source: 'Exo Proxy', provider, model, fresh_input: 300 + random(9000), cached_input: random(60000),
      output_tokens: 50 + random(3500), ttft_ms: 250 + random(2600), status: random(25) ? 200 : 503, cache_written: 0 };
    rows.push(row);
    const key = `${provider}/${model}`, m = models.get(key) || { provider, model, selected: 0, actual_calls: 0, failed: 0, input_tokens: 0, output_tokens: 0, cached_tokens: 0, avg_ttft_ms: 900, last_call: '' };
    models.set(key, { ...m, selected: m.selected + 1, actual_calls: m.actual_calls + 1, failed: m.failed + (row.status === 200 ? 0 : 1),
      input_tokens: m.input_tokens + row.fresh_input + row.cached_input, output_tokens: m.output_tokens + row.output_tokens, cached_tokens: m.cached_tokens + row.cached_input });
  }
  const all = [...models.values()], sum = (key) => all.reduce((n, m) => n + m[key], 0);
  write(path.join(home, 'ExoProxy', 'proxy_events.jsonl'), lines(rows.sort((a, b) => a.ts - b.ts)));
  write(path.join(home, 'ExoProxy', 'usage_stats.json'), { total_requests: rows.length, total_actual_calls: rows.length, failed_requests: sum('failed'),
    total_input_tokens: sum('input_tokens'), total_output_tokens: sum('output_tokens'), total_cached_tokens: sum('cached_tokens'), model_usage: all, daily_buckets: [] });
}

function chats() {
  const talks = [
    ['shop', 'Add a discount code to the checkout', 'I added a field for the code and check it on the server.', 'What if the code has expired?', 'Then the page says so and the price stays the same.'],
    ['shop', 'The cart total is wrong with two currencies', 'The total was rounded too early. It is rounded once at the end now.', 'Add a test for that', 'Added a test with euros and yen.'],
    ['weather-app', 'Show the forecast for five days', 'The page now shows five cards, one per day.', 'Make it work on phones', 'The cards are in one column on small screens now.'],
    ['weather-app', 'Why is the first load so slow?', 'It waits for three requests in a row. I run them at the same time now.', 'Nice, how much faster?', 'From about 1.8 to 0.7 seconds here.'],
    ['notes', 'Write a script that backs up my notes', 'Here is a script that makes a **dated copy** every evening. Run it with `node backup.mjs`:\n\n```js\nimport { cpSync } from "node:fs";\n\nconst day = new Date().toISOString().slice(0, 10);\ncpSync("notes", `backups/${day}`, { recursive: true });\n```\n\nIt never changes the notes themselves.', 'Keep only the last ten', 'Done. It deletes older copies after a new one is ready.'],
  ];
  talks.forEach(([folder, ...texts], i) => {
    const start = Date.now() - (i * 31 + 2) * 3600_000, at = (n) => new Date(start + n * 60_000).toISOString(), cwd = `C:\\demo\\${folder}`;
    const claude = texts.map((text, n) => ({ type: n % 2 ? 'assistant' : 'user', timestamp: at(n), cwd, sessionId: `demo-${i}`,
      message: { role: n % 2 ? 'assistant' : 'user', content: n % 2 ? [{ type: 'tool_use', id: `t${n}`, name: 'Bash', input: { command: 'npm test' } }, { type: 'text', text }] : text } }));
    // Which skills the model was told about, and one it used.
    const skill = i % 2 ? 'plain-words' : 'commit-messages', meta = { timestamp: at(1), cwd, sessionId: `demo-${i}` };
    claude.splice(1, 0, { type: 'attachment', ...meta, attachment: { type: 'skill_listing', isInitial: true, skillCount: 3, content: '- commit-messages: Writes short, clear commit messages.\n- plain-words: Explains things without jargon.\n- my-own-skill: A skill that only Claude Code has.' } },
      { type: 'assistant', ...meta, message: { role: 'assistant', content: [{ type: 'tool_use', id: 's', name: 'Skill', input: { skill } }] } },
      { type: 'user', ...meta, message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: 's', content: `Launching skill: ${skill}` }] } },
      { type: 'user', isMeta: true, ...meta, message: { role: 'user', content: [{ type: 'text', text: `Base directory for this skill: C:\\demo\\skills\\${skill}\n\n${'Keep it short and say what changed. '.repeat(60)}` }] } });
    write(path.join(home, '.claude', 'projects', `C--demo-${folder}`, `demo-${i}.jsonl`), lines(claude));
    const codex = [{ timestamp: at(0), type: 'session_meta', payload: { id: `demo-codex-${i}`, cwd, timestamp: at(0), source: 'cli' } },
      ...texts.map((text, n) => ({ timestamp: at(n), type: 'response_item', payload: { type: 'message', role: n % 2 ? 'assistant' : 'user', content: [{ type: n % 2 ? 'output_text' : 'input_text', text }] } }))];
    if (i % 2) write(path.join(home, '.codex', 'sessions', '2026', `demo-${i}.jsonl`), lines(codex));
  });
}

function apps() {
  fs.copyFileSync(path.join(root, 'scripts', 'demo-app.mjs'), path.join(bin, 'demo-app.mjs'));
  for (const app of ['claude', 'codex', 'grok', 'mcode', 'openclaw', 'pi']) {
    if (windows) write(path.join(bin, `${app}.cmd`), `@"${process.execPath}" "%~dp0demo-app.mjs" ${app} %*\r\n`);
    else {
      write(path.join(bin, app), `#!/bin/sh\nexec "${process.execPath}" "${bin}/demo-app.mjs" ${app} "$@"\n`);
      fs.chmodSync(path.join(bin, app), 0o755);
    }
  }
  write(path.join(home, '.codex', 'config.toml'), 'model = "gpt-6.3-astra"\n\n[marketplaces.demo-official]\nsource_type = "git"\nsource = "demo/demo-official"\n\n[plugins."github@demo-official"]\nenabled = true\n\n[plugins."figma@demo-official"]\nenabled = false\n');
  write(path.join(home, '.grok', 'config.toml'), '[plugins]\ndisabled = ["diagrams"]\n');
  write(path.join(home, '.pi', 'agent', 'settings.json'), { packages: ['npm:demo-pi-tools'] });
  fs.mkdirSync(path.join(home, '.openclaw'), { recursive: true });
  // ECC as it is really installed: a folder in Claude Code, a marked block in the others.
  for (const rule of ['common/testing', 'common/security', 'rust/coding-style']) write(path.join(home, '.claude', 'rules', 'ecc', `${rule}.md`), '# Demo rule\n');
  for (const agent of ['planner', 'code-reviewer']) write(path.join(home, '.claude', 'agents', `${agent}.md`), '# Demo agent\n');
  write(path.join(home, '.claude', 'settings.json'), { hooks: { Stop: [{ hooks: [] }], SessionStart: [{ hooks: [] }] } });
  write(path.join(home, '.config', 'opencode', 'AGENTS.md'), 'Keep answers short.\n\n<!-- BEGIN CC-SWITCH ECC MANAGED -->\n### ECC Rule (common/testing.md)\nDemo\n### ECC Rule (common/security.md)\nDemo\n<!-- END CC-SWITCH ECC MANAGED -->\n');
  const skill = (dir, name, about) => write(path.join(dir, name, 'SKILL.md'), `---\nname: ${name}\ndescription: ${about}\n---\n\nThis is a demo skill.\n`);
  const shared = path.join(home, 'ExoProxy', 'skills');
  skill(shared, 'commit-messages', 'Writes short, clear commit messages.');
  skill(shared, 'plain-words', 'Explains things without jargon.');
  skill(path.join(home, '.agents', 'skills'), 'release-notes', 'Turns a list of changes into release notes.');
  skill(path.join(home, '.cc-switch', 'skills'), 'sql-helper', 'Writes and explains database queries.');
  skill(path.join(home, 'projects', 'shop', '.claude', 'skills'), 'shop-rules', 'How the demo shop is built.');
  write(path.join(home, '.claude.json'), { projects: { [path.join(home, 'projects', 'shop')]: {} } });
  write(path.join(home, '.cursor', 'mcp.json'), { mcpServers: { browser: { command: 'npx', args: ['demo-browser'] }, tickets: { url: 'https://tickets.example.test/mcp' } } });
  skill(path.join(home, '.claude', 'skills'), 'my-own-skill', 'A skill that only Claude Code has.');
}

async function build() {
  console.log('Building…');
  const out = execFileSync('cargo', ['test', '--locked', '--no-run', '--message-format=json'], { cwd: root, encoding: 'utf8', maxBuffer: 1 << 28, stdio: ['ignore', 'pipe', 'inherit'] });
  const made = out.split('\n').filter((l) => l.startsWith('{')).map((l) => JSON.parse(l));
  const program = made.find((m) => m.executable && m.profile?.test && m.target.name === 'exo-switch')?.executable;
  if (!program) throw new Error('The build made no test program.');
  // A copy, so that later builds aren't blocked while the demo runs.
  const copy = path.join(demo, windows ? 'demo.exe' : 'demo');
  // Windows keeps a program locked for a moment after it ends or was built.
  for (let left = 20; ; left--) {
    try { fs.copyFileSync(program, copy); return copy; } catch (error) {
      if (!left || !['EBUSY', 'EPERM', 'EACCES'].includes(error.code)) throw error;
      await sleep(500);
    }
  }
}

const post = async (address, body) => {
  const answer = await fetch(`http://127.0.0.1:${PORT}/_api/${address}`, { method: 'POST', body: JSON.stringify(body),
    headers: { 'content-type': 'application/json',  'x-exo-editor': '1', 'x-exo-session': fs.readFileSync(path.join(home, 'ExoProxy', 'demo.html'), 'utf8').split('#exo=')[1].split('"')[0], origin: `http://127.0.0.1:${PORT}` } });
  if (!answer.ok) console.error(`${address}: ${await answer.text()}`);
};

/// These go through Exo itself, so they are saved exactly as from the page.
async function sharedTools() {
  const server = (name, spec, on) => post('shared/change', { do: 'save_server', old: null, server: { name, spec, apps: on } });
  await server('files', { type: 'stdio', command: 'npx', args: ['-y', '@modelcontextprotocol/server-filesystem', 'C:\\demo'], env: {} }, ['claude', 'codex']);
  await server('docs', { type: 'http', url: 'https://docs.example.test/mcp', headers: {} }, ['claude', 'gemini', 'opencode']);
  await post('shared/change', { do: 'save_instructions', id: null, name: 'How I work', text: 'Use short sentences.\nRun the tests before you say something is done.' });
  await post('shared/change', { do: 'set_skills', names: ['commit-messages', 'plain-words'], app: 'claude', on: true });
  await post('shared/change', { do: 'set_skills', names: ['commit-messages'], app: 'codex', on: true });
}

/// Apps that use several providers, and requests that look as if they came from them.
const WIRED = {
  opencode: { agent: 'opencode/1.0', models: ['exo/meadow@high/deepseek-v4', 'exo/meadow/kimi-k3', 'exo/harbor/claude-sonnet-5-6'] },
  pi: { agent: 'pi-coding-agent/1.0', models: ['exo/meadow/deepseek-v4', 'exo/nightly/grok-5-code'] },
  claude: { agent: 'claude-cli/2.0', models: ['exo/harbor/claude-opus-5-6', 'exo/harbor@low/claude-haiku-5-5'] },
};

async function traffic() {
  for (const [app, { models }] of Object.entries(WIRED)) await post(`app-settings/${app}/models`, models);
  if (process.env.EXO_DEMO_TRAFFIC === '0') return;
  const send = async () => {
    const { agent, models } = Object.values(WIRED)[random(3)], model = models[random(models.length)];
    const answer = await fetch(`http://127.0.0.1:${PORT}/v1/chat/completions`, { method: 'POST', headers: { 'content-type': 'application/json', 'user-agent': agent },
      body: JSON.stringify({ model, stream: true, messages: [{ role: 'user', content: `${TRAFFIC}. ${'Some words to send. '.repeat(20 + random(200))}` }] }) });
    await answer.text();
  };
  setInterval(() => send().catch((e) => console.error(`traffic: ${e.message}`)), 2500);
}

function environment() {
  // Only what a program needs to start. Everything personal points into the demo.
  const keep = ['SystemRoot', 'windir', 'ComSpec', 'PATHEXT', 'NUMBER_OF_PROCESSORS', 'LANG'];
  const env = Object.fromEntries(keep.filter((k) => process.env[k]).map((k) => [k, process.env[k]]));
  const system = windows ? [path.join(process.env.SystemRoot, 'System32')] : ['/usr/bin', '/bin'];
  const temp = path.join(demo, 'temp');
  fs.mkdirSync(temp, { recursive: true });
  return { ...env, PATH: [bin, ...system].join(path.delimiter), HOME: home, USERPROFILE: home, TEMP: temp, TMP: temp, TMPDIR: temp,
    APPDATA: path.join(home, 'AppData', 'Roaming'), LOCALAPPDATA: path.join(home, 'AppData', 'Local'), XDG_CONFIG_HOME: path.join(home, '.config'),
    CODEX_HOME: path.join(home, '.codex'), EXO_TEST_PROFILE: home, EXO_DEMO_PORT: String(PORT), EXO_SWITCH_PORT: String(PORT), NO_PROXY: '127.0.0.1,localhost' };
}

// Only the demo's own folder, made by the last start.
fs.mkdirSync(demo, { recursive: true });
const downloads = path.join(home, 'ExoProxy', 'skill_downloads'), kept = path.join(demo, 'skill_downloads');
if (fs.existsSync(downloads)) {
  fs.rmSync(kept, { recursive: true, force: true });
  fs.renameSync(downloads, kept);
}
for (const old of [home, bin]) fs.rmSync(old, { recursive: true, force: true });
fs.mkdirSync(bin, { recursive: true });
const program = await build();
if (fs.existsSync(kept)) {
  fs.mkdirSync(path.dirname(downloads), { recursive: true });
  fs.renameSync(kept, downloads);
}
providers(await startProvider());
usage();
chats();
apps();
const backend = spawn(program, ['--exact', 'demo::serve', '--ignored', '--nocapture'], { env: environment(), cwd: demo, stdio: ['ignore', 'inherit', 'inherit'], windowsHide: true });
backend.on('exit', (code) => process.exit(code ?? 1));
for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) process.on(signal, () => backend.kill());
process.on('exit', () => backend.kill());
for (let i = 0; i < 100; i++) {
  if (await fetch(`http://127.0.0.1:${PORT}/_api/health`).then((r) => r.ok, () => false)) break;
  await sleep(100);
}
await sharedTools();
await traffic();
await post('scan-all', {});
console.log('Open the paired demo:', path.join(home, 'ExoProxy', 'demo.html'));
