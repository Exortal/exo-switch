/* The Dubias page: is this model really the model it says it is?
   The fingerprint method is Dubias (github.com/Ikaleio/dubias, MIT).
   Interaction ideas adapted from React Bits (David Haz, MIT + Commons Clause):
   Comet Dial, Thought Line, Ghost Complete, Prompt Bar, Shredder. */
'use strict';

const post = async (url, body) => {
  try {
    return await (await fetch(url, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body || {}) })).json();
  } catch { return { ok: false, message: 'Exo did not answer. Is it still running?' }; }
};

/* ---------- Comet Dial: the needle sweeps to the result with a tail behind it ---------- */
const CometDial = {
  html: () => `<div class="cd"><svg viewBox="0 0 200 200" aria-hidden="true"><g class="cd-ticks">${Array.from({ length: 41 }, (_, i) => `<line transform="rotate(${110 + i * 8} 100 100)" x1="${i % 5 ? 163 : 159}" x2="166" y1="100" y2="100"${i % 5 ? '' : ' class="big"'}/>`).join('')}</g>
    <path class="cd-track" d="${CometDial.arc(110, 430)}"/><path class="cd-lit"/><g class="cd-tail">${'<path/>'.repeat(10)}</g><g class="cd-head"><circle r="15"/><circle r="8.500"/></g></svg><div><b>0</b><i>%</i></div></div>`,
  at: (deg) => [100 + Math.cos(deg * Math.PI / 180) * 80, 100 + Math.sin(deg * Math.PI / 180) * 80].map((v) => v.toFixed(2)),
  arc: (a, b) => `M${CometDial.at(a)}A80 80 0 ${b - a > 180 ? 1 : 0} 1 ${CometDial.at(b)}`,
  /* percent null: nothing could be measured. */
  run(host, percent) {
    host.innerHTML = CometDial.html();
    const el = (s) => host.querySelector(s), lit = el('.cd-lit'), head = el('.cd-head'), num = el('b'), tail = [...host.querySelectorAll('.cd-tail path')];
    if (percent == null) { host.firstChild.classList.add('none'); num.textContent = '?'; el('i').textContent = ''; return; }
    const goal = percent / 100;
    let v = 0, speed = 0, last = 0;
    const draw = () => {
      const a = 110 + v * 320, reach = Math.min(170, Math.abs(speed) * 60);
      lit.setAttribute('d', v > 0.002 ? CometDial.arc(110, a) : '');
      head.setAttribute('transform', `translate(${CometDial.at(a).join(' ')})`);
      num.textContent = shown(v * 100);
      tail.forEach((p, i) => {
        const b = Math.max(110, a - i * reach / 10), c = Math.max(110, a - (i + 1) * reach / 10), w = 1 - i / 10;
        p.setAttribute('d', reach > 1 && b - c > 0.1 ? CometDial.arc(c, b) : '');
        p.style.strokeWidth = 5 + 11 * w * Math.min(1, reach / 90);
        p.style.opacity = w * Math.min(1, reach / 60);
      });
    };
    if (calm.matches) { v = goal; draw(); return; }
    const step = (now) => {
      if (!host.isConnected) return;
      const dt = Math.min(0.033, last ? (now - last) / 1000 : 0.016); last = now;
      for (let i = 0; i < 4; i++) { speed += ((goal - v) * 38 - speed * 9.5) * dt / 4; v += speed * dt / 4; }
      v = Math.max(0, Math.min(1, v));
      if (Math.abs(goal - v) < 0.0006 && Math.abs(speed) < 0.004) { v = goal; speed = 0; draw(); return; }
      draw();
      requestAnimationFrame(step);
    };
    draw();
    requestAnimationFrame(step);
  },
};
/* A result is never rounded up to certain or down to nothing. */
const shown = (p) => (p > 99 ? 99 : p > 0 && p < 1 ? (p < 0.05 ? 0 : 1) : Math.round(p));

/* ---------- Thought Line: what the tester is doing, with a clock ---------- */
const ThoughtLine = {
  clock: (ms) => (ms < 60000 ? (ms / 1000).toFixed(1) + ' s' : `${Math.floor(ms / 60000)} m ${Math.floor(ms / 1000) % 60} s`),
  draw(host, { label, busy, ms, steps }) {
    if (!host.firstChild) {
      host.innerHTML = `<button type="button" class="tl-head" aria-expanded="true"><svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round" aria-hidden="true"><path d="M11 4c.8 5 2.200 6.400 7 7-4.800.600-6.200 2-7 7-.800-5-2.200-6.400-7-7 4.800-.600 6.200-2 7-7ZM18.500 15.500c.300 1.800.800 2.300 2.500 2.500-1.700.200-2.200.700-2.500 2.500-.300-1.800-.800-2.300-2.500-2.500 1.700-.200 2.200-.700 2.500-2.500Z"/></svg><span></span><time></time>${icon('chevron', 15)}</button><div class="tl-fold"><ol></ol></div>`;
      host.querySelector('button').onclick = () => { const o = host.classList.toggle('shut'); host.querySelector('button').setAttribute('aria-expanded', !o); };
    }
    host.classList.toggle('busy', busy);
    setText(host.querySelector('span'), label);
    setText(host.querySelector('time'), ThoughtLine.clock(ms));
    const ol = host.querySelector('ol');
    steps.forEach((s, i) => {
      const li = ol.children[i] || ol.appendChild(document.createElement('li'));
      li.className = s.state;
      setHtml(li, `<i>${s.state === 'done' ? icon('check', 13) : s.state === 'bad' ? icon('x', 13) : ''}</i><span>${esc(s.text)}</span>${s.bar == null ? '' : `<u><b style="transform:scaleX(${s.bar})"></b></u>`}`);
    });
    while (ol.children.length > steps.length) ol.lastChild.remove();
  },
};

/* ---------- Ghost Complete: finishes the prompt, Tab takes it, right arrow takes a word ---------- */
const Ghost = {
  attach(area, ghost, options) {
    let off = null, rest = '';
    const paint = () => {
      const t = area.value, end = area.selectionStart === t.length && area.selectionEnd === t.length;
      const hit = t.trim() && end && off !== t && !t.startsWith('/') ? options().find((o) => o.length > t.length && o.toLowerCase().startsWith(t.toLowerCase())) : '';
      rest = hit ? hit.slice(t.length) : '';
      ghost.innerHTML = rest ? `<span>${esc(t)}</span>${esc(rest)}` : '';
      area.style.height = 'auto';
      area.style.height = Math.min(168, Math.max(area.scrollHeight, rest ? ghost.scrollHeight : 0)) + 'px';
      ghost.style.transform = `translateY(${-area.scrollTop}px)`;
      area.closest('.pb').classList.toggle('hint', !!rest);
    };
    const take = (part) => { area.value += part; area.setSelectionRange(area.value.length, area.value.length); area.dispatchEvent(new Event('input')); };
    area.addEventListener('input', () => { off = null; paint(); });
    ['click', 'keyup', 'scroll'].forEach((e) => area.addEventListener(e, paint));
    area.addEventListener('keydown', (e) => {
      if (!rest || e.isComposing) return;
      if (e.key === 'Tab') { e.preventDefault(); take(rest); }
      else if (e.key === 'ArrowRight') { e.preventDefault(); take(rest.match(/^\s*\S+/)?.[0] || rest); }
      else if (e.key === 'Escape') { off = area.value; paint(); }
    });
    return paint;
  },
};

/* ---------- Shredder: drag a result into the slit, or press Delete on it ---------- */
const Shredder = {
  strips: [], raf: 0,
  attach(box, onShred) {
    Object.assign(Shredder, { box, list: box.querySelector('.sh-list'), slit: box.querySelector('.sh-slit'), cv: box.querySelector('canvas'), onShred });
    let d = null;
    Shredder.list.addEventListener('pointerdown', (e) => {
      const row = e.target.closest('.hx');
      if (!row || e.button || e.target.closest('.hx-x')) return;
      d = { row, x: e.clientX, y: e.clientY, r: row.getBoundingClientRect() };
    });
    addEventListener('pointermove', (e) => {
      if (!d) return;
      const dx = e.clientX - d.x, dy = e.clientY - d.y;
      if (!d.fly) {
        if (Math.hypot(dx, dy) < 7) return;
        d.fly = Shredder.lift(d.row, d.r);
        document.body.classList.add('dragging');
      }
      const lip = Shredder.slit.getBoundingClientRect(), top = Math.min(d.r.top + dy, lip.top + 6 - d.r.height);
      d.fly.style.transform = `translate(${dx}px,${top - d.r.top}px) rotate(${Math.max(-5, Math.min(5, (e.movementX || 0) * 0.5))}deg) scale(1.02)`;
      const near = top + d.r.height > lip.top - 34 && Math.abs(dx) < d.r.width * 0.7;
      Shredder.box.classList.toggle('hot', near);
      if (near && top + d.r.height > lip.top + 2) { const { row, fly } = d; d = null; Shredder.stopDrag(); Shredder.feed(row, fly); }
    });
    const drop = () => {
      if (!d) return;
      const { row, fly } = d;
      d = null;
      if (!fly) return;
      Shredder.stopDrag();
      fly.style.transition = 'transform .22s var(--out)';
      fly.style.transform = '';
      setTimeout(() => { fly.remove(); row.style.visibility = ''; }, calm.matches ? 0 : 220);
      // The click that ends a drag must not open the result, and must not linger
      // to swallow a later click if the browser emits no click after pointerup.
      const swallow = (e) => { e.stopPropagation(); e.preventDefault(); };
      addEventListener('click', swallow, true);
      setTimeout(() => {
        removeEventListener('click', swallow, true);
        dispatchEvent(new Event('exo-drag-end'));
      }, 0);
    };
    addEventListener('pointerup', drop);
    addEventListener('pointercancel', drop);
    Shredder.list.addEventListener('dragstart', (e) => e.preventDefault());
    Shredder.list.addEventListener('click', (e) => { const x = e.target.closest('.hx-x'); if (x) { e.stopPropagation(); Shredder.eat(x.closest('.hx')); } }, true);
    Shredder.list.addEventListener('keydown', (e) => { if (e.key === 'Delete' || e.key === 'Backspace') { const row = e.target.closest('.hx'); if (row) { e.preventDefault(); Shredder.eat(row); } } });
  },
  stopDrag() { document.body.classList.remove('dragging'); Shredder.box.classList.remove('hot'); },
  lift(row, r) {
    const fly = row.cloneNode(true);
    fly.classList.add('hx-fly');
    Object.assign(fly.style, { left: r.left + 'px', top: r.top + 'px', width: r.width + 'px', height: r.height + 'px' });
    document.body.appendChild(fly);
    row.style.visibility = 'hidden';
    return fly;
  },
  /* Carries a row to the slit by itself. */
  eat(row) {
    if (!row || row.dataset.gone) return;
    const r = row.getBoundingClientRect(), box = Shredder.list.getBoundingClientRect();
    if (calm.matches || r.bottom < box.top || r.top > box.bottom) { Shredder.gone(row); return; }
    const fly = Shredder.lift(row, r), lip = Shredder.slit.getBoundingClientRect();
    row.dataset.gone = 1;
    fly.style.transition = 'transform .3s cubic-bezier(.5,0,.3,1)';
    fly.getBoundingClientRect();
    fly.style.transform = `translateY(${lip.top + 4 - r.bottom}px)`;
    setTimeout(() => Shredder.feed(row, fly), 310);
  },
  gone(row) {
    const id = Number(row.dataset.id);
    row.dataset.gone = 1;
    row.style.height = row.offsetHeight + 'px';
    row.getBoundingClientRect();
    row.classList.add('hx-out');
    setTimeout(() => { row.remove(); Shredder.onShred(id); }, calm.matches ? 0 : 200);
  },
  /* The row goes down through the slit and comes out as paper strips. */
  feed(row, fly) {
    row.dataset.gone = 1;
    if (calm.matches) { fly.remove(); Shredder.gone(row); return; }
    const r = fly.getBoundingClientRect(), lip = Shredder.slit.getBoundingClientRect(), fall = Shredder.cv.getBoundingClientRect();
    const W = row.offsetWidth, H = row.offsetHeight, dpr = Math.min(2, devicePixelRatio || 1), tex = document.createElement('canvas');
    const x = Math.max(fall.left, Math.min(fall.right - W, r.left)), c = tex.getContext('2d');
    tex.width = W * dpr; tex.height = H * dpr; c.scale(dpr, dpr);
    c.fillStyle = '#54545c'; c.beginPath(); c.roundRect(0, 0, W, H, 12); c.fill();
    c.fillStyle = Dubias.WORDS[row.dataset.v]?.color || '#a78bfa'; c.beginPath(); c.arc(26, H / 2, 12, 0, 7); c.fill();
    c.fillStyle = '#fafafa'; c.font = '600 13px Segoe UI, system-ui, sans-serif'; c.fillText(row.querySelector('b').textContent, 50, H / 2 - 3, W - 90);
    c.fillStyle = '#d4d4d4'; c.font = '12px Segoe UI, system-ui, sans-serif'; c.fillText(row.querySelector('small').textContent, 50, H / 2 + 14, W - 90);
    const w = 9, job = { y: r.top - lip.top, H, v: 520 };
    Object.assign(fly.style, { left: x + 'px', top: r.top + 'px', transition: 'none', transform: '' });
    for (let i = 0; i * w < W; i++) {
      Shredder.strips.push({ job, tex, dpr, sx: i * w, w: Math.min(w, W - i * w), x: x - fall.left + i * w, y: 0, vx: (Math.random() - 0.5) * 70, vy: 0, curl: 1.5 + Math.random() * 5, wave: 0.05 + Math.random() * 0.08, ph: Math.random() * 6.3, k: 170 + Math.random() * 260 });
    }
    const down = (now) => {
      const dt = Math.min(0.033, job.t ? (now - job.t) / 1000 : 0.016); job.t = now;
      job.v += (190 - job.v) * Math.min(1, dt * 7);
      job.y += job.v * dt;
      fly.style.top = lip.top + job.y + Math.sin(now / 7) * 0.4 + 'px';
      fly.style.clipPath = `inset(0 0 ${Math.max(0, job.y + H - 2)}px 0)`;
      if (job.y < 0) requestAnimationFrame(down); else fly.remove();
    };
    Shredder.box.classList.add('eating');
    requestAnimationFrame(down);
    Shredder.gone(row);
    if (!Shredder.raf) { Shredder.last = 0; Shredder.raf = requestAnimationFrame(Shredder.tick); }
  },
  tick(now) {
    const cv = Shredder.cv, dpr = Math.min(2, devicePixelRatio || 1), W = cv.clientWidth, H = cv.clientHeight, c = cv.getContext('2d');
    if (cv.width !== Math.round(W * dpr) || cv.height !== Math.round(H * dpr)) { cv.width = Math.round(W * dpr); cv.height = Math.round(H * dpr); }
    const dt = Math.min(0.033, Shredder.last ? (now - Shredder.last) / 1000 : 0.016); Shredder.last = now;
    c.setTransform(dpr, 0, 0, dpr, 0, 0);
    c.clearRect(0, 0, W, H);
    Shredder.strips = Shredder.strips.filter((s) => {
      const free = s.job.y >= 0;
      if (free) { s.vy += (s.k - s.vy) * dt * 4; s.y += s.vy * dt; s.x += s.vx * dt; }
      const out = free ? s.job.H : s.job.y + s.job.H, tear = Math.min(1, s.y / H);
      if (s.y > H) return false;
      c.globalAlpha = 1 - Math.max(0, tear - 0.35) / 0.65;
      // Drawn in thin slices, each pushed sideways, so the strip curls.
      for (let y = Math.max(0, -s.y); y < out; y += 3) {
        const bend = Math.sin(y * s.wave + s.ph + now / 260) * s.curl * Math.min(1, y / 26 + tear);
        const h = Math.min(3, out - y);
        c.drawImage(s.tex, s.sx * s.dpr, (s.job.H - out + y) * s.dpr, s.w * s.dpr, h * s.dpr, s.x + bend, s.y + y, s.w - 1 - tear * 3, h + 0.4);
      }
      return true;
    });
    c.globalAlpha = 1;
    Shredder.raf = Shredder.strips.length ? requestAnimationFrame(Shredder.tick) : 0;
    if (!Shredder.raf) { c.clearRect(0, 0, W, H); Shredder.box.classList.remove('eating'); }
  },
};

/* ---------- The page ---------- */
const PROMPTS = [
  ['pelican', 'Pelican on a bicycle', 'Draw an animated SVG of a pelican riding a bicycle. The wheels turn and the pelican pedals. Reply with the SVG only.'],
  ['clock', 'Working clock', 'Draw an animated SVG of a wall clock whose hour, minute and second hands turn at the right speeds. Reply with the SVG only.'],
  ['solar', 'Solar system', 'Draw an animated SVG of the solar system with eight planets, each on its own orbit at its own speed. Reply with the SVG only.'],
  ['fish', 'Fish tank', 'Draw an animated SVG of a fish tank with five different fish, rising bubbles and swaying plants. Reply with the SVG only.'],
  ['robot', 'Dancing robot', 'Draw an animated SVG of a small robot dancing under disco lights. Reply with the SVG only.'],
  ['rocket', 'Rocket launch', 'Draw an animated SVG of a rocket lifting off, with moving flames, smoke and stars. Reply with the SVG only.'],
];
const Dubias = {
  WORDS: {
    real: { face: 'yes', color: '#4ade80', chip: 'Consistent', head: () => 'Consistent with the claim' },
    fake: { face: 'no', color: '#fb923c', chip: 'Differs', head: () => 'Fingerprint differs' },
    shared: { face: 'hmm', color: '#93c5fd', chip: 'Shared', head: () => 'Exact variant unresolved' },
    mixed: { face: 'hmm', color: '#fde047', chip: 'Mixed', head: () => 'Mixed evidence' },
    unsure: { face: 'hmm', color: '#fde047', chip: 'Not sure', head: () => 'Not sure yet' },
    unlisted: { face: 'hmm', color: '#93c5fd', chip: 'No fingerprint', head: () => 'No fingerprint for this model' },
    failed: { face: 'bad', color: '#fb923c', chip: 'Failed', head: () => 'The test did not finish' },
    done: { face: 'news', color: '#a78bfa', chip: 'Prompt', head: (r) => (r.good == null ? 'How did it do?' : r.good ? 'You liked this one' : 'You did not like this one') },
    audit: { face: 'news', color: '#93c5fd', chip: 'Audit', head: () => 'Capability audit' },
  },
  data: null, mode: 'verify', pid: '', picked: new Set(), show: null, blobs: new Map(),

  word: (r) => { const w = Dubias.WORDS[r.verdict] || Dubias.WORDS.failed; return r.good == null ? w : { ...w, ...(r.good ? { face: 'yes', color: '#4ade80', chip: 'Good' } : { face: 'no', color: '#fb923c', chip: 'Bad' }) }; },
  provider: () => S.providers.find((p) => p.id === Dubias.pid),
  day: (iso) => (iso ? new Date(iso).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' }) : ''),
  referenceLabel(model) {
    const plain = (id) => id.trim().split('/').pop().toLowerCase().replace(/(:free|\[1m\])+$/, '').trim().replace(/[._ ]/g, '-');
    const list = Dubias.data?.engine.models;
    if (!list?.length) return '';
    const ids = list.map((m) => plain(m.id)), want = plain(model);
    const extra = /^(-(\d{4,}|latest|preview|thinking|reasoning|none|minimal|low|medium|high|xhigh|free|beta|exp))+$/;
    const related = (id) => {
      const [l, s] = want.length > id.length ? [want, id] : [id, want];
      return l === s || (l.startsWith(s) && extra.test(l.slice(s.length)));
    };
    if (ids.includes('gpt-6-astra') && !ids.includes('gpt-6-1-sol') && ['gpt-6-astra', 'gpt-6-1-sol'].some(related)) return 'shared';
    if (ids.includes(want)) return '';
    const matches = ids.filter(related);
    if (!matches.length) return 'no fingerprint';
    const best = Math.max(...matches.map((id) => Math.min(id.length, want.length)));
    return matches.filter((id) => Math.min(id.length, want.length) === best).length > 1 ? 'ambiguous' : '';
  },

  async open() {
    if (!Dubias.built) Dubias.build();
    try { Dubias.data = await getJson('/_api/dubias'); } catch { return; }
    const d = Dubias.data;
    if (!providerReady(Dubias.provider()) || Dubias.provider()?.session_only) {
      Dubias.pid = (d.in_use?.pid || S.providers.find((p) => providerReady(p) && !p.session_only)?.id) || '';
      Dubias.picked = new Set(d.in_use && d.in_use.pid === Dubias.pid ? [d.in_use.model] : []);
    }
    if (!Dubias.show && d.history.length) Dubias.show = d.history[0];
    if (d.ask) { Dubias.asking = d.ask; }
    Dubias.live = !!d.run || d.engine.state === 'loading';
    Dubias.paint();
    Dubias.result();
    Dubias.busy();
    if (d.engine.state === 'none') post('/_api/dubias/load');
  },

  build() {
    Dubias.built = true;
    byId('view-dubias').innerHTML = `<div class="db scroll">
      <header class="db-top"><div><h2>Dubias</h2><p>Compare a model’s answers with known fingerprints and inspect the IDs its provider reports.</p></div>
        <div class="db-data"><span id="dbData"></span><button type="button" class="btn btn-sm" id="dbFresh">Update</button></div></header>
      <div class="db-main">
        <div class="panel db-card" id="dbCard"><i class="aura" aria-hidden="true"><i></i></i>
          <div class="seg db-modes" id="dbModes" role="group" aria-label="Kind of test"><button type="button" data-v="verify">Verify a model</button><button type="button" data-v="paste">Paste answers</button><button type="button" data-v="ask">Prompt test</button></div>
          <div data-mode="verify">
            <div class="db-pick"><label for="dbProv">Provider</label><select class="limit-select" id="dbProv"></select><input id="dbFind" type="text" placeholder="Search, or type a model name and press Enter" autocomplete="off" spellcheck="false" aria-label="Search models"></div>
            <div class="db-models scroll" id="dbModels" role="group" aria-label="Models to test"></div>
            <div class="db-pace" id="dbPace"><div><span id="dbPaceN">Prompts per round</span><div class="ch-seg" role="group" aria-labelledby="dbPaceN">${[1, 2, 3].map((n) => `<button type="button" data-n="${n}">${n}</button>`).join('')}</div></div>
              <div><span id="dbRounds">Rounds</span><div class="ch-seg" role="group" aria-labelledby="dbRounds">${[1, 3, 5].map((n) => `<button type="button" data-rounds="${n}">${n}</button>`).join('')}</div></div>
              <div><span id="dbPaceT">Send them</span><div class="ch-seg" role="group" aria-labelledby="dbPaceT"><button type="button" data-turns="0">Together</button><button type="button" data-turns="1">One by one</button></div></div><p id="dbPaceNote"></p></div>
            ${Audit.form(false)}
            <div class="db-go"><p id="dbCost" aria-live="polite"></p><button type="button" class="btn btn-accent" id="dbRun"></button></div>
          </div>
          <div data-mode="paste" hidden>
            <p class="db-help">For a website or app Exo cannot reach. Send each prompt in its own new chat, then paste the three answers here.</p>
            <div class="db-pick"><label for="dbName">Model</label><input id="dbName" type="text" list="dbNames" placeholder="The model it says it is" autocomplete="off" spellcheck="false"><datalist id="dbNames"></datalist><input id="dbFrom" type="text" placeholder="Where from (optional)" autocomplete="off" aria-label="Where the answers are from"></div>
            <div class="db-paste" id="dbPaste"></div>
            <div class="db-pick"><label for="dbCutoff">Minimum score (%)</label><input id="dbCutoff" type="number" min="50" max="100" value="90" required></div>
            <div class="db-go"><button type="button" class="btn btn-ghost" id="dbNew">New prompts</button><button type="button" class="btn btn-accent" id="dbScore">Check the answers</button></div>
          </div>
          <div data-mode="ask" hidden>
            <p class="db-help">Give a model something hard to draw and judge it yourself. Type / for ideas.</p>
            <div class="db-wall"><span>Real pelicans from 模真真</span><button type="button" class="btn btn-sm" data-wall="hot">Most liked</button><button type="button" class="btn btn-sm" data-wall="official">Official</button><button type="button" class="btn btn-sm" data-wall="new">Newest</button></div>
            <div class="pb" id="dbBar"><i class="aura" aria-hidden="true"><i></i></i><div class="pb-menu" id="dbMenu" hidden></div>
              <div class="pb-field"><div class="pb-ghost" id="dbGhost" aria-hidden="true"></div><textarea id="dbPrompt" rows="2" placeholder="Draw an animated SVG of..." aria-label="Prompt" spellcheck="false"></textarea></div>
              <div class="pb-row"><button type="button" class="pb-plus" id="dbIdeas" title="Ideas" aria-label="Ideas"><svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" aria-hidden="true"><path d="M12 5v14M5 12h14"/></svg></button>
                <label class="pb-effort">Effort<select id="dbEffort"><option value="">Default</option><option value="low">Low</option><option value="medium">Medium</option><option value="high">High</option><option value="xhigh">Max</option></select></label><span class="pb-keys"><kbd>Tab</kbd> finish <kbd>&rarr;</kbd> one word</span>
                <button type="button" class="pb-send" id="dbSend" aria-label="Send"></button></div></div>
            <div class="db-sides" id="dbSides"></div>
            <div class="db-pick"><label for="dbAskAgent">User-Agent</label><select class="limit-select" id="dbAskAgent">${Audit.agentOptions()}</select><span class="db-help">Header only</span></div>
            <div class="db-pick"><label for="dbAskExecution">Execution</label><select class="limit-select" id="dbAskExecution">${Audit.entries(Audit.executions)}</select><span class="db-help">Temporary local clients; Codex requires Responses, Claude Code requires Messages.</span></div>
          </div>
          <div class="thl" id="dbLine" hidden></div>
        </div>
        <div class="panel db-result" id="dbResult" hidden></div>
      </div>
      <aside class="db-side">
        <div class="panel db-hist" id="dbHist"><div class="db-h"><h3>History</h3><span id="dbCount"></span></div>
          <div class="sh-list scroll" id="dbList"></div><div class="sh-slit" aria-hidden="true"></div><canvas aria-hidden="true"></canvas><p>Drag a result into the slit to shred it.</p></div>
        <div class="panel db-auto"><button type="button" class="look-row" id="auOn"><b>Automatic audit</b><i class="switch"></i></button>
          <p id="auText"></p>
          <div class="look-row"><label for="auEvery">Every</label><select class="limit-select" id="auEvery"><option value="6">6 hours</option><option value="12">12 hours</option><option value="24">day</option><option value="72">3 days</option><option value="168">week</option></select></div>
          <button type="button" class="look-row" id="auSwitch"><span>Also when I switch provider or model</span><i class="switch"></i></button>
          ${Audit.form(true)}
          <div class="fams" id="auWatch"></div><button type="button" class="btn btn-sm" id="auAdd"></button></div>
      </aside></div><dialog class="db-pic" id="dbPic"><img alt="Test result picture"></dialog>`;
    const on = (id, type, fn) => byId(id).addEventListener(type, fn);
    on('dbModes', 'click', (e) => { const v = e.target.closest('button')?.dataset.v; if (v) { Dubias.mode = v; Dubias.paint(); if (v === 'paste' && !Dubias.asks) Dubias.prompts(); } });
    on('dbFresh', 'click', async () => { const d = await post('/_api/dubias/load'); toast(d.ok ? 'Fingerprints are up to date' : d.message); Dubias.open(); });
    on('dbProv', 'change', (e) => { Dubias.pid = e.target.value; Dubias.picked.clear(); byId('dbFind').value = ''; Dubias.paint(); });
    on('dbFind', 'input', () => Dubias.models());
    on('dbFind', 'keydown', (e) => { const v = e.target.value.trim(); if (e.key === 'Enter' && v) { const list = Dubias.listed(); const hits = list.filter((m) => m.toLowerCase().includes(v.toLowerCase())); Dubias.picked.add(hits.length === 1 ? hits[0] : v); e.target.value = ''; Dubias.paint(); } });
    on('dbModels', 'click', (e) => { const m = e.target.closest('button')?.dataset.m; if (!m) return; Dubias.picked.has(m) ? Dubias.picked.delete(m) : Dubias.picked.add(m); Dubias.paint(); });
    on('dbRun', 'click', async () => {
      if (Dubias.data?.run) { post('/_api/dubias/stop'); return; }
      if (!Audit.valid(byId('dbPlan'))) return;
      const d = await post('/_api/dubias/run', { targets: [...Dubias.picked].map((model) => ({ pid: Dubias.pid, model })), ...Pace.of(Dubias.pid) });
      if (!d.ok) toast(d.message);
    });
    Pace.attach();
    Contest.attach();
    on('dbNew', 'click', () => Dubias.prompts());
    on('dbScore', 'click', () => Dubias.score());
    on('dbPaste', 'input', () => Dubias.count());
    on('dbPaste', 'click', (e) => { const i = e.target.closest('[data-copy]')?.dataset.copy; if (i) copyText(Dubias.asks[i].prompt); });
    Dubias.ghost = Ghost.attach(byId('dbPrompt'), byId('dbGhost'), () => PROMPTS.map((p) => p[2]).concat((Dubias.data?.history || []).filter((r) => r.kind === 'ask').map((r) => r.prompt)));
    on('dbPrompt', 'input', () => { const v = byId('dbPrompt').value; v.startsWith('/') ? Dubias.menu('ideas', v.slice(1)) : Dubias.menu(''); });
    on('dbPrompt', 'keydown', (e) => {
      const menu = byId('dbMenu');
      if (!menu.hidden && ['ArrowDown', 'ArrowUp', 'Enter', 'Escape'].includes(e.key)) {
        e.preventDefault();
        if (e.key === 'Escape') { Dubias.menu(''); return; }
        const rows = [...menu.querySelectorAll('button')], i = rows.findIndex((r) => r.classList.contains('on'));
        if (e.key === 'Enter') { rows[i]?.click(); return; }
        rows[i]?.classList.remove('on');
        rows[(i + (e.key === 'ArrowDown' ? 1 : -1) + rows.length) % rows.length]?.classList.add('on');
      } else if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) { e.preventDefault(); Contest.send(); }
    });
    on('dbIdeas', 'click', (e) => { e.stopPropagation(); Dubias.menu(byId('dbMenu').hidden ? 'ideas' : '', ''); });
    try { Dubias.hide = localStorage.getItem('exo.hide') === '1'; } catch { /* shown */ }
    document.addEventListener('click', (e) => { if (!e.target.closest?.('#dbBar')) Dubias.menu(''); });
    on('dbMenu', 'click', (e) => {
      const b = e.target.closest('button');
      if (!b) return;
      if (b.dataset.i) { byId('dbPrompt').value = PROMPTS[b.dataset.i][2]; Dubias.ghost(); }
      Dubias.menu('');
      byId('dbPrompt').focus();
    });
    on('dbSend', 'click', () => Contest.send());
    byId('dbCard').querySelector('.db-wall').addEventListener('click', (e) => { const v = e.target.closest('button')?.dataset.wall; if (v) window.open('https://mozhenzhen.com/pelican#exo=' + v, '_blank', 'noopener'); });
    on('dbList', 'click', (e) => { const row = e.target.closest('.hx'); if (row && !row.dataset.gone) Dubias.pick(row.dataset.id); });
    on('dbList', 'keydown', (e) => { if (e.key === 'Enter' && e.target.matches('.hx')) Dubias.pick(e.target.dataset.id); });
    Shredder.attach(byId('dbHist'), async (id) => {
      if (Dubias.data) Dubias.data.history = Dubias.data.history.filter((r) => r.id !== id);
      Dubias.blobs.delete(id);
      if (Dubias.show?.id === id) { Dubias.show = null; Dubias.result(); }
      Dubias.history();
      await post('/_api/dubias/delete', { ids: [id] });
    });
    const plan = async (change) => {
      if (Audit.saving) return;
      const next = { ...Dubias.plan(), ...change };
      Audit.saving = true;
      Dubias.auto();
      const result = await post('/_api/settings', { dubias: next });
      Audit.saving = false;
      if (result.ok) {
        S.settings.dubias = next;
        if (change === Audit.draft) { Audit.draft = null; toast('Scheduled plan saved'); }
      } else toast(result.message || 'Could not save the audit plan.');
      Dubias.auto();
    };
    Audit.attach(false);
    Audit.attach(true, plan);
    on('auOn', 'click', () => plan({ enabled: !Dubias.plan().enabled }));
    on('auSwitch', 'click', () => plan({ on_switch: !Dubias.plan().on_switch }));
    on('auEvery', 'change', (e) => plan({ hours: Number(e.target.value) }));
    on('auAdd', 'click', () => plan({ watch: Dubias.plan().watch.concat([...Dubias.picked].map((model) => ({ pid: Dubias.pid, model })).filter((t) => !Dubias.plan().watch.some((w) => w.pid === t.pid && w.model === t.model))) }));
    on('auWatch', 'click', (e) => { const i = e.target.closest('button')?.dataset.i; if (i) plan({ watch: Dubias.plan().watch.filter((_, k) => k !== Number(i)) }); });
    on('dbPic', 'click', () => byId('dbPic').close());
    on('dbResult', 'click', (e) => { const a = e.target.closest('[data-do]')?.dataset.do; if (a) Dubias.act(a); });
  },
  plan: () => S.settings?.dubias || { enabled: false, hours: 24, on_switch: true, watch: [] },

  listed() { return [...new Set([...(Dubias.provider()?.probe?.models || []), ...Dubias.picked])]; },
  paint() {
    if (!Dubias.data) return;
    const e = Dubias.data.engine;
    setText(byId('dbData'), e.state === 'loading' ? 'Getting the fingerprints...' : e.state === 'error' ? e.error : e.count ? `${e.count} fingerprints, updated ${Dubias.day(e.built_at)}` : 'Fingerprints download on first use');
    byId('dbFresh').disabled = e.state === 'loading' || !!Dubias.data?.run;
    byId('dbModes').querySelectorAll('button').forEach((b) => b.setAttribute('aria-pressed', b.dataset.v === Dubias.mode));
    byId('dbCard').querySelectorAll('[data-mode]').forEach((x) => { x.hidden = x.dataset.mode !== Dubias.mode; });
    const keyed = S.providers.filter((p) => providerReady(p) && !p.session_only);
    setHtml(byId('dbProv'), keyed.map((p) => `<option value="${esc(p.id)}">${esc(p.name)}</option>`).join('') || '<option value="">Add a provider with a key first</option>');
    byId('dbProv').value = Dubias.pid;
    setHtml(byId('dbNames'), (e.models || []).map((m) => `<option value="${esc(m.id)}">`).join(''));
    Contest.draw();
    Pace.draw();
    Dubias.models();
    Dubias.history();
    Dubias.auto();
    Dubias.button();
  },
  models() {
    const q = byId('dbFind').value.trim().toLowerCase(), all = Dubias.listed(), list = all.filter((m) => m.toLowerCase().includes(q));
    setHtml(byId('dbModels'), list.slice(0, 300).map((m) => {
      const label = Dubias.referenceLabel(m);
      return `<button type="button" data-m="${esc(m)}" aria-pressed="${Dubias.picked.has(m)}">${brandIcon(modelFamily(m).id, 15)}<span>${esc(m)}</span>${label ? `<small>${label}</small>` : ''}</button>`;
    }).join('')
      || `<p>${!Dubias.pid ? 'Add a provider and its key on the Providers page first.' : all.length ? 'No model matches. Press Enter to test this name anyway.' : 'No model list yet. Type a model name above and press Enter.'}</p>`);
    Dubias.button();
  },
  button() {
    const n = Dubias.picked.size, run = Dubias.data?.run, b = byId('dbRun');
    const p = Pace.of(Dubias.pid).audit;
    const verb = p?.only ? 'Audit' : 'Verify';
    setText(b, run ? 'Stop' : n > 1 ? `${verb} ${n} models` : verb);
    b.disabled = !run && (!n || !!(p?.only && !Audit.count(p)));
    setText(byId('dbCost'), Pace.cost(Math.max(1, n)));
    const asking = !!Dubias.asking, s = byId('dbSend');
    setHtml(s, asking ? '<svg viewBox="0 0 24 24" width="16" height="16" fill="currentColor" aria-hidden="true"><rect x="7" y="7" width="10" height="10" rx="2"/></svg>' : '<svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 19V5m-6 6 6-6 6 6"/></svg>');
    s.setAttribute('aria-label', asking ? 'Stop' : 'Send');
  },
  history() {
    const h = (Dubias.data?.history || []);
    setText(byId('dbCount'), h.length ? String(h.length) : '');
    setHtml(byId('dbList'), h.map((r) => { const w = Dubias.word(r); return `<div class="hx" tabindex="0" role="button" data-id="${r.id}" data-v="${r.verdict}"${Dubias.show?.id === r.id ? ' aria-current="true"' : ''}>${exaArt(w.face, 34, true)}<span><b>${esc(r.model)}</b><small>${esc([Contest.versus(r), r.auto ? 'auto' : '', Context.ago(r.id / 1000)].filter(Boolean).join(' · '))}</small></span><em style="color:${w.color}">${w.chip}</em><button type="button" class="hx-x" aria-label="Shred this result" tabindex="-1">${icon('x', 12)}</button></div>`; }).join('')
      || '<p class="sh-none">Results you run show up here.</p>');
  },
  auto() {
    const p = Dubias.plan(), used = Dubias.data?.in_use;
    byId('auOn').querySelector('i').classList.toggle('on', p.enabled);
    byId('auSwitch').querySelector('i').classList.toggle('on', p.on_switch);
    if (document.activeElement !== byId('auEvery')) byId('auEvery').value = String(p.hours);
    const target = p.watch.length ? `${p.watch.length} watched model(s)` : used ? `Current model: ${used.model}` : 'Current model';
    setText(byId('auText'), `${target}. ${Audit.estimate(p, p.watch.length || 1)} Runs while Exo is open.${p.on_switch ? ' Switching can add a check of the active model.' : ''}`);
    byId('auOn').setAttribute('aria-pressed', !!p.enabled);
    byId('auSwitch').setAttribute('aria-pressed', !!p.on_switch);
    Audit.draw(true, p);
    setHtml(byId('auWatch'), p.watch.map((w, i) => `<button type="button" data-i="${i}" title="Stop watching">${brandIcon(modelFamily(w.model).id, 14)}${esc(w.model)}<span>${esc(S.providers.find((x) => x.id === w.pid)?.name || w.pid)}</span>${icon('x', 11)}</button>`).join(''));
    const fresh = [...Dubias.picked].filter((m) => !p.watch.some((w) => w.pid === Dubias.pid && w.model === m)).length;
    byId('auAdd').hidden = !fresh;
    setText(byId('auAdd'), fresh > 1 ? `Watch the ${fresh} picked models` : 'Watch the picked model');
    document.querySelectorAll('.db-auto button:not([data-reset]):not(#auSave), #auEvery').forEach((b) => { b.disabled = !!Audit.saving; });
    if (Audit.draft && !p.enabled) byId('auOn').disabled = true;
  },

  /* ----- progress ----- */
  busy() {
    const run = Dubias.data?.run, ask = Dubias.asking, line = byId('dbLine');
    const card = byId('dbCard');
    card.classList.toggle('busy', !!run);
    byId('dbBar').classList.toggle('busy', !!ask);
    Dubias.button();
    clearInterval(Dubias.clock);
    const on = run?.id ? 'run' : ask && Dubias.mode === 'ask' ? 'ask' : Dubias.data?.engine.state === 'loading' ? 'load' : '';
    if (!on) { line.hidden = !Dubias.lineDone; return; }
    if (Dubias.lineFor !== (run?.id || ask?.id || 'load')) { line.innerHTML = ''; line.classList.remove('shut'); Dubias.lineFor = run?.id || ask?.id || 'load'; Dubias.t0 = run?.id || ask?.id || Date.now(); }
    line.hidden = false;
    const draw = () => ThoughtLine.draw(line, Dubias.steps(on));
    Dubias.lineDone = false;
    draw();
    Dubias.clock = setInterval(draw, 100);
  },
  steps(on) {
    if (on === 'ask' && Dubias.asking.rivals?.length) {
      const two = Contest.all(Dubias.asking);
      return { label: two.length > 2 ? `All ${two.length} are drawing` : 'Both are drawing', busy: true, ms: Date.now() - Dubias.t0, steps: two.map((x) => ({
        text: `${x.provider}: ${x.verdict === 'failed' ? 'stopped' : x.verdict ? `done in ${ThoughtLine.clock(x.ms)}` : x.output ? `${x.output.length.toLocaleString()} characters so far` : x.thinking ? 'thinking it through' : 'waiting for the first words'}`,
        state: x.verdict === 'failed' ? 'bad' : x.verdict ? 'done' : 'now' })) };
    }
    const d = Dubias.data, run = d.run, ms = Date.now() - Dubias.t0, loading = d.engine.state === 'loading';
    if (on === 'ask') { const n = Dubias.asking.output?.length || 0, th = Dubias.asking.thinking?.length || 0; return { label: n ? `${Dubias.asking.model} is drawing` : `${Dubias.asking.model} is thinking`, busy: true, ms, steps: [{ text: 'Sent your prompt', state: 'done' }, ...(th && n ? [{ text: 'Finished thinking', state: 'done' }] : []), { text: n ? `${n.toLocaleString()} characters so far` : th ? 'Thinking it through' : 'Waiting for the first words', state: 'now' }] }; }
    if (run?.checking) return { label: `Auditing ${run.model}`, busy: true, ms, steps: [{ text: run.checking, state: 'now' }] };
    const steps = [{ text: loading ? `Getting the fingerprints${d.engine.count ? '' : ', about 4 MB the first time'}` : `Fingerprints ready, ${d.engine.count} models`, state: loading ? 'now' : 'done' }];
    if (on === 'run' && run && !loading) {
      if (run.planned_rounds > 1) steps.push({ text: `Round ${(run.rounds?.length || 0) + 1} of ${run.planned_rounds}`, state: 'now' });
      (run.samples || []).forEach((s, i) => steps.push({
        text: s.state === 'failed' ? `Answer ${i + 1} failed: ${s.error}` : s.state === 'waiting' ? `Answer ${i + 1}: waiting for the first number` : `Answer ${i + 1}: ${s.count} of ${s.expected} numbers`,
        state: s.state === 'done' ? 'done' : s.state === 'failed' ? 'bad' : 'now', bar: s.state === 'writing' ? Math.min(1, s.count / s.expected) : null,
      }));
      if (run.samples?.length && run.samples.every((s) => s.state === 'done' || s.state === 'failed')) steps.push({ text: `Comparing with ${d.engine.count} models`, state: 'now' });
    }
    const left = d.queue?.length ? `, ${d.queue.length} more after this` : '';
    return { label: on === 'run' ? `Testing ${run.model}${left}` : 'Getting ready', busy: true, ms, steps };
  },
  get working() { return !!Dubias.live || !!Dubias.asking; },
  onEvent(kind, m) {
    if (kind === 'dubias') {
      Dubias.live = !!m.run || m.engine.state === 'loading';
      if (!Dubias.data) return;
      Object.assign(Dubias.data.engine, m.engine);
      Dubias.data.run = m.run; Dubias.data.queue = m.queue;
      if (m.engine.count && !Dubias.data.engine.models?.length && m.engine.state === 'ready') Dubias.open();
      if (Dubias.built && onTab('dubias')) { Dubias.busy(); setText(byId('dbData'), m.engine.state === 'ready' ? `${m.engine.count} fingerprints, updated ${Dubias.day(m.engine.built_at)}` : m.engine.state === 'loading' ? 'Getting the fingerprints...' : m.engine.error || ''); byId('dbFresh').disabled = !!m.run || m.engine.state === 'loading'; }
    } else if (kind === 'dubias_text') {
      if (Dubias.asking?.id !== m.id) return;
      const x = Contest.all(Dubias.asking)[m.side];
      if (!x) return;
      x.output = m.text;
      x.thinking = m.thinking;
      Dubias.thoughts(x, m.side, true);
      Dubias.stage(x, m.side, true);
    } else if (kind === 'dubias_side') {
      // One of them finished first: show its numbers while the others go on.
      if (Dubias.asking?.id !== m.id || !Dubias.asking.rivals?.length) return;
      const x = Contest.all(Dubias.asking)[m.side], { rivals, ...got } = m.record;
      if (!x) return;
      Object.assign(x, got);
      if (byId('rsFacts' + m.side)) byId('rsFacts' + m.side).innerHTML = Dubias.stats(x) + (x.note ? `<p${x.verdict === 'failed' ? ' class="rs-bad"' : ''}>${esc(x.note)}</p>` : '');
      Dubias.thoughts(x, m.side, false);
      Dubias.stage(x, m.side, false);
    } else if (kind === 'dubias_done') {
      if (m.kind === 'ask') Dubias.asking = null;
      if (!Dubias.data) return;
      if (!(Dubias.data?.history || []).some((r) => r.id === m.id)) Dubias.data?.history.unshift(m);
      // A background check does not take over what is on screen.
      if (!m.auto || !Dubias.show) Dubias.show = m;
      if (!Dubias.built) return;
      const line = byId('dbLine');
      if (line.firstChild && m.kind !== 'paste') {
        clearInterval(Dubias.clock);
        const ok = m.verdict !== 'failed';
        ThoughtLine.draw(line, { label: ok ? 'Done in' : 'Stopped after', busy: false, ms: m.ms || 0, steps: m.rivals?.length ? Contest.all(m).map((x) => ({ text: x.verdict === 'done' ? `${x.provider}: done in ${ThoughtLine.clock(x.ms)}` : `${x.provider}: ${x.note}`, state: x.verdict === 'done' ? 'done' : 'bad' })) : m.kind === 'ask' ? [{ text: 'Sent your prompt', state: 'done' }, { text: ok ? `${m.output.length.toLocaleString()} characters` : m.note, state: ok ? 'done' : 'bad' }]
          : [...(m.samples || []).map((s, i) => ({ text: s.state === 'failed' ? `Answer ${i + 1} failed: ${s.error}` : `Answer ${i + 1}: ${s.count} of ${s.expected} numbers`, state: s.state === 'failed' ? 'bad' : 'done' })), ...(ok && !m.audit?.only ? [{ text: `Compared with ${Dubias.data.engine.count} models`, state: 'done' }] : []), ...(m.checks || []).map((c) => ({ text: `${c.name} · ${c.state}`, state: 'done' }))] });
        line.classList.add('shut');
        Dubias.lineDone = true; Dubias.lineFor = 0;
      }
      Dubias.history();
      Dubias.busy();
      Dubias.result();
    }
  },

  /* ----- the result ----- */
  pick(id) {
    const r = (Dubias.data?.history || []).find((x) => x.id === Number(id));
    if (!r) return;
    Dubias.show = r;
    Dubias.history();
    Dubias.result();
    byId('dbResult').scrollIntoView({ block: 'nearest', behavior: calm.matches ? 'auto' : 'smooth' });
  },
  evidence(r) {
    if (!r.rounds?.length) return '';
    const rows = r.rounds.map((round, i) => {
      const samples = r.samples.slice(3 * i, 3 * i + 3);
      const top = round.top?.[0];
      const score = top?.p == null ? '' : ` (${shown(top.p * 100)}%)`;
      const closest = top ? ` · ${esc(top.name)}${score}` : '';
      const lines = samples.map((s, j) => {
        const usage = s.usage || {};
        const tokens = [['input', 'in'], ['output', 'out'], ['thinking', 'thinking']]
          .filter(([k]) => usage[k] > 0).map(([k, label]) => `${usage[k]} ${label}`).join(', ');
        const numbers = `${s.count} / ${s.expected} numbers`;
        const parts = [s.protocol, s.reported || (r.kind === 'paste' ? 'Pasted answer' : 'ID unavailable'), s.finish,
          s.error || numbers, !s.error && s.accepted === false && `Too few (minimum ${s.minimum})`,
          s.out_of_range > 0 && `${s.out_of_range} out of range`, s.repeated && 'Repeated sequence',
          s.foreign_fields?.length && `Other protocol fields: ${s.foreign_fields.join(', ')}`,
          tokens && `Tokens ${tokens}`, s.ms > 0 && `${s.ms} ms`];
        return `<li><b>${j + 1}</b><span>${esc(parts.filter(Boolean).join(' · '))}</span></li>`;
      }).join('');
      return `<details class="rs-round"${r.rounds.length === 1 || round.verdict === 'failed' ? ' open' : ''}>
        <summary>Round ${i + 1} · ${esc(Dubias.word(round).chip)}${closest}</summary>
        ${round.note && r.rounds.length > 1 ? `<p>${esc(round.note)}</p>` : ''}<ol>${lines}</ol></details>`;
    });
    return `<section class="rs-evidence"><h4>Round details · Bank ${esc(Dubias.day(r.data) || 'unknown')}</h4>${rows.join('')}</section>`;
  },
  result() {
    const box = byId('dbResult');
    if (!box || !onTab('dubias')) return;
    const r = Dubias.asking || Dubias.show;
    box.hidden = !r;
    if (!r) { box._id = 0; return; }
    const w = Dubias.word(r), live = r === Dubias.asking, ask = r.kind === 'ask';
    const again = r.kind === 'verify' ? 'Review plan' : 'Run again';
    const buttons = live ? '' : `<div class="rs-do">${Contest.dead(r) ? '' : '<button type="button" class="btn btn-accent" data-do="copy">Copy picture</button><button type="button" class="btn" data-do="save">Save picture</button>'}${r.kind === 'paste' ? '' : `<button type="button" class="btn btn-ghost" data-do="again">${again}</button>`}${Contest.dead(r) ? '' : `<button type="button" class="rs-hide" data-do="hide" aria-pressed="${Dubias.secret()}"><i class="switch${Dubias.secret() ? ' on' : ''}"></i>Hide my provider in pictures</button>`}</div>`;
    if (ask) {
      const rate = live ? '' : `<div class="rs-rate"><button type="button" data-do="good" aria-pressed="${r.good === true}" aria-label="Good">${exaArt('yes', 64)}<span>Good</span></button><button type="button" data-do="bad" aria-pressed="${r.good === false}" aria-label="Bad">${exaArt('no', 64)}<span>Bad</span></button></div>`;
      const failed = (x) => (x.verdict === 'failed' ? `<p class="rs-bad">${esc(x.note)}</p>` : x.note ? `<p>${esc(x.note)}</p>` : '');
      const name = (x) => `<small>${esc(x.provider)}${x.official ? ' <em>Official</em>' : ''}</small><h3>${esc(x.model)}</h3>`;
      const think = (n) => `<details class="rs-think" id="rsThink${n}" hidden><summary>${live ? 'Thinking' : 'How it was thinking'}${icon('chevron', 14)}</summary><pre></pre></details>`;
      box.innerHTML = r.rivals?.length
        ? `<p class="rs-prompt">${esc(r.prompt)}</p><div class="rs-duo" style="--n:${Contest.all(r).length === 4 ? 2 : Math.min(3, Contest.all(r).length)}">${Contest.all(r).map((x, n) => `<div><div class="rs-stage" id="rsStage${n}"></div><div class="rs-info">${name(x)}<div id="rsFacts${n}">${Dubias.stats(x)}${failed(x)}</div></div>${think(n)}</div>`).join('')}</div>${live ? '' : `<div class="rs-end">${rate}<div><p>Does the one from ${esc(r.provider)} hold up? One drawing is a hint, not proof: every run comes out different.</p>${buttons}</div></div>`}`
        : `<div class="rs-ask"><div class="rs-stage" id="rsStage0"></div><div class="rs-info">${name(r)}<p>${esc(r.prompt)}</p>${live ? '' : Dubias.stats(r)}${failed(r)}${rate}${buttons}</div></div>${think(0)}`;
      Contest.all(r).forEach((x, n) => {
        const busy = live && !x.verdict;
        byId('rsThink' + n).open = busy;
        Dubias.thoughts(x, n, busy);
        Dubias.stage(x, n, busy);
      });
    } else {
      const named = (r.top || []).find((c) => c.id === r.reference);
      box.innerHTML = `<div class="rs"><div class="rs-dial" style="--c:${w.color}"></div>
        <div class="rs-info"><small>${esc(r.provider)}${r.auto ? ', auto' : ''}, ${esc(new Date(r.id).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' }))}</small><h3>${esc(r.model)}</h3><strong style="color:${w.color}">${esc(w.head(r))}</strong><p>${esc(r.note)}</p>${r.reported && r.reported !== r.model ? `<p>The provider's own answers call it <b>${esc(r.reported)}</b>.</p>` : ''}${buttons}</div>
        <div class="rs-exa${Dubias.duo(r) ? ' two' : ''}">${Dubias.duo(r) ? `<img src="${Dubias.duo(r)}" alt="">` : exaArt(w.face, 132)}</div></div>
        ${r.top?.length ? `<div class="rs-list"><h4>Closest matches</h4>${r.top.map((c) => `<div${c === named ? ' class="me"' : ''}>${brandIcon(modelFamily(c.id).id, 16)}<span>${esc(c.name)}</span><small>${esc(c.family)}</small><u><b style="transform:scaleX(${c.p || 0})"></b></u><em>${c.p == null ? '-' : shown(c.p * 100) + '%'}</em></div>`).join('')}</div>` : ''}
        ${Audit.report(r)}
        ${Dubias.evidence(r)}
        ${r.verdict === 'failed' || r.audit?.only ? '' : '<div class="rs-foot"><button type="button" class="rs-thumb" data-do="open" aria-label="Open the picture"><img alt=""></button><p>Percentages compare models in this reference bank. A high score cannot prove which model served the request. The picture summarizes the fingerprint only.</p></div>'}`;
      const dial = box.querySelector('.rs-dial');
      if (r.audit?.only) {
        dial.classList.add('rs-round-count');
        dial.innerHTML = `<b>${r.checks?.length || 0}</b><span>Observations</span>`;
        box.querySelectorAll('[data-do]:not([data-do=again])').forEach((b) => b.remove());
      } else if (r.planned_rounds > 1) {
        dial.classList.add('rs-round-count');
        dial.innerHTML = `<b>${r.rounds.length} / ${Number(r.planned_rounds)}</b><span>Rounds run</span>`;
      } else {
        CometDial.run(dial, r.percent == null ? null : r.percent * 100);
      }
    }
    if (!live && r.verdict !== 'failed' && !ask && !r.audit?.only) Dubias.picture(r).then((b) => { const img = box.querySelector('.rs-thumb img'); if (img && Dubias.show?.id === r.id) img.src = b.url; }).catch(() => {});
  },
  thoughts(x, n, busy) {
    const box = byId('rsThink' + n);
    if (!box) return;
    // Until it starts drawing, the thinking fills the stage itself.
    box.hidden = !x.thinking || (busy && !x.output);
    const pre = box.querySelector('pre');
    pre.textContent = x.thinking || '';
    if (busy) pre.scrollTop = 1e6;
  },
  /* What the test cost and how fast it was. Only what the provider reported. */
  facts(r) {
    const u = r.usage || {}, out = [], writing = r.ms - (r.first_ms || 0);
    if (r.effort) out.push(['Effort', { low: 'Low', medium: 'Medium', high: 'High', xhigh: 'Max' }[r.effort]]);
    if (r.ms) out.push(['Time', ThoughtLine.clock(r.ms)]);
    if (r.first_ms) out.push(['First word', ThoughtLine.clock(r.first_ms)]);
    if (u.output) out.push(['Tokens written', u.output.toLocaleString()]);
    if (u.thinking) out.push(['For thinking', u.thinking.toLocaleString()]);
    if (u.output > (u.thinking || 0) && writing > 500) out.push(['Speed', Math.round((u.output - (u.thinking || 0)) / writing * 1000) + ' tokens/s']);
    return out;
  },
  stats: (r) => { const f = Dubias.facts(r); return f.length && r.verdict === 'done' ? `<dl class="rs-facts">${f.map(([k, v]) => `<div><dt>${k}</dt><dd>${v}</dd></div>`).join('')}</dl>` : ''; },
  /* A model's drawing runs in a locked frame: no scripts, no network. */
  frame() {
    const f = document.createElement('iframe');
    f.setAttribute('sandbox', 'allow-same-origin');
    f.title = 'The drawing';
    f.srcdoc = `<!doctype html><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src data:"><style>html,body{height:100%;margin:0;overflow:hidden;background:#fff}body{display:grid;place-items:center}svg{width:100%;height:100%;max-width:100%;max-height:100%}</style><body></body>`;
    return f;
  },
/* Models often mention <svg> in their explanation too, so take the largest real
     drawing and not the last mention. A drawing still being written has no end yet. */
  drawing(text) {
    let best = '';
    for (const m of text.matchAll(/<svg(?=[\s>])[^>]*>/gi)) {
      let depth = 0, end = -1;
      const tags = /<(\/?)svg(?=[\s>])[^>]*>/gi;
      tags.lastIndex = m.index;
      for (let t; (t = tags.exec(text));) {
        depth += t[1] ? -1 : t[0].endsWith('/>') ? 0 : 1;
        if (!depth) { end = tags.lastIndex; break; }
      }
      const art = text.slice(m.index, end < 0 ? undefined : end);
      // Without an end it only counts when shapes follow right after.
      if (end < 0 && !/^<svg[^>]*>\s*(<|$)/i.test(art)) continue;
      if (art.length > best.length) best = art;
    }
    return best;
  },
  /* Without a viewBox a drawing would be cropped to its corner. */
  fit(svg) {
    if (svg && !svg.getAttribute('viewBox')) svg.setAttribute('viewBox', `0 0 ${parseFloat(svg.getAttribute('width')) || 800} ${parseFloat(svg.getAttribute('height')) || 600}`);
    return svg;
  },
  stage(x, n, live) {
    const host = byId('rsStage' + n), text = x.output || '', art = Dubias.drawing(text);
    if (!host) { if (live && onTab('dubias')) Dubias.result(); return; }
    if (!art) { if (!host.querySelector('pre')) host.innerHTML = '<pre></pre>'; const pre = host.firstChild; pre.textContent = text || (live ? x.thinking || 'Waiting for the model...' : 'No answer.'); pre.scrollTop = 1e6; return; }
    let f = host.querySelector('iframe');
    const put = () => { const b = f.contentDocument?.body; if (b) { b.innerHTML = Dubias.drawing(f._text); Dubias.fit(b.querySelector('svg')); } };
    if (!f) { f = Dubias.frame(); f._text = text; f.onload = put; host.replaceChildren(f); return; }
    f._text = text;
    if (!live || !f._at || Date.now() - f._at > 350) { f._at = Date.now(); put(); }
  },
  async act(a) {
    const r = Dubias.show;
    if (!r) return;
    if (a === 'good' || a === 'bad') {
      const v = a === 'good';
      r.good = r.good === v ? null : v;
      Dubias.blobs.delete(r.id);
      byId('dbResult').querySelectorAll('.rs-rate button').forEach((b) => b.setAttribute('aria-pressed', r.good === (b.dataset.do === 'good')));
      Dubias.history();
      post('/_api/dubias/rate', { id: r.id, good: r.good });
    } else if (a === 'hide') {
      Dubias.hide = !Dubias.hide;
      try { localStorage.setItem('exo.hide', Dubias.hide ? '1' : ''); } catch { /* until closed */ }
      Dubias.blobs.clear();
      const b = byId('dbResult').querySelector('.rs-hide');
      b.setAttribute('aria-pressed', Dubias.hide);
      b.firstChild.classList.toggle('on', Dubias.hide);
      const img = byId('dbResult').querySelector('.rs-thumb img');
      if (img) img.src = (await Dubias.picture(r)).url;
    } else if (a === 'copy') {
      try {
        // The picture is handed over as a promise, so the click still counts.
        await navigator.clipboard.write([new ClipboardItem({ 'image/png': Dubias.picture(r).then((b) => b.blob) })]);
        toast('Picture copied. Paste it anywhere.');
      } catch { toast('Clipboard copy was blocked. Use Save picture instead.'); }
    } else if (a === 'save') {
      const b = await Dubias.picture(r), name = `dubias-${r.model}${r.rivals?.length ? '-vs-' + (r.rivals.length > 1 ? r.rivals.length + '-others' : Dubias.who(r.rivals[0])) : ''}-${new Date(r.id).toISOString().slice(0, 16)}`;
      try {
        const d = await (await fetch('/_api/dubias/image?name=' + encodeURIComponent(name), { method: 'POST', headers: { 'Content-Type': 'image/png' }, body: b.blob })).json();
        toast(d.ok ? 'Saved to Downloads, in Exo reports' : d.message);
      } catch { toast('Exo did not answer. Is it still running?'); }
    } else if (a === 'open') {
      byId('dbPic').querySelector('img').src = (await Dubias.picture(r)).url;
      byId('dbPic').showModal();
    } else if (a === 'again') {
      if (r.kind === 'ask') { Dubias.mode = 'ask'; byId('dbPrompt').value = r.prompt; byId('dbEffort').value = r.effort || ''; Contest.set(Contest.all(r).map(({ pid, model }) => ({ pid, model }))); Dubias.paint(); Dubias.ghost(); Contest.send(); return; }
      Dubias.mode = 'verify';
      Dubias.pid = r.pid;
      Dubias.picked = new Set([r.model]);
      byId('dbFind').value = '';
      Dubias.paint();
      byId('dbPlan').open = true;
      byId('view-dubias').firstChild.scrollTo({ top: 0, behavior: calm.matches ? 'auto' : 'smooth' });
    }
  },

  /* ----- paste answers ----- */
  async prompts() {
    const d = await post('/_api/dubias/prompts');
    if (!d.ok) { toast(d.message); return; }
    Dubias.asks = d.prompts;
    byId('dbPaste').innerHTML = d.prompts.map((p, i) => `<div><div class="db-h"><b>Prompt ${i + 1}</b><button type="button" class="btn btn-sm" data-copy="${i}">Copy prompt</button></div><p title="${esc(p.prompt)}">${esc(p.prompt)}</p><textarea rows="3" placeholder="Paste the answer" aria-label="Answer ${i + 1}" spellcheck="false"></textarea><small></small></div>`).join('');
    Dubias.count();
  },
  count() {
    let good = 0;
    byId('dbPaste').querySelectorAll('textarea').forEach((t, i) => {
      const want = Dubias.asks[i].expected_count, minimum = Math.max(80, Math.ceil(want * 0.55));
      const n = t.value.split(/\p{L}+/u).reduce((best, run) => Math.max(best, (run.match(/\d+/g) || []).filter((x) => x >= 1 && x <= 355).length), 0);
      if (n >= minimum) good++;
      setText(t.nextElementSibling, !t.value.trim() ? `Should hold ${want} numbers` : n < minimum ? `${n} numbers found, needs at least ${minimum}` : `${n} of ${want} numbers`);
      t.nextElementSibling.className = t.value.trim() && n < minimum ? 'low' : '';
    });
    byId('dbScore').disabled = !good;
  },
  async score() {
    if (!byId('dbCutoff').reportValidity()) return;
    const model = byId('dbName').value.trim();
    if (!model) { toast('Type which model it says it is'); byId('dbName').focus(); return; }
    const b = byId('dbScore');
    b.disabled = true;
    const replies = [...byId('dbPaste').querySelectorAll('textarea')].map((t, i) => ({ text: t.value, expected_count: Dubias.asks[i].expected_count })).filter((x) => x.text.trim());
    const d = await post('/_api/dubias/score', { model, source: byId('dbFrom').value, replies, threshold: Number(byId('dbCutoff').value) });
    b.disabled = false;
    if (!d.ok) toast(d.message);
  },

  /* ----- prompt test ----- */
  /* The maker's own API, not a relay. The engine checks the same addresses for the report. */
  official: (p) => { try { return ['api.openai.com', 'api.anthropic.com', 'generativelanguage.googleapis.com', 'api.x.ai', 'api.deepseek.com', 'api.moonshot.ai', 'api.moonshot.cn', 'open.bigmodel.cn', 'api.z.ai', 'dashscope.aliyuncs.com', 'dashscope-intl.aliyuncs.com', 'api.mistral.ai', 'api.minimax.io', 'api.minimaxi.com'].includes(new URL(p.base_url).hostname); } catch { return false; } },
  menu(kind, q = '') {
    const box = byId('dbMenu');
    if (!box) return;
    box.dataset.kind = kind;
    box.hidden = !kind;
    if (!kind) return;
    q = q.toLowerCase();
    box.innerHTML = PROMPTS.map((p, i) => [p, i]).filter(([p]) => p[0].startsWith(q)).map(([p, i], n) => `<button type="button" data-i="${i}"${n ? '' : ' class="on"'}><kbd>/${p[0]}</kbd><span>${esc(p[1])}</span></button>`).join('') || '<p>No idea with that name.</p>';
    box.querySelector('.on')?.scrollIntoView({ block: 'nearest' });
  },
  /* ----- the picture ----- */
  async picture(r) {
    const old = Dubias.blobs.get(r.id);
    if (old) return old;
    const job = Dubias.paintPicture(r).then((blob) => ({ blob, url: URL.createObjectURL(blob) }));
    Dubias.blobs.set(r.id, job);
    job.catch(() => Dubias.blobs.delete(r.id));
    if (Dubias.blobs.size > 12) { const [k, v] = Dubias.blobs.entries().next().value; Dubias.blobs.delete(k); v.then((x) => URL.revokeObjectURL(x.url), () => {}); }
    return job;
  },
  image: (src) => new Promise((ok, no) => { const i = new Image(); i.onload = () => ok(i); i.onerror = no; i.src = src; }),
  /* A shared picture can leave out whose relay it was. The maker's own API is never a secret. */
  /* A model check with a clear answer is celebrated, or not, by two. */
  duo: (r) => (!mascotHidden() && r.kind !== 'ask' && (r.verdict === 'real' || r.verdict === 'fake') ? `/_ui/exa/duo_${r.verdict}.webp` : ''),
  secret: () => Dubias.hide === true,
  who: (r) => (Dubias.secret() && !r.official ? 'Private provider' : r.provider),
  async paintPicture(r) {
    const ask = r.kind === 'ask', w = Dubias.word(r), duo = !!r.rivals?.length, at = Contest.layout(duo ? r.rivals.length + 1 : 2), W = duo ? at.W : 1200, H = duo ? at.H : ask ? 800 : 720, k = 2, cv = document.createElement('canvas'), c = cv.getContext('2d');
    cv.width = W * k; cv.height = H * k; c.scale(k, k);
    const face = "'Segoe UI Variable Display','Segoe UI',system-ui,sans-serif";
    const text = (s, x, y, size, color, { weight = 400, max = 1e4, align = 'left', min = size } = {}) => {
      s = String(s); c.textAlign = align; c.fillStyle = color;
      do { c.font = `${weight} ${size}px ${face}`; } while (c.measureText(s).width > max && --size >= min);
      if (c.measureText(s).width > max) { while (s && c.measureText(s + '...').width > max) s = s.slice(0, -1); s += '...'; }
      c.fillText(s, x, y);
      return c.measureText(s).width;
    };
    const wrap = (s, x, y, size, color, max, lines, gap) => {
      c.font = `400 ${size}px ${face}`; c.textAlign = 'left'; c.fillStyle = color;
      let row = '', n = 0;
      const words = String(s).split(/\s+/);
      for (let i = 0; i < words.length; i++) {
        const next = row ? row + ' ' + words[i] : words[i];
        if (c.measureText(next).width <= max || !row) { row = next; continue; }
        if (++n === lines) { text(row + ' ' + words.slice(i).join(' '), x, y, size, color, { max }); return y + gap; }
        c.fillText(row, x, y); y += gap; row = words[i];
      }
      c.fillText(row, x, y);
      return y + gap;
    };
    const box = (x, y, a, b, rad, fill, line) => { c.beginPath(); c.roundRect(x, y, a, b, rad); c.fillStyle = fill; c.fill(); if (line) { c.strokeStyle = line; c.lineWidth = 1; c.stroke(); } };
    c.fillStyle = '#0a0a0a'; c.fillRect(0, 0, W, H);
    // Exo's glow along the bottom edge.
    for (let x = 0; x < W; x += 7) {
      const h = 34 + 46 * (0.5 + 0.5 * Math.sin(x * 0.011 + 0.8)) * (0.6 + 0.4 * Math.sin(x * 0.031)), g = c.createLinearGradient(0, H, 0, H - h);
      g.addColorStop(0, 'rgba(139,92,246,.75)'); g.addColorStop(1, 'rgba(139,92,246,0)');
      c.fillStyle = g; c.fillRect(x, H - h, 4, h);
    }
    const [logo, exa] = await Promise.all([Dubias.image('/icon.png?v=2.0.1').catch(() => null), mascotHidden() ? null : Dubias.image(Dubias.duo(r) || exaSrc(w.face))]);
    if (logo) { c.save(); c.beginPath(); c.roundRect(56, 44, 40, 40, 10); c.clip(); c.drawImage(logo, 56, 44, 40, 40); c.restore(); }
    text('Exo Switch', 110, 71, 22, '#fafafa', { weight: 600 });
    text(`${ask ? 'Prompt test' : 'Dubias model test'}, ${Dubias.day(r.id)}`, W - 56, 70, 17, '#a3a3a3', { align: 'right' });
    const drawn = async (x, bx, by, bw, bh) => {
      box(bx, by, bw, bh, 20, '#ffffff');
      try {
        const doc = new DOMParser().parseFromString(Dubias.drawing(x.output || ''), 'text/html').querySelector('svg');
        doc.querySelectorAll('script,foreignObject').forEach((e) => e.remove());
        Dubias.fit(doc);
        doc.setAttribute('width', bw * 2); doc.setAttribute('height', bh * 2);
        const img = await Dubias.image('data:image/svg+xml;charset=utf-8,' + encodeURIComponent(new XMLSerializer().serializeToString(doc)));
        c.save(); c.beginPath(); c.roundRect(bx, by, bw, bh, 20); c.clip(); c.drawImage(img, bx, by, bw, bh); c.restore();
      } catch { wrap(x.output || (Dubias.who(x) === x.provider ? x.note : '') || 'No answer', bx + 28, by + 44, 18, '#262626', bw - 56, Math.floor((bh - 60) / 27), 27); }
    };
    if (duo) {
      await Contest.paint(r, { c, text, wrap, box, drawn, exa, w, at });
    } else if (ask) {
      await drawn(r, 56, 112, 640, 560);
      text(Dubias.who(r), 736, 148, 18, '#a3a3a3', { max: 408 });
      text(r.model, 736, 190, 34, '#fafafa', { weight: 600, max: 408, min: 20 });
      const y = wrap(r.prompt, 736, 230, 19, '#d4d4d4', 408, 5, 28);
      Dubias.facts(r).filter(([n]) => n !== 'First word').slice(0, 4).forEach(([n, v], i) => { const x = 736 + (i % 2) * 204, at = Math.max(y + 14, 300) + Math.floor(i / 2) * 50; text(n, x, at, 15, '#a3a3a3'); text(v, x, at + 23, 19, '#fafafa', { weight: 600, max: 196 }); });
      if (exa) c.drawImage(exa, 766, 424, 243, 260);
      if (r.good != null) text(r.good ? 'Good' : 'Bad', 1026, 520, 34, w.color, { weight: 700 });
    } else {
      // Dial
      const cx = 186, cy = 250, R = 108, a0 = 110 * Math.PI / 180, p = r.percent;
      c.lineCap = 'round'; c.lineWidth = 9;
      c.strokeStyle = 'rgba(255,255,255,.14)'; c.beginPath(); c.arc(cx, cy, R, a0, a0 + 320 * Math.PI / 180); c.stroke();
      for (let i = 0; i <= 40; i++) { const a = a0 + i * 8 * Math.PI / 180, q = i % 5 ? 4 : 9; c.lineWidth = i % 5 ? 1.5 : 2.5; c.strokeStyle = i % 5 ? 'rgba(255,255,255,.2)' : 'rgba(255,255,255,.42)'; c.beginPath(); c.moveTo(cx + Math.cos(a) * (R - 16 - q), cy + Math.sin(a) * (R - 16 - q)); c.lineTo(cx + Math.cos(a) * (R - 16), cy + Math.sin(a) * (R - 16)); c.stroke(); }
      if (p != null) {
        const a1 = a0 + p * 320 * Math.PI / 180;
        c.lineWidth = 9; c.strokeStyle = w.color; c.beginPath(); c.arc(cx, cy, R, a0, Math.max(a0 + 0.001, a1)); c.stroke();
        c.fillStyle = w.color; c.beginPath(); c.arc(cx + Math.cos(a1) * R, cy + Math.sin(a1) * R, 13, 0, 7); c.fill();
      }
      text(r.planned_rounds > 1 ? String(r.rounds.length) : p == null ? '?' : shown(p * 100) + '%', cx, cy + 19, 54, '#fafafa', { weight: 600, align: 'center' });
      text(r.planned_rounds > 1 ? 'rounds' : p == null ? 'not measured' : r.verdict === 'unlisted' ? 'fits the closest' : 'fits this model', cx, cy + 46, 16, '#a3a3a3', { align: 'center' });
      // Verdict
      text(Dubias.who(r), 350, 166, 19, '#a3a3a3', { max: 540 });
      const two = !!Dubias.duo(r), room = two ? 470 : 540;
      text(r.model, 350, 212, 42, '#fafafa', { weight: 600, max: room, min: 22 });
      text(w.head(r), 350, 260, 32, w.color, { weight: 600, max: room, min: 18 });
      wrap(r.note, 350, 298, 19, '#d4d4d4', two ? 330 : 540, 3, 27);
      // Closest matches
      const top = (r.top || []).slice(0, 5), y0 = 408;
      box(56, y0, 640, 52 + 5 * 34, 18, '#171717', 'rgba(255,255,255,.08)');
      const multi = r.planned_rounds > 1;
      text(multi ? r.rounds.length > 5 ? 'Closest match · first 5 rounds' : 'Closest match per round' : 'Closest matches', 80, y0 + 32, 17, '#a3a3a3');
      const entries = multi ? r.rounds.map((round, i) => ({ name: `${i + 1}. ${round.top?.[0]?.name || Dubias.word(round).chip}`, p: round.top?.[0]?.p })) : top;
      entries.slice(0, 5).forEach((m, i) => {
        const y = y0 + 64 + i * 34;
        text(m.name, 80, y + 4, 18, i ? '#d4d4d4' : '#fafafa', { weight: i ? 400 : 600, max: 280 });
        box(376, y - 5, 230, 7, 4, 'rgba(255,255,255,.1)');
        if (m.p) box(376, y - 5, Math.max(4, 230 * m.p), 7, 4, i ? '#737373' : w.color);
        text(m.p == null ? '-' : shown(m.p * 100) + '%', 672, y + 4, 18, '#fafafa', { align: 'right' });
      });
      // The fingerprint itself: how often each number from 1 to 355 was written.
      box(716, y0, 428, 52 + 5 * 34, 18, '#171717', 'rgba(255,255,255,.08)');
      text('Fingerprint', 740, y0 + 32, 17, '#a3a3a3');
      const seen = new Array(356).fill(0);
      (r.samples || []).forEach((s) => (s.numbers || []).forEach((n) => { seen[n]++; }));
      const peak = Math.max(1, ...seen), total = seen.reduce((a, b) => a + b, 0);
      for (let n = 1; n <= 355; n++) { const i = n - 1, x = 740 + (i % 36) * 10.6, y = y0 + 50 + Math.floor(i / 36) * 13.2; c.globalAlpha = 0.1 + 0.9 * Math.sqrt(seen[n] / peak); box(x, y, 8.4, 10.6, 2.5, seen[n] ? '#a78bfa' : '#737373'); c.globalAlpha = 1; }
      text(`${total} numbers it wrote, 1 to 355`, 740, y0 + 204, 15, '#a3a3a3');
      // In front of the cards: the pair sits on their upper edge and runs off the side.
      if (exa && Dubias.duo(r)) { const h = r.verdict === 'real' ? 240 : 270, wide = h * exa.width / exa.height; c.drawImage(exa, W - wide, 422 - h, wide, h); }
      else if (exa) c.drawImage(exa, 890, 98, 278, 297);
    }
    text(duo ? '' : ask ? 'Made with Exo Switch' : 'Fingerprints by Dubias, lm.ikale.io. Fit among known models, not proof.', 56, H - 34, 15, '#e5e5e5');
    text('github.com/Exortal/exo-switch', W - 56, H - 34, 15, '#e5e5e5', { align: 'right' });
    return new Promise((ok, no) => cv.toBlob((b) => (b ? ok(b) : no(new Error('picture'))), 'image/png'));
  },
};
