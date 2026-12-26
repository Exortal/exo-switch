// Node 22+ and a Chromium binary (set CHROME_BIN if it is not on PATH).
// Runs the real dashboard against a loopback fixture, never the user's Exo backend.
import assert from 'node:assert/strict';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import fs from 'node:fs/promises';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { setTimeout as sleep } from 'node:timers/promises';

const root = fileURLToPath(new URL('../', import.meta.url));
const state = {version:'test', enabled:true, onboarding_seen:false, default_provider:'mock',
  providers:[{id:'mock', name:'Fixture', base_url:'https://fixture.invalid/v1beta', route:'/p/mock/v1',
    key_count:1, protocol:'gemini', stealth_mode:true, probe:{models:['local-model'], model_results:{}}}],
  settings:{hide_mascot:false, failover_queue:[], blocked_models:[], auto_check:{}, dubias:{}},
  activity:[], model_usage:[], breakers:[], total_requests:0, total_input_tokens:0, total_output_tokens:0};
const posts = [], images = [], problems = [];
const server = http.createServer(async (req, res) => {
  const url = new URL(req.url, 'http://localhost'), p = url.pathname;
  const json = obj => { res.writeHead(200, {'Content-Type':'application/json'}); res.end(JSON.stringify(obj)); };
  try {
    if (p.startsWith('/_api/')) {
      if (p === '/_api/events') { res.writeHead(200, {'Content-Type':'text/event-stream'}); res.write(': fixture\n\n'); return; }
      if (p === '/_api/state') return json(state);
      if (p === '/_api/notices') return json({notices:[]});
      if (p === '/_api/cc-switch/status') return json({ok:true, found:true, readable:true, provider_count:2});
      if (p === '/_api/provider/mock') return json({...state.providers[0], keys:[]});
      if (req.method === 'POST') {
        let raw = ''; for await (const chunk of req) raw += chunk;
        const data = raw ? JSON.parse(raw) : null;
        posts.push({p, data});
        if (p === '/_api/onboarding/seen') { state.onboarding_seen = true; state.settings.hide_mascot = data.hide_mascot; }
        if (p === '/_api/import/router') return json({ok:true, imported:1, keys:1, skipped:0, unmatched:0});
        if (p === '/_api/settings') Object.assign(state.settings, data);
        return json({ok:true, id:'mock', message:'Fixture import complete.'});
      }
      return json({ok:true, services:[], servers:[], releases:[]});
    }
    if (p === '/') {
      let html = await fs.readFile(path.join(root, 'ui/index.html'), 'utf8');
      if (!state.onboarding_seen || state.settings.hide_mascot) html = html.replace('<html ', '<html class="no-mascot" ');
      res.writeHead(200, {'Content-Type':'text/html; charset=utf-8'}); return res.end(html);
    }
    if (p.startsWith('/_ui/exa/')) images.push(p);
    const asset = p === '/icon.png' || p === '/favicon.ico' ? 'assets/' + (p === '/icon.png' ? 'icon.png' : 'icon.ico')
      : /^\/_ui\/[a-zA-Z0-9_./-]+$/.test(p) && !p.includes('..') ? 'ui/' + p.slice(5) : null;
    if (!asset) { res.writeHead(404); return res.end(); }
    const type = {'.js':'text/javascript','.css':'text/css','.png':'image/png','.svg':'image/svg+xml','.webp':'image/webp'};
    const content = await fs.readFile(path.join(root, asset));
    res.writeHead(200, {'Content-Type':type[path.extname(asset)] || 'application/octet-stream'}); res.end(content);
  } catch { res.writeHead(500); res.end('Fixture error'); }
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
state.local_url = 'http://127.0.0.1:' + server.address().port;
const prefix = path.join(os.tmpdir(), 'exo-smoke-');
const profile = await fs.mkdtemp(prefix);
const bin = process.env.CHROME_BIN || (process.platform === 'win32' ? path.join(process.env.ProgramFiles, 'Google/Chrome/Application/chrome.exe') : 'chromium');
const browser = spawn(bin, ['--headless=new','--remote-debugging-port=0','--user-data-dir='+profile,
  '--no-first-run','--no-default-browser-check','--disable-background-networking','--disable-gpu',
  '--no-proxy-server','--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1','--window-size=1180,800','about:blank'],
  {stdio:'ignore', windowsHide:true});
let startError; browser.on('error', e => { startError = e; });
const stopped = new Promise(resolve => { browser.once('exit', resolve); browser.once('error', resolve); });
let ws;
try {
  let target;
  for (let i=0; i<100 && !target; i++) {
    if (startError) throw startError;
    if (browser.exitCode !== null) throw Error('Chromium exited before startup');
    try {
      const port = (await fs.readFile(path.join(profile, 'DevToolsActivePort'), 'utf8')).split('\n')[0];
      const targets = await (await fetch('http://127.0.0.1:'+port+'/json/list')).json();
      target = targets.find(t => t.type === 'page');
    } catch { await sleep(100); }
  }
  assert.ok(target, 'Chromium must be able to start with a clean test profile');
  ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((ok,no) => { ws.onopen=ok; ws.onerror=no; });
  let seq=0; const pending = new Map();
  ws.onmessage = ev => {
    const m=JSON.parse(ev.data);
    if (m.method === 'Runtime.exceptionThrown') problems.push(m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text);
    if (!pending.has(m.id)) return;
    const [ok,no]=pending.get(m.id); pending.delete(m.id);
    if (m.error) no(Error(m.error.message)); else ok(m.result);
  };
  function send(method,params={}) {
    return new Promise((ok,no) => { const id=++seq; const timer=setTimeout(()=>no(Error('CDP timeout: '+method)),12000);
      pending.set(id,[v=>{clearTimeout(timer);ok(v);},e=>{clearTimeout(timer);no(e);}]); ws.send(JSON.stringify({id,method,params})); });
  }
  async function evaluate(expression) {
    const r=await send('Runtime.evaluate',{expression,awaitPromise:true,returnByValue:true});
    if (r.exceptionDetails) throw Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text);
    return r.result.value;
  }
  async function until(expr) {
    for (let i=0;i<100;i++) { if (await evaluate(expr)) return; await sleep(60); }
    const diag = await evaluate("JSON.stringify({url:location.href,title:document.title,body:document.body?.innerText.slice(0,100),toolStatus:document.querySelector('#toolStatus')?.textContent,guide:typeof openGuide,state:typeof S,ready:document.readyState})");
    throw Error('Dashboard did not reach: '+expr+'; '+diag+'; '+problems.join('; '));
  }
  await send('Runtime.enable'); await send('Page.enable'); await send('Page.navigate',{url:state.local_url});
  await until("document.querySelector('#guideBg')?.open");
  assert.equal(images.length,0,'no character art requested on first launch');
  assert.equal(posts.filter(x=>/import|onboarding/.test(x.p)).length,0);
  await evaluate("byId('guideMascot').click(); byId('guideRadius').value=7; byId('guideRadius').dispatchEvent(new Event('input')); byId('guideNext').click()");
  await until("!byId('guideDb').disabled");
  await evaluate("byId('guideDb').click()");
  await until("byId('guideCcResult').textContent.includes('complete')");
  assert.deepEqual(posts.find(x=>x.p.endsWith('import-db')).data,{import_usage:false});
  await evaluate(`(async () => {
    const data = {providerNodes:[{id:'custom',apiType:'responses',type:'openai-compatible',baseUrl:'https://fixture.invalid/v1'}],
      providerConnections:[{provider:'custom',authType:'apikey',apiKey:'fixture-key',refreshToken:'excluded'}],apiKeys:[{key:'excluded'}]};
    const input = byId('guideRouter'), dt = new DataTransfer();
    dt.items.add(new File([JSON.stringify(data)], 'backup.json'));
    input.files = dt.files;
    window.confirm = () => false;
    await importRouterFile(input);
    if (!byId('guideCcResult').textContent.includes('1 new providers')) throw Error('Missing preview');
    const retry = new DataTransfer();
    retry.items.add(new File([JSON.stringify(data)], 'backup.json'));
    input.files = retry.files;
    window.confirm = () => true;
    await importRouterFile(input);
  })()`);
  const imports = posts.filter(x => x.p === '/_api/import/router');
  assert.deepEqual(imports.map(x => !!x.data.apply), [false,false,true]);
  assert.ok(imports.every(x => !JSON.stringify(x.data).includes('excluded')));
  await evaluate("byId('guideNext').click();byId('guideAuth').click();byId('toolSave').click()");
  await until("byId('toolStatus').textContent.includes('Choose a JSON file') && !byId('toolSave').disabled");
  assert.equal(posts.filter(x=>x.p.endsWith('import/oauth')).length,0);
  await evaluate("(()=>{const dt=new DataTransfer();dt.items.add(new File([JSON.stringify({tokens:{access_token:'fixture-access',account_id:'fixture',refresh_token:'ignored'}})],'fixture.json'));byId('authFiles').files=dt.files;byId('authRotate').click();byId('toolSave').click()})()");
  await until("byId('toolStatus').textContent.includes('complete')");
  const imported = posts.find(x=>x.p.endsWith('import/oauth')).data;
  assert.equal(imported.rotate_accounts,true);
  assert.deepEqual(imported.files,[{access_token:'fixture-access',account_id:'fixture'}]);
  await evaluate("closeTool();byId('guideNext').click()");
  await until("!byId('guideBg').open");
  assert.equal(state.settings.hide_mascot,true);
  await send('Page.reload'); await until("typeof S !== 'undefined' && S.local_url && S.onboarding_seen");
  assert.equal(await evaluate("mascotHidden() && !byId('guideBg').open && Look.state.radius === 7"),true);
  assert.equal(images.length,0);
  await evaluate("editSelected()");
  assert.equal(await evaluate("byId('fProtocol').value"),'gemini');
  await evaluate("byId('fUserAgent').value='fixture-harness/2';saveProvider()");
  assert.equal(posts.find(x=>x.p === '/_api/provider').data.user_agent,'fixture-harness/2');
  await evaluate("Batch.enter();Batch.pickListed()");
  assert.deepEqual(await evaluate("Batch.ids()"), ['mock']);
  await evaluate("Batch.leave();openDrawer();applyProviderPreset('sub2api')");
  assert.equal(await evaluate("byId('fUrl').value"),'http://127.0.0.1:8080/v1');
  await evaluate("closeDrawer();selectedPid='mock';selectedModel='local-model';editModelAgents()");
  await until("byId('modelAgentsBg').classList.contains('open')");
  await evaluate("byId('modelAgentsText').value='test note';saveModelAgents(false)");
  assert.deepEqual(posts.find(x => x.p.endsWith('/agents-md')).data, {model:'local-model',text:'test note'});
  assert.deepEqual(problems,[]);
  console.log('PASS: neutral first paint, opt-in CC migration and session import, no refresh tokens, persisted preferences, protocol and UA editing.');
} finally {
  ws?.close(); browser.kill(); await Promise.race([stopped,sleep(2000)]);
  server.closeAllConnections(); server.close();
  if (path.dirname(profile) === path.dirname(prefix) && profile.startsWith(prefix))
    await fs.rm(profile,{recursive:true,force:true,maxRetries:4,retryDelay:150});
}
