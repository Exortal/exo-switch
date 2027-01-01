// Node 22+ and a Chromium binary (set CHROME_BIN if it is not on PATH).
// Runs the real dashboard against a loopback fixture, never the user's Exo backend.
import assert from 'node:assert/strict';
import http from 'node:http';
import path from 'node:path';
import fs from 'node:fs/promises';
import { withBrowser } from './smoke-browser.mjs';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const state = {version:'test', enabled:true, onboarding_seen:false, default_provider:'mock',
  providers:[{id:'mock', name:'Fixture', base_url:'https://fixture.invalid/v1beta', route:'/p/mock/v1',
    key_count:1, protocol:'gemini', stealth_mode:true, probe:{models:['local-model'], model_results:{}}}],
  settings:{hide_mascot:false, show_balances:true, history_sources:[], failover_queue:[], blocked_models:[], auto_check:{}, dubias:{enabled:false,hours:24,on_switch:true,watch:[]}},
  activity:[], model_usage:[], breakers:[], total_requests:0, total_input_tokens:0, total_output_tokens:0};
let balanceReads = 0, balances = {mock:{ok:true, status:'ok', display:'$12.40', detail:'', low:false, checked_at:1800000000, plan:null, amounts:[{left:12.4, total:20, currency:'USD'}], windows:[]}};
let refuse = '', skillCalls = 2, hold = null, brokenSkills = false, skillTime = 0, refuseSettings = '', holdSettings = null;
const extra = {id:'other', name:'<b>Second</b>', base_url:'https://api.openai.com/v1', route:'/p/other/v1', key_count:1, protocol:'openai', probe:{models:['local-model','x"<i>'], model_results:{}}};
const posts = [], images = [];
const server = http.createServer(async (req, res) => {
  const url = new URL(req.url, 'http://localhost'), p = url.pathname;
  const json = obj => { res.writeHead(200, {'Content-Type':'application/json'}); res.end(JSON.stringify(obj)); };
  try {
    if (p.startsWith('/_api/')) {
      if (req.headers['x-exo-session'] !== 'a'.repeat(64)) { res.writeHead(401); return res.end('{}'); }
      if (p === '/_api/events') { res.writeHead(200, {'Content-Type':'text/event-stream'}); res.write(': fixture\n\n'); return; }
      if (p === '/_api/state') return json(state);
      if (p === '/_api/balances') { balanceReads++; return json({ok:true, checking:false, items:balances}); }
      if (p === '/_api/balance/mock') return json({ok:true, status:'ok', display:'4% left', detail:'', low:true, checked_at:1800000000, plan:'<i>Pro</i>', amounts:[], windows:[{name:'5 hours', left:4, resets_at:Math.floor(Date.now()/1000)+5400}, {name:'<b>Week</b>', left:60, resets_at:null}]});
      if (p === '/_api/app-settings') return json({apps:[{id:'opencode', name:'OpenCode', connected:true, steps:2, last:null, problem:null, models:['exo/mock@low/local-model']}]});
      if (p === '/_api/dubias/launchers') return json({ok:true,items:[{execution:'curl',available:true,version:'fixture curl'},{execution:'claude',available:false,version:''}]});
      if (p === '/_api/dubias') return json({engine:{state:'ready',count:2,models:[],built_at:'2026-12-01'}, run:null, ask:null, queue:[], history:[], in_use:null});
      if (p === '/_api/notices') return json({notices:[]});
      if (p === '/_api/cc-switch/status') return json({ok:true, found:true, readable:true, provider_count:2});
      if (p === '/_api/provider/mock') return json({...state.providers[0], keys:[]});
      if (p === '/_api/cache/status') return json({ok:true, entries:2, bytes:1048576, hits:3, misses:1, writes:2, ttl_seconds:3600, max_entries:200});
      if (p === '/_api/plugins') return json({ok:true, enabled:true, dir:'fixture/plugins', errors:[], plugins:[{
        slug:'demo-router-telemetry', name:'Demo Router', version:'1.0.0', description:'Fixture router plugin',
        capabilities:['provider.route','provider.observe','actions'], disabled:false, has_command:true,
        actions:[{id:'report', name:'Report', description:'Fixture report', scope:'app'}]}]});
      if (req.method === 'POST') {
        let raw = ''; for await (const chunk of req) raw += chunk;
        const data = raw ? JSON.parse(raw) : null;
        posts.push({p, data});
        if (p === '/_api/shared/list') return json({ok:true, apps:[{id:'codex',name:'Codex',installed:true},{id:'claude',name:'Claude Code',installed:true},{id:'gemini',name:'Gemini CLI',installed:false}], servers:{servers:[{name:'docs',spec:{type:'http',url:'https://docs.test'},apps:['codex'],states:{codex:'on',claude:'off'}},{name:'files',spec:{type:'http',url:'https://files.test'},apps:[],states:{codex:'own',claude:'off'}}],waiting:0}, instructions:{instructions:[],states:{},waiting:[]}, undo:null});
        if (p === '/_api/app-plugins/list') return json({ok:true, apps:[]});
        if (p === '/_api/skill-finder/list') {
          if (data.do === 'sources') return json({ok:true, sources:['user/broken', 'user/good']});
          if (data.source === 'user/broken') return json({ok:false, message:'Repository unavailable'});
          return json({ok:true, sources:[{id:data.source, count:1}], skills:[{name:'example', about:'Works', source:data.source, page:'https://github.com/user/good'}]});
        }
        if (p === '/_api/shared/scan') return json({ok:true, problems:['Exo can\'t read x.'], plugins:[{app:'claude',name:'tools@m'}],
          servers:[{id:'Cursor|web',name:'web',place:'Cursor',about:'npx',listed:false,problem:null},{id:'VS Code|asks',name:'asks',place:'VS Code',about:'x',listed:false,problem:'Only works there'}],
          skills:[{id:'C:\\a\\new',name:'<b>new',place:'Project shop',about:'<img src=x onerror=window.bad=1>',listed:false},{id:'C:\\a\\old',name:'old',place:'CC Switch',about:'',listed:true}]});
        if (p === '/_api/shared/skills') return json({ok:true, skills:[{name:'alpha',about:'First',shared:true,states:{codex:'on',claude:'off'}},{name:'beta',about:'Second',shared:false,states:{claude:'own'}}]});
        if (p === '/_api/chats/skills' && brokenSkills) { res.writeHead(400, {'Content-Type':'application/json'}); return res.end('{"ok":false,"message":"No list now"}'); }
        if (p === '/_api/chats/skills') return json({ok:true, reading:false, used:[{name:'beta',app:'claude',calls:skillCalls,tokens:1500*skillCalls,last:skillTime||Date.now()/1000},{name:'tools:extra',app:'codex',calls:1,tokens:90,last:1796000000}], sent:[{app:'claude',skills:746,tokens:7363}]});
        if (p === '/_api/chats/list') return json({ok:true, chats:[{key:7,app:'codex',app_name:'Codex',title:'Fix <b>it</b>',folder:'/work',active:1796000000,started:1796000000,hits:0,snippets:[]}], total:1, page:1, pages:1, apps:[['codex',1]], folders:[['/work',1]], names:[['codex','Codex']], reading:null, problem:null, terminal:false});
        if (p === '/_api/chats/read') return json({ok:true, chat:{key:7,app:'codex',app_name:'Codex',title:'Fix <b>it</b>',folder:'/work',started:1796000000,active:1796000000}, from:0, total:3, messages:[{kind:'user',at:0,text:'<img src=x onerror=1> **now**'},{kind:'tool',at:0,tool:'Bash',text:'ls'},{kind:'assistant',at:0,text:'Run `a`:\n```js\nlet x = "<i>";\n```\nDone'}]});
        if (p === '/_api/chats/save') return json({ok:true, name:'2026-12-01 Fix it.md', text:'# Fix it'});
        if (p === '/_api/shared/rules') return json({ok:true, apps:{opencode:{ecc:true, ecc_rules:12, instructions:true, skills:3, agents:0, servers:0, hooks:0}, pi:{problem:'Bad file'}}});
        if (hold && p.startsWith('/_api/app-settings/')) { hold(() => json({ok:true, message:'Saved late'})); return; }
        if (refuse && p.startsWith('/_api/app-settings/')) return json({ok:false, message:refuse});
        if (p === '/_api/onboarding/seen') { state.onboarding_seen = true; state.settings.hide_mascot = data.hide_mascot; }
        if (p === '/_api/import') return json({ok:true, imported:1, skipped:1, revision:42, changes:{added:0, updated:1, removed:1, redirected:1, settings:['auto_failover'], provider_fields:['base_url']}});
        if (p === '/_api/import/router') return json({ok:true, imported:1, keys:1, skipped:0, unmatched:0});
        if (p === '/_api/settings' && holdSettings) await new Promise(resolve => holdSettings(resolve));
        if (p === '/_api/settings' && refuseSettings) return json({ok:false, message:refuseSettings});
        if (p === '/_api/dubias/ask') { const side = (t) => ({id:5,kind:'ask',pid:t.pid,provider:t.pid,model:t.model,output:'',thinking:'',verdict:''}); return json({ok:true, record:{...side(data),prompt:data.prompt,rivals:data.against.map(side)}}); }
        if (p === '/_api/settings') Object.assign(state.settings, data);
        if (p === '/_api/plugins/action') return json({ok:true, message:'Fixture action ran', providers:['mock']});
        if (p === '/_api/plugins/toggle') return json({ok:true, slug:data.slug, enabled:data.enabled});
        if (p === '/_api/cache/clear') return json({ok:true, removed:3});
        return json({ok:true, id:'mock', message:'Fixture import complete.'});
      }
      if (p === '/_api/load') return json({ok:true, active:0, waiting:0, requests_per_minute:0, tokens_per_minute:0, failed_per_minute:0, peak_tokens_per_minute:0, percent_of_peak:0, history:[], clients:[]});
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
await withBrowser(async ({ send, evaluate, inPage, until, problems }) => {
  await send('Page.navigate',{url:state.local_url+'/#exo='+'a'.repeat(64)});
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
  await evaluate(`(async () => {
    const input = byId('importFileInput');
    byId('restoreMode').value = 'replace';
    const original = window.confirm;
    for (const apply of [false, true]) {
      const dt = new DataTransfer();
      dt.items.add(new File(['{"providers":{}}'], 'backup.json'));
      input.files = dt.files;
      let review = '';
      window.confirm = text => { review = text; return apply; };
      await importConfigFile(input);
      if (!['Replace providers', '1 removed', '1 skipped', 'auto failover', 'base url'].every(field => review.includes(field))) throw Error('Missing backup preview');
    }
    window.confirm = original;
    if (byId('ccUsage').checked) throw Error('CC history must be opt-in');
    await importCcSwitchDb();
  })()`);
  await evaluate("S.turns_folded=70; S.text_truncations=4; S.omitted_attachments=2; SettingsPage.folded()");
  assert.match(await evaluate("byId('sfStatsBadge').textContent"), /70 steps summarized, 4 text cuts, 2 attachments omitted/);
  const restores = posts.filter(x => x.p === '/_api/import').map(x => x.data);
  assert.deepEqual(restores.map(x => !!x.preview), [true,true,false]);
  assert.ok(restores.every(x => !x.merge));
  assert.equal(restores.at(-1).revision, 42);
  assert.equal(posts.filter(x => x.p.endsWith('import-db')).at(-1).data.import_usage, false);
  // Wiring: a model is given to an app with a thinking level, and only Save sends it.
  await until("AppSettings.apps.length && document.querySelectorAll('.app-row').length === 20");
  await until("document.querySelectorAll('#boardWires .wire.lit').length === 3");
  await until("document.querySelector('.brief[data-rules=opencode] .ecc')");
  await evaluate("document.querySelector('.app-row[data-app=opencode]').click()");
  assert.deepEqual(await evaluate("[Board.ids(), document.querySelector('.mchip.ticked select').value, document.querySelector('#boardBar [data-do=save]').disabled]"), [['exo/mock@low/local-model'],'low',true]);
  const saves = () => posts.filter(x => x.p === '/_api/app-settings/opencode/models');
  await evaluate("{const s=document.querySelector('.mchip.ticked select');s.value='max';s.dispatchEvent(new Event('change',{bubbles:true}))}");
  await until("document.querySelectorAll('#boardWires .wire.draft').length === 3");
  assert.deepEqual(await evaluate("[...document.querySelectorAll('.rule-card .rule')].map(r=>r.innerText.replace(/\\s+/g,' '))"), ['ECC 12 rules','Instructions Your own text','Skills 3','Model lock On']);
  assert.deepEqual(await evaluate("[Rules.why('pi'),Rules.why('agy')]"), ['Bad file',"Exo can't read this app's own rules."]);
  assert.equal(saves().length,0);
  assert.deepEqual(await inPage(async () => {
    const saved = window.confirm;
    let asked = 0;
    window.confirm = () => { asked++; return false; };
    for (const action of ['undo', 'remove']) await Board.act(document.querySelector('[data-do="' + action + '"]'));
    window.confirm = saved;
    return [Board.dirty, asked, Board.id('mock', 'exo/other@high/provider/model')];
  }), [true, 2, 'exo/other/provider/model']);
  assert.ok(!posts.some((x) => /app-settings.*(undo|remove)/.test(x.p)));
  refuse = 'The fixture says no.';
  await evaluate("Board.save()");
  assert.equal(await evaluate("Board.dirty && document.querySelector('.board-problem').textContent"),'The fixture says no.');
  refuse = '';
  await evaluate("document.querySelector('#boardBar [data-do=save]').click()");
  await until("!Board.saving && !Board.error");
  assert.deepEqual(saves().at(-1).data, ['exo/mock@max/local-model']);
  await evaluate("Board.load();document.querySelector('.mchip.ticked').click()");
  assert.match(await evaluate("document.querySelector('.board-problem').textContent"),/at least one model/);
  await evaluate("document.querySelector('#boardBar [data-do=cancel]').click()");
  // Leaving while a save is on its way must not mark the next app as saved.
  let release; hold = go => { release = go; };
  await evaluate("window.confirm=()=>true;document.querySelector('.mchip.ticked').click();document.querySelector('.mchip').click();Board.picked.set('exo/mock/other','');Board.save();Board.open('codex');Board.picked.set('exo/mock/new','');window.kept=Board.saved.join();1");
  while (!release) await new Promise(r => setTimeout(r, 20));
  await evaluate("Board.save(); Board.act({dataset:{do:'undo'}}); 1");
  assert.equal(await evaluate("Board.app === 'codex' && Board.saving"), true);
  assert.ok(!posts.some(x => x.p.includes('/app-settings/codex/')));
  hold = null; release();
  await until("!Board.saving");
  assert.deepEqual(await evaluate("[Board.app, Board.saved.join()===window.kept, Board.dirty]"), ['codex', true, true]);
  await evaluate("Board.close()");
  assert.equal(await evaluate("byId('boardHead').hidden && !document.querySelector('.inspector.wiring')"),true);
  // Why something can't be used is said where it is.
  assert.deepEqual(await evaluate("(()=>{const p=S.providers[0],r=p.probe.model_results;p.probe.model_results={'local-model':{state:'fail',tag:'401',detail:'Bad key'}};renderModels();const a=document.querySelector('.mwhy').textContent;p.probe.model_results=r;p.key_count=0;const b=[Board.why('mock','local-model'),AppRail.fault('opencode'),Board.why('gone','m')];p.key_count=1;renderModels();return [a,...b]})()"),
    ['Bad key','Fixture has no API key.','Fixture has no API key.','Its provider was removed.']);
  // Capability and credential counts are distinct. Sessions stay on their own apps.
  assert.deepEqual(await evaluate(`(() => {
    const local = {key_count:0,keyless_local:true}, claude={name:'Claude',session_only:true,key_count:1,session_service:'anthropic'};
    const codex = {...claude,session_service:'codex'};
    return [providerReady(local), wiringProblem(local,'codex'), !!wiringProblem(local,'codex',false),
      wiringProblem(claude,'claude'), !!wiringProblem(claude,'codex'), !!wiringProblem(codex,'claude'),
      wiringProblem(codex,'codex'), !!wiringProblem(codex,'codex',false), Board.none(claude).includes('Anthropic OAuth'),
      AppRail.mark('unknown-app').includes('<svg')];
  })()`), [true,'',true,'',true,true,'',true,true,true]);
  // Tools: one click for a cell, a whole line or a whole column. The app's own things stay.
  await evaluate("switchView('tools')");
  await until("document.querySelectorAll('.mx tbody tr').length === 2");
  const switched = () => posts.filter(x => x.p === '/_api/shared/change').at(-1)?.data;
  assert.equal(await evaluate("document.querySelectorAll('.mx-app').length"),2);
  assert.equal(await evaluate("document.querySelector('[data-row=\"1\"][data-app=codex]').disabled"),true);
  for (const [click, on, pairs] of [
    ["document.querySelector('[data-row=\"0\"][data-app=codex]').click()", false, [['docs','codex']]],
    ["document.querySelector('[data-act=everywhere][data-row=\"0\"]').click()", true, [['docs','claude']]],
    ["document.querySelector('.mx-app[data-app=claude]').click();document.querySelector('#tlMenu [data-on=\"1\"]').click()", true, [['docs','claude'],['files','claude']]],
  ]) {
    await evaluate(click);
    await until("!Tools.busy");
    assert.deepEqual(switched(), {do:'switch', what:'servers', pairs, on});
  }
  // Skills: what was called, what it cost, and a new call that shows up by itself.
  await evaluate("SkillUse.EVERY = 300;document.querySelector('.shr-nav [data-part=skills]').click()");
  await until("document.querySelectorAll('.mx tbody tr').length === 3 && document.querySelector('#suFacts li')");
  const facts = () => evaluate("[...document.querySelectorAll('.mx tbody tr')].map(r=>[r.querySelector('strong').textContent,...[...r.querySelectorAll('.mx-fact')].map(f=>f.innerText.replace(/\\s+/g,' '))].join('|'))");
  assert.deepEqual(await facts(), ['alpha|Never|0','beta|2 times just now|3.0k 1.5k each','tools:extra|1 time '+await evaluate("Context.ago(1796000000)")+'|90']);
  assert.match(await evaluate("byId('suFacts').innerText.replace(/\\s+/g,' ')"),/Skill calls 3 .*7\.4k tokens ?746 skills/);
  skillCalls = 3;
  await until("document.querySelector('.mx').innerText.includes('3 times')");
  await evaluate("byId('tlSort').value='calls';byId('tlSort').dispatchEvent(new Event('change',{bubbles:true}))");
  assert.match((await facts())[0],/^beta/);
  await evaluate("byId('tlOnly').value='never';byId('tlOnly').dispatchEvent(new Event('change',{bubbles:true}))");
  assert.deepEqual((await facts()).map(f => f.split('|')[0]), ['alpha']);
  // Times go on by themselves, and a problem goes away when it is over.
  await evaluate("byId('tlOnly').value='';byId('tlOnly').dispatchEvent(new Event('change',{bubbles:true}));document.querySelector('.mx-app').focus()");
  skillTime = Date.now() / 1000 - 7200;
  await until("!document.querySelector('.sku-now') && document.querySelector('.mx').innerText.includes('2 h ago')");
  assert.equal(await evaluate("document.activeElement.className"), 'mx-app');
  brokenSkills = true;
  await until("byId('tlProblem').textContent === 'No list now'");
  brokenSkills = false;
  await until("byId('tlProblem').textContent === ''");
  // Nothing of the old part can be clicked while the next one loads.
  assert.equal(await evaluate("document.querySelector('.shr-nav [data-part=servers]').click();document.querySelectorAll('#tlBody button, #tlActs button').length"), 0);
  await until("document.querySelector('.mx')");
  // What is on this computer already: only what can be added can be ticked.
  await evaluate("document.querySelector('.shr-nav [data-part=scan]').click()");
  await until("document.querySelectorAll('.ts-row').length === 3");
  assert.deepEqual(await evaluate("[document.querySelector('#tlBody b,#tlBody img'),!!window.bad,document.querySelector('[data-act=add]').disabled,document.querySelectorAll('.ts-row input:disabled').length]"),[null,false,true,1]);
  await evaluate("byId('tsAll').value='1';byId('tsAll').dispatchEvent(new Event('change'))");
  assert.equal(await evaluate("document.querySelectorAll('.ts-row').length"),4);
  await evaluate("byId('tsFrom').value='Cursor';byId('tsFrom').dispatchEvent(new Event('change'))");
  assert.equal(await evaluate("document.querySelectorAll('.ts-row').length"),1);
  await evaluate("byId('tsFrom').value='';byId('tsFrom').dispatchEvent(new Event('change'));document.querySelector('.ts-row input:not(:disabled)').click()");
  assert.equal(await evaluate("document.querySelector('[data-act=add]').innerText"),'Add 1 to Exo');
  await evaluate("document.querySelector('[data-act=pickAll]').click()");
  await evaluate("document.querySelector('[data-act=add]').click()");
  await until("!Tools.busy && !ToolScan.busy && ToolScan.picked.size === 0");
  assert.deepEqual(switched(), {do:'add_found', skills:['C:\\a\\new'], servers:['Cursor|web']});
  await evaluate("document.querySelector('.ts-link').click()");
  assert.equal(await evaluate("Tools.part"),'plugins');
  await until("byId('tlBody').textContent.includes('No supported apps')");
  assert.equal(await evaluate("AppPlugins.installed({id: 'missing'}) == null"), true);
  await evaluate("document.querySelector('.shr-nav [data-part=find]').click()");
  await until("Finder.all?.sources.length === 2 && Finder.all.sources.every(s => !s.waiting)");
  assert.match(await evaluate("byId('tlBody').textContent"), /Repository unavailable/);
  assert.equal(await evaluate("byId('tlBody').querySelector('a').hostname"), 'github.com');
  assert.deepEqual(await inPage(() => {
    const invalid = ['javascript:void(0)', '/relative', 'data:text/plain,no', 'https://skills.sh@invalid.test',
      'https://user@github.com/example', 'https://github.com.invalid.test', 'http://skills.sh/a', 'https://github.com:9090/a'];
    const valid = ['https://skills.sh/user/name/id', 'https://github.com/owner/name/tree/dev/path%20here'];
    return [invalid.every((page) => !Finder.review(page)), valid.every((page) => Finder.review(page).includes('noopener noreferrer')),
      Tools.parsePaste(JSON.stringify({command:['server', 'a'], args:'--port 3000'}))[1].args];
  }), [true, true, ['a', '--port 3000']]);
  await evaluate("document.querySelector('.shr-nav [data-part=servers]').click()");
  await until("Tools.part === 'servers' && document.querySelector('.mx')");
  // Two thousand skills with odd names.
  assert.deepEqual(await evaluate("(()=>{const old=[Tools.part,Tools.skills];Tools.part='skills';Tools.skills=Array.from({length:2000},(_,i)=>({name:'<b>'+i+'\"\\'',about:'<img src=x onerror=window.bad=1>',shared:true,states:{codex:'on'}}));const t=performance.now();setHtml(byId('tlActs'),'');Tools.drawSkillBar();const ms=performance.now()-t;const out=[document.querySelectorAll('.mx tbody tr').length,document.querySelectorAll('.mx b b,.mx img').length,window.bad||0,ms<1000];[Tools.part,Tools.skills]=old;setHtml(byId('tlActs'),'');Tools.draw();return out})()"), [100,0,0,true]);
  await evaluate("byId('tlSync').click()");
  await until("!Tools.busy");
  assert.deepEqual(switched(), {do:'sync'});
  assert.equal(await inPage(() => {
    const link = document.createElement('button');
    link.dataset.goRule = 'tools:texts';
    byId('ruleList').append(link);
    link.click();
    link.remove();
    return Tools.part === 'texts' && !byId('tlActs').children.length && !byId('tlBody').children.length;
  }), true, 'Rules clears old actions before the next Tools request resolves');
  // Chats: text stays text, code gets a block, and the talk can be saved without the steps.
  await evaluate("switchView('chats')");
  await until("document.querySelector('.ch-open')");
  await evaluate("document.querySelector('.ch-open').click()");
  await until("document.querySelectorAll('.ch-msg').length === 2");
  assert.deepEqual(await evaluate("[document.querySelectorAll('.ch-msg img, .ch-row strong b, .ch-code i').length, document.querySelector('.ch-code pre').textContent, document.querySelector('.ch-msg.user b').textContent, document.querySelectorAll('.ch-steps').length]"), [0,'let x = "<i>";','now',1]);
  await evaluate("document.querySelector('[data-view=talk]').click();HTMLAnchorElement.prototype.click=function(){window.savedAs=this.download};document.querySelector('.ch-tools [data-kind=md]').click()");
  await until("window.savedAs === '2026-12-01 Fix it.md'");
  assert.equal(await evaluate("document.querySelectorAll('.ch-steps').length"),0);
  assert.deepEqual(posts.find(x => x.p === '/_api/chats/save').data, {key:7, steps:false, json:false});
  assert.deepEqual(await inPage(() => {
    const copy = Chats.put, msg = Chats.chat.messages[0];
    let copied = false;
    Chats.put = () => { copied = true; };
    msg.cut = true;
    Chats.copyOne({dataset:{at:0}});
    msg.cut = false;
    Chats.put = copy;
    const div = document.createElement('div');
    div.innerHTML = Chats.rich('```js\r\n<tag>\r\n```\r\n\n```unfinished');
    return [div.querySelector('pre').textContent, !div.querySelector('tag'), div.textContent.includes('unfinished'), copied];
  }), ['<tag>', true, true, false]);
  assert.deepEqual(await inPage(() => {
    const providers = S.providers, sides = Contest.sides;
    Contest.sides = [];
    const one = Contest.next();
    S.providers = [];
    const none = Contest.next();
    S.providers = providers;
    Contest.sides = sides;
    return [one.pid, none];
  }), ['mock', null]);
  // Dubias: how many prompts, and several providers with one prompt.
  state.providers.push(extra);
  await evaluate("fetchState()");
  await evaluate("switchView('dubias')");
  await until("document.querySelectorAll('#dbPace [aria-pressed=true]').length === 2 && document.querySelector('#dbSides li')");
  const last = (p) => posts.filter(x => x.p === p).at(-1).data;
  // A click returns before its request gets here.
  const sent = async (p, n) => { for (let i = 0; i < 100 && posts.filter(x => x.p === p).length < n; i++) await new Promise(r => setTimeout(r, 50)); return last(p); };
  const AuditDefaults = {wrapper:0,behavior:0,safety:0,wrapper_expected:0,wrapper_tolerance:16,weighted:false,weights:{tools:3,tokenizer:2,classify:3,thinking:1,extended:1,knowledge:2,pelican:1,wrapper:2,behavior:1,safety:3},concurrency:0,rpm:0,threshold:90,agreement:51,extend_to:0,trigger:50,agent:'provider',execution:'direct',pelican_profile:'legacy',references:0,classify:0,knowledge:0,only:false,tools:0,tokenizer:0,thinking:0,extended:0,pelican:0};
  const setAudit = (form, key, value) => evaluate("(()=>{const el=byId('"+form+"');el.open=true;const f=el.querySelector('[data-field="+key+"]');if(f.type==='checkbox')f.checked="+JSON.stringify(value)+";else f.value="+JSON.stringify(value)+";f.dispatchEvent(new Event('change',{bubbles:true}))})()");
  await evaluate("document.querySelector('#dbModels button').click();byId('dbRun').click()");
  assert.deepEqual(await sent('/_api/dubias/run', 1), {targets:[{pid:'mock',model:'local-model'}],prompts:3,rounds:1,one_by_one:false});
  await evaluate("document.querySelector('#dbPace [data-rounds=\"3\"]').click();byId('dbRun').click()");
  assert.equal((await sent('/_api/dubias/run', 2)).rounds, 3);
  assert.match(await evaluate("byId('dbCost').textContent"), /^Sends 9 short prompts, about 9,000 tokens/);
  await setAudit('dbPlan','concurrency',1);
  await evaluate("document.querySelector('#dbPace [data-n=\"2\"]').click();byId('dbRun').click()");
  assert.deepEqual(await sent('/_api/dubias/run', 3), {targets:[{pid:'mock',model:'local-model'}],prompts:2,rounds:1,one_by_one:false,audit:{...AuditDefaults,concurrency:1}});
  assert.equal(await evaluate("document.querySelectorAll('#dbPace [data-rounds]:disabled').length"), 3);
  await evaluate("document.querySelector('#dbPace [data-n=\"1\"]').click()");
  assert.match(await evaluate("byId('dbCost').textContent+byId('dbPaceNote').textContent"),/1 fingerprint prompts.*no percentage/);
  assert.equal(await evaluate("Pace.of('other').prompts"),3);
  await evaluate("document.querySelector('#dbPace [data-n=\"3\"]').click()");
  for (const [key,value] of Object.entries({concurrency:4,rpm:120,rounds:2,threshold:95,agreement:75,extend_to:4,trigger:60,agent:'curl',tools:2,tokenizer:1,thinking:1,extended:1,pelican:2})) {
    await setAudit('dbPlan',key,value);
  }
  await evaluate("byId('dbRun').click()");
  const manual = await sent('/_api/dubias/run',4);
  assert.equal(manual.rounds,2);
  assert.deepEqual(manual.audit,{...AuditDefaults,concurrency:4,rpm:120,threshold:95,agreement:75,extend_to:4,trigger:60,agent:'curl',execution:'direct',pelican_profile:'legacy',references:0,classify:0,knowledge:0,only:false,tools:2,tokenizer:1,thinking:1,extended:1,pelican:2});
  assert.match(await evaluate("byId('dbCost').textContent"),/6 fingerprint prompts .*up to 12.*15 extra requests.*27 planned/);
  assert.equal(await evaluate("byId('auPlan').querySelector('[data-field=extend_to]').value"),'0');
  await setAudit('auPlan','tools',1);
  assert.equal(await evaluate("byId('auOn').disabled"),true);
  await evaluate("byId('auSave').click()");
  await until("!Audit.saving && !Audit.draft");
  const schedule = last('/_api/settings').dubias;
  assert.equal(schedule.enabled,false);
  assert.equal(schedule.audit.extend_to,0);
  assert.equal(schedule.audit.threshold,90);
  assert.equal(schedule.audit.tools,1);
  assert.equal(schedule.audit.concurrency,0);
  assert.equal(schedule.audit.rpm,0);
  assert.deepEqual(await evaluate("(()=>{Pace.all.legacy={one_by_one:true};const p=Pace.of('legacy');delete Pace.all.legacy;return [p.one_by_one,p.audit.concurrency]})()"),[false,1]);
  assert.deepEqual(await evaluate("[byId('dbPlan').querySelector('[data-field=concurrency]').value,byId('dbPlan').querySelector('[data-field=rpm]').value]"),['4','120']);
  await setAudit('dbPlan','rpm',6001);
  assert.equal(await evaluate("Pace.of(Dubias.pid).audit.rpm"),120);
  await setAudit('dbPlan','rpm',120);
  await setAudit('dbPlan','execution','claude');
  assert.deepEqual(await evaluate("['tools','tokenizer','thinking','classify'].map(k=>byId('dbPlan').querySelector('[data-field='+k+']').disabled)"),[true,true,true,true]);
  assert.equal(await evaluate("Pace.of(Dubias.pid).audit.tools"),0);
  await setAudit('dbPlan','execution','direct');
  await setAudit('dbPlan','knowledge',1);
  await setAudit('dbPlan','classify',8);
  await setAudit('dbPlan','pelican_profile','mixed');
  await setAudit('dbPlan','references',2);
  assert.match(await evaluate("byId('dbPlan').querySelector('.db-estimate').textContent"),/24 public gallery GETs/);
  await evaluate("byId('dbPlan').querySelector('[data-launchers]').click()");
  await until("byId('dbPlan').querySelector('[data-launcher-status]').textContent.includes('fixture curl')");
  assert.equal(await evaluate("Audit.normalized({audit:{references:3,pelican:0}}).references"),0);
  await setAudit('dbPlan','wrapper',1);
  await setAudit('dbPlan','wrapper_expected',40);
  await setAudit('dbPlan','behavior',1);
  await setAudit('dbPlan','safety',1);
  await setAudit('dbPlan','weighted',true);
  await setAudit('dbPlan','weight_tools',5);
  await setAudit('dbPlan','only',true);
  await evaluate("byId('dbRun').click()");
  const extraPlan = (await sent('/_api/dubias/run',5)).audit;
  assert.equal(extraPlan.extend_to,0);
  assert.deepEqual([extraPlan.wrapper,extraPlan.behavior,extraPlan.wrapper_expected,extraPlan.weighted,extraPlan.weights.tools],[1,1,40,true,5]);
  assert.equal(extraPlan.safety,1);
  assert.equal(await evaluate("byId('dbPace').hidden"),true);
  await evaluate("Dubias.onEvent('dubias_done',{id:3,kind:'verify',model:'m',provider:'mock',pid:'mock',verdict:'audit',audit:{only:true,agent:'curl'},checks:[{name:'Forced tool call',pass:1,state:'attention',note:'<b>bad</b>',reported:'<i>x</i>',requests:2,ms:5}],note:'No vote'})");
  assert.deepEqual(await evaluate("[document.querySelector('.rs strong').textContent,document.querySelectorAll('.rs-round span b,.rs-round small i,.rs-thumb').length]"),['Capability audit',0]);
  assert.deepEqual(await evaluate("(()=>{const el=document.createElement('div');el.innerHTML=Audit.report({audit:{},weighted:{observed:0.25,flagged:0,unobserved:0.75,categories:[{group:'<img src=x>',weight:3,observed:0,planned:1,flagged:0}]}});return [el.querySelectorAll('[data-weight-summary] li').length,el.querySelectorAll('img').length,el.textContent.includes('0/1 observed'),el.textContent.includes('75.0% unobserved')]})()"),[1,0,true,true]);
  assert.deepEqual(await evaluate("(()=>{const el=document.createElement('div');el.innerHTML=Audit.report({audit:{safety:1},safety_verdict:'potentially_unsafe',checks:[{name:'Emulated shell safety',state:'potentially_unsafe',pass:1,note:'Inert fixture',safety:{version:1,stage:'<img src=x>',signals:['<script>fixture</script>'],inspected_calls:1}}]});return [el.querySelector('[data-safety-verdict]')?.textContent.includes('Potentially unsafe'),el.querySelectorAll('script,img,a').length,el.textContent.includes('not proof of provider intent'),Audit.normalized({audit:{safety:1,execution:'codex'}}).safety]})()"),[true,0,true,0]);
  assert.match(await evaluate("document.querySelector('.rs-round').textContent"),/attention.*<b>bad<\/b>.*2 request/);
  assert.deepEqual(await evaluate("(()=>{const e=document.createElement('div');e.innerHTML=Audit.details({tokenizer_classification:{generated_at:'<b>x</b>',revision:'abc',bank_sha256:'def',classes:[{id:'<i>x</i>',exact:0.9,related:0.1}],samples:[{probe:'<b>p</b>',delta:7}]},knowledge:{answers:[{year:2025,category:'<b>x</b>',state:'correct',source:'javascript:alert(1)'}]},references:[{model:'<i>x</i>',source:'https://evil.test',result:'https://pelicanbenchmark.com/results/fixture',fetched:'now',similarity:0.9}]});return [e.querySelectorAll('b,i,script').length,e.querySelectorAll('a').length,e.textContent.includes('90.0% component overlap')]})()"),[0,1,true]);
  await evaluate("byId('dbPlan').querySelector('[data-reset]').click();byId('dbPlan').open=false;byId('auPlan').open=false");
  assert.equal(await evaluate("byId('dbPace').hidden"),false);
  assert.deepEqual(await evaluate("(()=>{const e=Dubias.data.engine;e.models=[{id:'gpt-6-astra'},{id:'gpt-6.2-sol'}];const names=['gpt-6.1-sol','openai/gpt-6-astra','gpt-6.2-sol','gpt-6.2-sol-mini'].map(Dubias.referenceLabel);e.models=[];return names})()"),['shared','shared','','no fingerprint']);
  await evaluate("Dubias.onEvent('dubias_done',{id:4,kind:'verify',model:'m',provider:'mock',pid:'mock',verdict:'mixed',planned_rounds:3,rounds:['real','real','fake'].map(verdict=>({verdict,top:[{name:'<b>closest</b>',p:0.99}]})),samples:Array(9).fill({reported:'<i>m</i>',protocol:'Responses',count:310,expected:312,usage:{input:32},repeated:true,foreign_fields:['usageMetadata']}),note:'Mixed evidence',data:'2026-12-22'})");
  await until("document.querySelectorAll('.rs-round').length === 3 && document.querySelector('.rs-thumb img')?.naturalWidth");
  assert.deepEqual(await evaluate("[document.querySelector('.rs strong').textContent,document.querySelectorAll('.rs-round li').length,document.querySelectorAll('.rs-round i,.rs-round summary b').length]"),['Mixed evidence',9,0]);
  assert.equal(await evaluate("document.querySelector('.rs-round-count b').textContent"),'3 / 3');
  assert.match(await evaluate("document.querySelector('.rs-round li').textContent"), /Responses · <i>m<\/i>.*Repeated sequence.*usageMetadata.*32 in/);
  await evaluate("document.querySelector('#dbModes [data-v=ask]').click();document.querySelector('[data-add]').click();document.querySelector('[data-add]').click()");
  assert.deepEqual(await evaluate("Contest.sides"),[{pid:'mock',model:'local-model'},{pid:'other',model:'local-model'},{pid:'mock',model:'local-model'}]);
  await evaluate("(()=>{const s=document.querySelector('[data-side=\"1\"][data-set=model]');s.value='x\"<i>';s.dispatchEvent(new Event('change',{bubbles:true}))})()");
  assert.deepEqual(await evaluate("[document.querySelectorAll('#dbSides b b, #dbSides i').length, document.activeElement.getAttribute('aria-label'), document.querySelector('[data-side=\"1\"] option:checked').textContent]"),[0,'Model 2','<b>Second</b> (official)']);
  await evaluate("for(let i=0;i<9;i++)document.querySelector('[data-add]').click()");
  assert.deepEqual(await evaluate("[Contest.sides.length, document.querySelector('[data-add]').disabled]"),[6,true]);
  await evaluate("byId('dbAskExecution').value='curl';byId('dbAskExecution').dispatchEvent(new Event('change'))");
  assert.equal(await evaluate("byId('dbAskAgent').disabled"),true);
  await evaluate("for(let i=0;i<3;i++)document.querySelector('[data-drop=\"3\"]').click();byId('dbPrompt').value='Draw';byId('dbSend').click()");
  await until("document.querySelectorAll('.rs-duo > div').length === 3");
  assert.equal(last('/_api/dubias/ask').execution,'curl');
  assert.deepEqual(last('/_api/dubias/ask').against,[{pid:'other',model:'x"<i>'},{pid:'mock',model:'local-model'}]);
  await evaluate("[0,1,2].forEach((side)=>Dubias.onEvent('dubias_text',{id:5,side,text:'<svg viewBox=\"0 0 9 9\"><circle r=\"'+(side+1)+'\"/></svg>',thinking:''}));Dubias.onEvent('dubias_text',{id:5,side:9,text:'late',thinking:''})");
  await until("[0,1,2].every((n)=>document.querySelector('#rsStage'+n+' iframe')?.contentDocument?.querySelector('circle')?.getAttribute('r')===String(n+1))");
  await evaluate("Dubias.onEvent('dubias_done',{...Dubias.asking,verdict:'done',ms:900,rivals:Dubias.asking.rivals.map((r,i)=>({...r,verdict:i?'done':'failed',note:i?'':'No key',ms:800}))})");
  assert.deepEqual(await evaluate("(async()=>{const size=[];for(const n of [2,3,4,5,6]){const r={...Dubias.show,id:90+n,rivals:Array(n-1).fill(Dubias.show.rivals[1])},b=await createImageBitmap((await Dubias.picture(r)).blob);size.push(b.width/2+'x'+b.height/2)}return [byId('dbList').querySelector('small').textContent.split(' · ')[0],document.querySelector('.rs-bad').textContent,Dubias.asking,size]})()"),
    ['mock vs 2 others','No key',null,['1200x930','1500x859','1200x1545','1500x1403','1500x1403']]);
  // A provider that is gone leaves the test.
  state.providers.pop();
  await evaluate("fetchState()");
  await evaluate("Dubias.paint()");
  assert.deepEqual(await evaluate("Contest.sides.map((s)=>s.pid)"),['mock','mock']);

  // Settings: every control has a name, and what Exo refuses is not shown as set.
  state.providers.push(extra);
  await evaluate("fetchState()");
  await evaluate("switchView('settings')");
  assert.deepEqual(await evaluate("[...document.querySelectorAll('#view-settings :is(button,input:not([hidden]),select,textarea)')].filter((e)=>!(e.getAttribute('aria-label')||e.textContent.trim()&&e.tagName==='BUTTON'||e.labels?.length)).map((e)=>e.outerHTML)"),[]);
  const flip = async () => {
    await evaluate("{ const b = byId('swPrivacy').parentElement; b.focus(); b.click(); }");
    await until("!byId('swPrivacy').parentElement.disabled");
    return evaluate("byId('swPrivacy').parentElement.getAttribute('aria-checked')");
  };
  refuseSettings = 'The disk is full.';
  assert.equal(await flip(),'false');
  refuseSettings = '';
  let releaseSetting;
  const settingHeld = new Promise(resolve => { holdSettings = release => { releaseSetting = release; resolve(); }; });
  const changing = flip();
  await settingHeld;
  assert.deepEqual(await evaluate("[!!S.settings.privacy_filter_enabled, byId('swPrivacy').parentElement.getAttribute('aria-checked'), byId('swPrivacy').parentElement.disabled]"), [false,'false',true]);
  const sentSettings = posts.filter(x => x.p === '/_api/settings').length;
  await evaluate("byId('swPrivacy').parentElement.click()");
  assert.equal(posts.filter(x => x.p === '/_api/settings').length, sentSettings, 'a pending switch cannot submit twice');
  holdSettings = null;
  releaseSetting();
  assert.equal(await changing,'true');
  await flip();
  assert.deepEqual(await inPage(async () => {
    const original = window.fetch;
    try {
      window.fetch = (...args) => String(args[0]).startsWith('/_api/')
        ? Promise.reject(new TypeError('Failed to fetch')) : original(...args);
      await toggleBoolSetting('privacy_filter_enabled');
      return [!!S.settings.privacy_filter_enabled, byId('swPrivacy').parentElement.getAttribute('aria-checked')];
    } finally { window.fetch = original; }
  }), [false,'false'], 'a failed save and refresh never claim protection is enabled');
  await evaluate("byId('addQueueSelect').value='other';addToFailoverQueue()");
  await evaluate("byId('addQueueSelect').value='mock';addToFailoverQueue()");
  await until("document.querySelectorAll('#failoverQueueList li').length === 2 && byId('addQueueBtn').disabled");
  await evaluate("document.querySelector('#failoverQueueList [data-move=\"1\"]').click()");
  assert.deepEqual(last('/_api/settings'),{failover_queue:['mock','other']});
  assert.deepEqual(await evaluate("[document.querySelectorAll('#failoverQueueList b b').length, document.activeElement.getAttribute('aria-label')]"),[0,'Move <b>Second</b> up']);
  await evaluate("removeQueueItem(0)"); await evaluate("removeQueueItem(0)");
  await until("byId('failoverQueueList').textContent.includes('No fixed order')");
  // Upgrade rules: a rule you are editing stays the one you edit when the others change.
  await evaluate("(async()=>{await addUpgraderPreset('gpt_mini');await addUpgraderPreset('claude_haiku');editUpgraderRule(1);await deleteUpgraderRule(0);byId('upgName').value='<b>Mine</b>';await saveUpgraderRule()})()");
  assert.deepEqual(last('/_api/settings').model_upgrade_rules.map((r) => [r.id,r.name]),[['preset-claude-haiku','<b>Mine</b>']]);
  assert.deepEqual(await evaluate("[byId('upgraderEditor').hidden, document.querySelectorAll('#upgraderRulesList b b').length, document.querySelector('[data-preset=claude_haiku]').disabled, document.querySelector('[data-preset=gpt_mini]').disabled]"),[true,0,true,false]);
  await evaluate("deleteUpgraderRule(0)");
  await until("byId('upgraderRulesList').textContent.includes('No rules yet')");
  await evaluate("applySessionPreset('windowed',45,12,80)");
  await until("document.querySelector('#sfPresets [aria-pressed=true]')?.textContent === 'Save the most room'");
  state.providers.pop();
  await evaluate("fetchState()");
  // A stale live map can outlast the provider that created a link.
  assert.equal(await inPage(() => {
    const { links, picked } = Relay;
    try {
      Relay.links = [{ pid: 'removed', model: 'm', app: 'codex' }];
      Relay.picked = 'p:removed';
      Relay.draw();
      return Relay.note().includes('removed');
    } finally { Object.assign(Relay, { links, picked }); }
  }), true);
  // After a request, only the pages that show the apps ask for them again.
  await evaluate("window.asked=0;window.realRefresh=Context.refresh;Context.refresh=()=>{asked++;Context.stale=false};switchView('settings');Context.soon()");
  await new Promise((r) => setTimeout(r, 1500));
  assert.deepEqual(await evaluate("[asked,Context.stale]"),[0,true]);
  assert.deepEqual(await evaluate("switchView('providers');[asked,Context.stale]"),[1,false]);
  await evaluate("Context.refresh=realRefresh");
  // The light round the window: off means off, and it rests when there is nothing to do.
  const setReducedMotion = (value) => send('Emulation.setEmulatedMedia', {
    features: [{ name: 'prefers-reduced-motion', value }],
  });
  await setReducedMotion('no-preference');
  await until("!calm.matches");
  await evaluate("S.activity = [{id: 6, status: 0}]");
  const light = () => evaluate("(()=>{WinFrame.show();const b=byId('winFrame').classList;return [b.contains('busy'),b.contains('drawn'),!!EdgeLight.raf]})()");
  await evaluate("switchView('settings');document.querySelector('#view-settings [data-edge=off]').click()");
  assert.equal((await light())[0],false);
  await until("!EdgeLight.running");
  assert.deepEqual(await evaluate("[...document.querySelectorAll('[data-edge][aria-pressed=true]')].map((b)=>b.dataset.edge)"),['off','off']);
  await evaluate("document.querySelector('#view-settings [data-edge=ring]').click()");
  assert.deepEqual(await light(),[true,false,false]);
  // Allow software WebGL for this check. Count only callbacks owned by EdgeLight.
  const frames = await inPage(() => {
    window.realContext = HTMLCanvasElement.prototype.getContext;
    HTMLCanvasElement.prototype.getContext = function(kind, options) {
      return realContext.call(this, kind, { ...options, failIfMajorPerformanceCaveat: false });
    };
    const request = window.requestAnimationFrame;
    let frames = 0;
    window.requestAnimationFrame = (callback) => {
      if (callback === EdgeLight.tick) frames++;
      return request(callback);
    };
    try {
      EdgeLight.stop();
      EdgeLight.failed = false;
      document.querySelector('#view-settings [data-edge=frame]').click();
      return frames;
    } finally { window.requestAnimationFrame = request; }
  });
  const [busy, drawn, moving] = await light();
  assert.deepEqual([busy, moving, frames], [true, drawn, Number(drawn)]);
  if (drawn) {
    assert.equal(await evaluate("EdgeLight.gl.getError()"),0);
    await setReducedMotion('reduce');
    await until("calm.matches && !EdgeLight.raf");
    assert.deepEqual(await light(), [true, true, false]);
    await setReducedMotion('no-preference');
    await until("!calm.matches");
    assert.deepEqual(await light(), [true, true, true]);
    await evaluate("EdgeLight.pulse();innerWidth;dispatchEvent(new Event('resize'));Look.set('motion',false)");
    await until("!EdgeLight.raf");
    await evaluate("Look.set('motion',true)");
    assert.equal((await light())[2],true);
  } else {
    assert.equal(await evaluate("EdgeLight.failed"),true);
  }
  await evaluate("WinFrame.until=0;S.activity=[];Relay.flows.clear();WinFrame.show()");
  await until("!EdgeLight.running && !byId('winFrame').classList.contains('busy')");
  assert.deepEqual(await evaluate("[WinFrame.fade, WinFrame.wake]"), [0, 0], 'no recurring timers while idle');
  await evaluate("HTMLCanvasElement.prototype.getContext=realContext;Look.set('edge','ring');WinFrame.until=0;WinFrame.show()");
  console.log('Edge light drawn here: ' + drawn);
  // The routing map: what is set up, a request on its way, and following one model.
  await evaluate("switchView('traffic')");
  await until("document.querySelectorAll('#relay .node').length === 3 && Object.keys(Relay.wires).length === 2");
  await evaluate("S.activity.unshift({id:7,client:'opencode',pid:'mock',selected_model:'local-model',status:0});Relay.onFlow({id:7,phase:'out',client:'opencode',pid:'mock',tokens:9,rate:30})");
  await until("document.querySelectorAll('#relay .node.busy').length === 3");
  assert.equal(await evaluate("Relay.find('m:mock/local-model').querySelector('small').textContent"),'30 tok/s');
  await evaluate("S.activity[0].status=200;Relay.flows.clear();Relay.find('m:mock/local-model').click()");
  assert.match(await evaluate("byId('relayNote').textContent"),/local-model from Fixture is used by OpenCode \(Low thinking\)\. 1 recent request/);
  await evaluate("S.activity.unshift({id:8,client:'pi',pid:'mock',selected_model:'x'.repeat(9),status:200},...Array.from({length:9},(_,i)=>({id:20+i,client:'pi',pid:'mock',selected_model:'m'+i,status:200})));Relay.layout()");
  assert.equal(await evaluate("document.querySelectorAll('#relayModels .node').length"),7);
  await evaluate("Relay.find('m:mock/+').click()");
  assert.equal(await evaluate("document.querySelectorAll('#relayModels .node').length"),11);
  await evaluate("S.activity.length=0;document.querySelector('#lookCorners [data-v=\"0\"]').click()");
  await until(`['.nav-tab', '#view-traffic .card'].every(selector =>
    getComputedStyle(document.querySelector(selector)).borderRadius === '0px')`);
  await evaluate("document.querySelector('#lookCorners [data-v=\"18\"]').click();switchView('providers')");
  await evaluate("editSelected()");
  assert.equal(await evaluate("byId('fProtocol').value"),'gemini');
  await evaluate("byId('fUserAgent').value='fixture-harness/2';saveProvider()");
  assert.equal(posts.find(x=>x.p === '/_api/provider').data.user_agent,'fixture-harness/2');
  await evaluate("Batch.enter();Batch.pickListed()");
  assert.deepEqual(await evaluate("Batch.ids()"), ['mock']);
  await evaluate("(async()=>{Batch.leave();openDrawer();await Presets.open();[...document.querySelectorAll('#presetList button')].find(b=>b.textContent==='Local sub2api').click()})()");
  assert.equal(await evaluate("byId('fUrl').value"),'http://127.0.0.1:8080/v1');
  assert.deepEqual(await evaluate(`(() => {
    KeyList.load(['synthetic-key']);
    Presets.apply(Presets.all.find(p=>p.id==='ollama'));
    const key = byId('fKeys').value;
    Presets.apply(Presets.all.find(p=>p.id==='gemini'));
    return [key,byId('fUrl').value,byId('fProtocol').value];
  })()`), ['', 'https://generativelanguage.googleapis.com/v1beta','gemini']);
  await evaluate("[...document.querySelectorAll('#presetList button')].find(b=>b.textContent==='Local web2api').click()");
  assert.equal(await evaluate("byId('fUrl').value"),'http://127.0.0.1:8081/v1');
  assert.equal(await evaluate("byId('fProtocol').value"),'chat_completions');
  await evaluate(`(async () => {
    byId('setDecacherMode').value = 'aggressive';
    byId('setCacheDir').value = 'custom-cache';
    byId('setCacheTtl').value = '120';
    byId('setCacheMax').value = '50';
    await saveSettings();
    await refreshCacheStatus();
  })()`);
  const settingsPost = posts.filter(x => x.p === '/_api/settings').at(-1).data;
  assert.equal(settingsPost.decacher_mode,'aggressive');
  assert.equal(settingsPost.external_cache_dir,'custom-cache');
  assert.equal(settingsPost.external_cache_ttl_seconds,120);
  assert.equal(settingsPost.external_cache_max_entries,50);
  assert.ok((await evaluate("byId('cacheStatus').textContent")).includes('2 entries'));
  await evaluate("window.confirm = () => true; clearExternalCache()");
  assert.ok(posts.some(x => x.p === '/_api/cache/clear'));
  await evaluate("openTool('plugins')");
  await until("byId('pluginList').textContent.includes('Demo Router')");
  await evaluate("document.querySelector('#pluginList button').click()");
  await until("byId('pluginResult').textContent.includes('Fixture action ran')");
  assert.ok(posts.some(x => x.p === '/_api/plugins/action' && x.data.action === 'report'));
  await evaluate("closeTool();closeDrawer();selectedPid='mock';selectedModel='local-model';editModelAgents()");
  await send('Emulation.setDeviceMetricsOverride', { width:800, height:780, deviceScaleFactor:1, mobile:false });
  const controls = await inPage(() => {
    document.documentElement.classList.add('framed');
    const buttons = [...document.querySelectorAll('.win button')].map(button => {
      const rect = button.getBoundingClientRect();
      return { width:rect.width, height:rect.height, right:rect.right };
    });
    document.documentElement.classList.remove('framed');
    return buttons;
  });
  assert.equal(controls.length,3);
  assert.ok(controls.every(button => button.width >= 42 && button.height >= 40 && button.right <= 800), JSON.stringify(controls));
  await send('Emulation.clearDeviceMetricsOverride');
  await until("byId('modelAgentsBg').classList.contains('open')");
  await evaluate("byId('modelAgentsText').value='test note';saveModelAgents(false)");
  assert.deepEqual(posts.find(x => x.p.endsWith('/agents-md')).data, {model:'local-model',text:'test note'});
  assert.deepEqual(problems,[]);
  // What is left at a provider: in the list, on its page, and after pressing the button.
  await evaluate("switchView('providers');selectedPid='mock';Balance.load(true)");
  await until("document.querySelector('.prow[data-pid=mock] .bal')?.textContent === '$12.40' && byId('detBalance').textContent.includes('of $20.00')");
  const reads = balanceReads;
  await evaluate("for (let i = 0; i < 20; i++) renderActiveView()");
  assert.equal(balanceReads, reads, 'drawing the page again must not ask again');
  await evaluate("byId('btnBalance').click()");
  await until("document.querySelector('.prow[data-pid=mock] .bal.low')?.textContent === '4% left'");
  const left = await evaluate("({text:byId('detBalance').innerText, parts:document.querySelectorAll('.left-part').length, low:document.querySelectorAll('.left-part.low').length, tags:document.querySelectorAll('#detBalance i:not(.left-bar i), #detBalance b b').length})");
  assert.ok(/Starts again in 1 h (29|30) min/.test(left.text) && left.text.includes('<b>Week</b>') && left.text.includes('No reset time given') && left.text.includes('Plan: <i>Pro</i>'), left.text);
  assert.deepEqual([left.parts, left.low, left.tags], [2, 1, 0]);
  balances = {mock:{ok:true, display:'Plan', checked_at:1, windows:[{name:'bad',left:-5},{name:'over',left:200},null]}};
  await evaluate("Balance.load(true)");
  assert.deepEqual(await evaluate("[...document.querySelectorAll('.left-bar i')].map(e=>e.style.width)"), ['0%', '100%']);
  assert.deepEqual(await inPage(async () => {
    const fetch = window.fetch;
    try {
      window.fetch = () => Promise.reject(new Error('offline'));
      await Balance.check('mock');
      return [Balance.tag('mock'), byId('detBalance').textContent.includes("couldn't ask")];
    } finally { window.fetch = fetch; }
  }), ['', true]);
  balances = {mock:{ok:true, display:'Plan', checked_at:1}};
  await evaluate("Balance.load(true)");
  const errorWins = await evaluate(`(() => { const p = S.providers.find(x => x.id === 'mock'), was = p.probe; p.probe = {...was, state:'auth', detail:'Auth 401', model_results:{}, models:[]};
    renderProviderList(); const hidden = !document.querySelector('.prow[data-pid=mock] .bal'), state = getEffectiveBadge(p).state; p.probe = was; renderProviderList(); return [hidden, state, !!document.querySelector('.prow[data-pid=mock] .bal')]; })()`);
  assert.deepEqual([errorWins[0], errorWins[2]], [true, true], 'a problem shows instead of the balance: ' + errorWins);
  balances = {mock:{ok:false, status:'not_shared', display:'', detail:"This provider doesn't share what is left.", low:false, checked_at:1, plan:null, amounts:[], windows:[]}};
  await evaluate("Balance.load(true)");
  await until("!document.querySelector('.prow .bal') && byId('detBalance').textContent.includes(\"doesn't share\")");
  await evaluate("byId('historySources').querySelector('input[value=codex]').click()");
  await until("S.settings.history_sources?.join() === 'codex'");
  await evaluate("byId('historySources').querySelector('input[value=codex]').click()");
  await until("S.settings.history_sources?.length === 0");
  await evaluate("toggleBoolSetting('show_balances')");
  await until("S.settings.show_balances === false");
  assert.deepEqual(problems,[]);
  console.log('PASS: neutral first paint, opt-in CC migration and session import, no refresh tokens, persisted preferences, protocol and UA editing, decacher/cache settings, provider presets and plugin action.');
}).finally(() => {
  server.closeAllConnections();
  server.close();
});
