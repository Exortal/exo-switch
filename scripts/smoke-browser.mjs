// A throwaway Chromium profile and loopback-only browser traffic for the smoke and theme tests.
import assert from 'node:assert/strict';
import os from 'node:os';
import path from 'node:path';
import fs from 'node:fs/promises';
import { spawn } from 'node:child_process';
import { testProcess } from './test-process.mjs';
import { setTimeout as sleep } from 'node:timers/promises';

export async function withBrowser(run, executable) {
  const problems = [];
  const prefix = path.join(os.tmpdir(), 'exo-smoke-');
  const profile = await fs.mkdtemp(prefix);
  const bin = executable || process.env.CHROME_BIN || (process.platform === 'win32' ? path.join(process.env.ProgramFiles, 'Google/Chrome/Application/chrome.exe') : 'chromium');
  const browser = spawn(bin, ['--headless=new','--remote-debugging-port=0','--user-data-dir='+profile,
    '--no-first-run','--no-default-browser-check','--disable-background-networking','--disable-gpu',
    '--no-proxy-server','--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1','--window-size=1180,800','about:blank'],
    { ...testProcess(), stdio: 'ignore' });
  let startError; browser.on('error', e => { startError = e; });
  const stopped = new Promise(resolve => { browser.once('exit', resolve); browser.once('error', resolve); });
  let ws;
  try {
    let target, port;
    for (let i=0; i<100 && !target; i++) {
      if (startError) throw startError;
      if (browser.exitCode !== null) throw Error('Chromium exited before startup');
      try {
        port = (await fs.readFile(path.join(profile, 'DevToolsActivePort'), 'utf8')).split('\n')[0];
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
      if (m.method === 'Log.entryAdded' && m.params.entry.source === 'security' && m.params.entry.level === 'error') {
        problems.push('Browser security error: ' + m.params.entry.text.split('#exo=')[0]);
      }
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
    const inPage = (fn) => evaluate('(' + fn.toString() + ')()');
    async function until(expr) {
      for (let i = 0; i < 160; i++) {
        try {
          if (await evaluate(expr)) return;
        } catch (e) {
          // A launcher navigation or reload discards the old JS context.
          if (!/context.*destroyed|cannot find context/i.test(e.message)) throw e;
        }
        await sleep(60);
      }
      const diag = await evaluate("JSON.stringify({path:location.pathname,title:document.title,body:document.body?.innerText.slice(0,100),toolStatus:document.querySelector('#toolStatus')?.textContent,guide:typeof openGuide,state:typeof S,ready:document.readyState})");
      throw Error('Dashboard did not reach: '+expr+'; '+diag+'; '+problems.join('; '));
    }
    await send('Runtime.enable');
    await send('Page.enable');
    await send('Log.enable');
    return await run({ send, evaluate, until, inPage, problems, port: Number(port) });
  } finally {
    // Asked to close, the browser lets go of its files. Killed, it can hold on to them for a while.
    if (ws?.readyState === 1) ws.send(JSON.stringify({id:0,method:'Browser.close'}));
    await Promise.race([stopped,sleep(3000)]);
    ws?.close();
    if (browser.exitCode === null && browser.signalCode === null) browser.kill();
    await Promise.race([stopped,sleep(2000)]);
    if (path.dirname(profile) === path.dirname(prefix) && profile.startsWith(prefix))
      await fs.rm(profile,{recursive:true,force:true,maxRetries:20,retryDelay:150});
  }
}
