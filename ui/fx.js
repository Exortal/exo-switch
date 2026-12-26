/* Dashboard components. No framework and no build step; index.html calls these.
   Interaction ideas adapted from React Bits (David Haz, MIT + Commons Clause):
   Magic Bento, Activity Ribbon, Animated List, Agent Relay, Context Meter,
   Key Reveal, Branched Menu, Magnet, Call Chip. See THIRD_PARTY_NOTICES.md. */
'use strict';

const byId = (id) => document.getElementById(id);
const reduced = matchMedia('(prefers-reduced-motion: reduce)');
const calm = { get matches() { return reduced.matches || !Look.state.motion; } };
const SVG_NS = 'http://www.w3.org/2000/svg';
const onTab = (name) => document.body.dataset.tab === name && !document.hidden;

function svg(tag, attrs, parent) {
  const el = document.createElementNS(SVG_NS, tag);
  for (const k in attrs) el.setAttribute(k, attrs[k]);
  if (parent) parent.appendChild(el);
  return el;
}
/* Replace markup only when it changed, so idle updates cost nothing. */
function setHtml(el, html) {
  if (!el || el._html === html) return false;
  el._html = html;
  el.innerHTML = html;
  return true;
}
function setText(el, text) {
  if (el && el.textContent !== text) el.textContent = text;
}
const ICON = {
  eye: '<path d="M2 12s3.6-6.5 10-6.5S22 12 22 12s-3.6 6.5-10 6.5S2 12 2 12Z"/><circle cx="12" cy="12" r="2.8"/>',
  copy: '<rect x="8.5" y="8.5" width="11.5" height="11.5" rx="3"/><path d="M15.5 8.5V7a3 3 0 0 0-3-3H7a3 3 0 0 0-3 3v5.5a3 3 0 0 0 3 3h1.500"/>',
  key: '<circle cx="8" cy="15.500" r="4.200"/><path d="m11 12.500 8-8m-3 3 2.500 2.500"/>',
  x: '<path d="m6 6 12 12M18 6 6 18"/>',
  check: '<path d="m5 12.500 4.500 4.500L19 7.500"/>',
  bolt: '<path d="M13 3 5 13.500h6L10.500 21 19 10.500h-6z"/>',
  retry: '<path d="M19.500 12a7.500 7.500 0 1 1-2.300-5.400M19.500 3.500v4h-4"/>',
  chevron: '<path d="m7 10 5 5 5-5"/>',
  select: '<path d="m3.500 6.200 1.600 1.600 2.600-2.600"/><path d="m3.500 15.700 1.600 1.600 2.600-2.600"/><path d="M11.500 6.500h9M11.500 16h9"/>',
};
const icon = (name, size = 16) =>
  `<svg viewBox="0 0 24 24" width="${size}" height="${size}" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${ICON[name]}</svg>`;

/* ---------- Magnet: element leans toward a nearby pointer ---------- */
const Magnet = (() => {
  const items = [];
  let raf = 0, px = -1e4, py = -1e4;
  function frame() {
    raf = 0;
    let moving = false;
    for (const m of items) {
      const r = m.host.getBoundingClientRect();
      const dx = px - (r.left + r.width / 2), dy = py - (r.top + r.height / 2);
      const out = Math.hypot(Math.max(0, Math.abs(dx) - r.width / 2), Math.max(0, Math.abs(dy) - r.height / 2));
      const pull = r.width && out < m.reach ? 1 - out / m.reach : 0;
      const clamp = (v) => Math.max(-m.max, Math.min(m.max, v));
      const tx = clamp(dx * 0.35) * pull, ty = clamp(dy * 0.35) * pull;
      m.x += (tx - m.x) * 0.2;
      m.y += (ty - m.y) * 0.2;
      if (Math.abs(tx - m.x) + Math.abs(ty - m.y) > 0.05) moving = true;
      else { m.x = tx; m.y = ty; }
      m.inner.style.transform = m.x || m.y ? `translate3d(${m.x.toFixed(2)}px,${m.y.toFixed(2)}px,0)` : '';
    }
    if (moving) raf = requestAnimationFrame(frame);
  }
  const wake = () => { if (!raf) raf = requestAnimationFrame(frame); };
  return {
    attach(host, { reach = 26, max = 5 } = {}) {
      if (calm.matches) return;
      if (!items.length) {
        addEventListener('pointermove', (e) => {
          // The magnets sit in the bottom left corner; ignore movement elsewhere.
          const near = (x, y) => x < 220 && y > innerHeight - 120;
          const was = near(px, py);
          px = e.clientX; py = e.clientY;
          if (was || near(px, py)) wake();
        }, { passive: true });
        document.documentElement.addEventListener('pointerleave', () => { px = py = -1e4; wake(); });
      }
      items.push({ host, inner: host.firstElementChild, reach, max, x: 0, y: 0 });
    },
  };
})();

/* ---------- Bento: edge light follows the pointer, wave on click ---------- */
const Bento = {
  attach(root) {
    let raf = 0, x = 0, y = 0;
    const cards = () => root.querySelectorAll('.card');
    root.addEventListener('pointermove', (e) => {
      x = e.clientX; y = e.clientY;
      raf ||= requestAnimationFrame(() => {
        raf = 0;
        for (const c of cards()) {
          const r = c.getBoundingClientRect();
          c.style.setProperty('--mx', `${x - r.left}px`);
          c.style.setProperty('--my', `${y - r.top}px`);
        }
        root.classList.add('lit');
      });
    }, { passive: true });
    root.addEventListener('pointerleave', () => root.classList.remove('lit'));
    root.addEventListener('pointerdown', (e) => {
      const card = e.target.closest('.card.tap');
      if (!card || calm.matches) return;
      const ring = document.createElement('i');
      ring.className = 'card-wave';
      card.appendChild(ring);
      ring.animate([{ '--wr': '0px', opacity: 1 }, { '--wr': `${card.offsetWidth * 1.3}px`, opacity: 0 }],
        { duration: 800, easing: 'cubic-bezier(.2,.7,.3,1)' }).onfinish = () => ring.remove();
    });
  },
};

/* ---------- Model families: icon and name from the model id ---------- */
const FAMILIES = [
  ['deepseek', 'DeepSeek', /deepseek/], ['openrouter', 'OpenRouter', /^openrouter\//],
  ['openai', 'OpenAI', /gpt|chatgpt|codex|(^|[/-])o[1-9](-|$)|dall-?e|whisper|(^|\/)tts-|text-embedding-(3|ada)|sora|davinci|omni-moderation/],
  ['claude', 'Claude', /claude|anthropic/], ['gemma', 'Gemma', /gemma/], ['gemini', 'Gemini', /gemini|imagen|veo-|learnlm|nano-banana/],
  ['grok', 'Grok', /grok/], ['qwen', 'Qwen', /qwen|qwq|qvq|tongyi|wan-?[0-9]/], ['meta', 'Llama', /llama/],
  ['mistral', 'Mistral', /mi[sx]tral|codestral|devstral|magistral|ministral|pixtral|voxtral/], ['kimi', 'Kimi', /kimi|moonshot/],
  ['zhipu', 'GLM', /(^|[/-])(chat)?glm|zhipu|cogview|cogvideo/], ['minimax', 'MiniMax', /minimax|abab|hailuo/],
  ['doubao', 'Doubao', /doubao|seed-|seedream|seedance|bytedance/], ['hunyuan', 'Hunyuan', /hunyuan/], ['wenxin', 'ERNIE', /ernie|wenxin/],
  ['yi', 'Yi', /(^|\/)yi-/], ['stepfun', 'StepFun', /(^|\/)step-/], ['cohere', 'Cohere', /command-(r|a)|cohere|(^|\/)c4ai|aya-/],
  ['perplexity', 'Perplexity', /sonar|perplexity|pplx/], ['nvidia', 'NVIDIA', /nemotron|nvidia/], ['microsoft', 'Microsoft', /(^|\/)phi-|(^|\/)mai-|wizardlm/],
  ['nova', 'Amazon Nova', /(^|[/.])nova-|amazon/], ['baichuan', 'Baichuan', /baichuan/], ['internlm', 'InternLM', /internlm|internvl/],
  ['flux', 'FLUX', /flux/], ['midjourney', 'Midjourney', /midjourney|(^|\/)mj[-_]/], ['suno', 'Suno', /suno/], ['stability', 'Stability', /stable-|sdxl|(^|\/)sd3/],
  ['kling', 'Kling', /kling/], ['vidu', 'Vidu', /vidu/], ['xiaomimimo', 'MiMo', /mimo/], ['spark', 'Spark', /spark-|iflytek/],
];
const familyCache = new Map();
function modelFamily(id) {
  let f = familyCache.get(id);
  if (!f) {
    const m = String(id).toLowerCase();
    const hit = FAMILIES.find((x) => x[2].test(m));
    f = hit ? { id: hit[0], name: hit[1] } : { id: 'other', name: 'Other' };
    familyCache.set(id, f);
  }
  return f;
}
const brandIcon = (family, size = 16) => (family === 'other'
  ? `<svg class="brand-i" viewBox="0 0 24 24" width="${size}" height="${size}" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round" aria-hidden="true"><path d="m12 3 8 4.500v9L12 21l-8-4.500v-9zM4 7.500l8 4.500 8-4.500M12 12v9"/></svg>`
  : `<svg class="brand-i" width="${size}" height="${size}" fill="currentColor" aria-hidden="true"><use href="/_ui/brands.svg#${family}"/></svg>`);
const modelLabel = (id, size = 14) => (id ? `<span class="mlabel">${brandIcon(modelFamily(id).id, size)}<span>${esc(id)}</span></span>` : '-');

/* ---------- Animated list: rows pop in on scroll, arrow keys move ---------- */
const AnimatedList = {
  attach(list, itemSelector, pick) {
    const show = new IntersectionObserver((entries) => {
      let i = 0;
      for (const e of entries) {
        if (!e.isIntersecting) continue;
        show.unobserve(e.target);
        e.target.style.setProperty('--d', `${Math.min(i++, 12) * 18}ms`);
        e.target.classList.add('in');
      }
    }, { root: list, rootMargin: '30px' });
    const watch = () => list.querySelectorAll(`${itemSelector}:not(.in)`).forEach((el) => show.observe(el));
    const fade = () => {
      list.classList.toggle('more-up', list.scrollTop > 4);
      list.classList.toggle('more-down', list.scrollTop + list.clientHeight < list.scrollHeight - 4);
    };
    new MutationObserver(() => { watch(); fade(); }).observe(list, { childList: true, subtree: true });
    new ResizeObserver(fade).observe(list);
    list.addEventListener('scroll', fade, { passive: true });
    list.addEventListener('keydown', (e) => {
      const step = { ArrowDown: 1, ArrowUp: -1 }[e.key];
      const at = e.target.closest(itemSelector);
      if (!at) return;
      if (e.key === 'Enter' || e.key === ' ') {
        if (e.target !== at) return;
        e.preventDefault();
        pick(at);
      } else if (step) {
        e.preventDefault();
        const all = [...list.querySelectorAll(itemSelector)].filter((el) => el.offsetParent);
        const next = all[all.indexOf(at) + step];
        if (next) { next.focus(); pick(next); }
      }
    });
    watch();
  },
};

/* ---------- Branched menu: groups on a trunk, a line drawn to the pick ---------- */
const BranchedMenu = (() => {
  const ROW = 40, PAD = 4, X = 9, R = 8, END = 22;
  const y = (k) => PAD + k * ROW + ROW / 2;
  const reach = (k) => `M${X} 0V${y(k) - R}a${R} ${R} 0 0 0 ${R} ${R}H${END}`;
  const closed = new Set(['nokey']);
  let touched = false;

  function render(list, groups, selected, rowHtml) {
    // With nothing set up yet, the "no key" group is the one that matters.
    if (!touched) {
      if (groups.some((g) => !['nokey', 'use'].includes(g.id))) closed.add('nokey');
      else closed.delete('nokey');
    }
    const html = groups.map((g) => {
      const open = !closed.has(g.id);
      const h = PAD * 2 + g.items.length * ROW;
      const base = g.items.map((_, k) => `<path d="M${X} ${y(k) - R}a${R} ${R} 0 0 0 ${R} ${R}H${END}"/>`).join('');
      return `<section class="bm" data-group="${g.id}" ${open ? 'data-open' : ''}>
        <button class="bm-head" type="button" aria-expanded="${open}"><span>${g.label}</span><span class="bm-n">${g.items.length}</span>${icon('chevron', 14)}</button>
        <div class="bm-body"><div class="bm-fold" ${open ? '' : 'inert'}><div class="bm-tree" style="height:${h}px">
          <svg width="${END}" height="${h}" aria-hidden="true"><path d="M${X} 0V${y(g.items.length - 1) - R}"/>${base}<path class="bm-reach" pathLength="1"/></svg>
          ${g.items.map(rowHtml).join('')}
        </div></div></div></section>`;
    }).join('');
    setHtml(list, html);
    select(list, selected);
  }
  function select(list, id) {
    for (const row of list.querySelectorAll('.prow')) {
      const on = row.dataset.pid === id;
      row.classList.toggle('selected', on);
      row.tabIndex = on ? 0 : -1;
      row.setAttribute('aria-current', on);
    }
    if (!list.querySelector('.prow.selected')) list.querySelector('.prow')?.setAttribute('tabindex', '0');
    for (const s of list.querySelectorAll('.bm')) {
      const k = [...s.querySelectorAll('.prow')].findIndex((r) => r.dataset.pid === id);
      const line = s.querySelector('.bm-reach');
      s.classList.toggle('has-pick', k >= 0);
      if (k >= 0 && line.dataset.k !== String(k)) {
        line.dataset.k = k;
        line.setAttribute('d', reach(k));
        if (!calm.matches) line.animate([{ strokeDashoffset: 1 }, { strokeDashoffset: 0 }], { duration: 380, easing: 'cubic-bezier(.23,1,.32,1)' });
      } else if (k < 0) delete line.dataset.k;
    }
  }
  function toggle(head) {
    const s = head.closest('.bm');
    const open = s.toggleAttribute('data-open');
    touched = true;
    if (open) closed.delete(s.dataset.group); else closed.add(s.dataset.group);
    head.setAttribute('aria-expanded', open);
    s.querySelector('.bm-fold').inert = !open;
    s.closest('.provider-list')._html = null;
  }
  return { render, select, toggle };
})();

/* ---------- Batch: scan, test or remove several providers at once ---------- */
const Batch = {
  on: false,
  picked: new Set(),
  // What is ticked and still exists, in the order it was ticked.
  ids() { return [...this.picked].filter((pid) => S.providers.some((p) => p.id === pid)); },
  has(pid) { return this.picked.has(pid); },
  toggle() { if (this.on) this.leave(); else this.enter(); },
  enter() {
    this.on = true;
    document.querySelector('.sidebar').classList.add('picking');
    byId('btnSelect').setAttribute('aria-pressed', 'true');
    renderProviderList();
    this.sync();
    toast('Tick providers, then scan, test or remove them together');
  },
  leave() {
    if (!this.on) return;
    this.on = false;
    this.picked.clear();
    document.querySelector('.sidebar').classList.remove('picking');
    byId('btnSelect').setAttribute('aria-pressed', 'false');
    renderProviderList();
  },
  // Lets go of providers that are gone, then recounts what is ticked.
  sync() {
    for (const pid of this.picked) if (!S.providers.some((p) => p.id === pid)) this.picked.delete(pid);
    const n = this.ids().length;
    setText(byId('batchCount'), n === 0 ? 'Nothing ticked' : n === 1 ? '1 provider' : `${n} providers`);
    for (const id of ['btnBatchScan', 'btnBatchTest', 'btnBatchRemove']) byId(id).disabled = n === 0;
    const listed = [...document.querySelectorAll('#providerList .prow')];
    setText(byId('btnBatchAll'), listed.length && listed.every((row) => this.picked.has(row.dataset.pid)) ? 'Clear' : 'All listed');
    byId('btnBatchAll').disabled = !listed.length;
  },
  flip(pid) {
    if (!pid) return;
    if (!this.picked.delete(pid)) this.picked.add(pid);
    const on = this.picked.has(pid);
    const row = document.querySelector(`#providerList .prow[data-pid="${CSS.escape(pid)}"]`);
    if (row) { row.classList.toggle('picked', on); row.setAttribute('aria-checked', on); }
    this.sync();
  },
  // Ticks what the search and filter leave in the list; unticks when all of it is ticked.
  pickListed() {
    const listed = [...document.querySelectorAll('#providerList .prow')];
    const clear = listed.length && listed.every((row) => this.picked.has(row.dataset.pid));
    for (const row of listed) {
      if (clear) this.picked.delete(row.dataset.pid); else this.picked.add(row.dataset.pid);
    }
    renderProviderList();
  },
  async scan() {
    const n = (await this.each((pid) => fetch('/_api/scan/' + encodeURIComponent(pid), { method: 'POST' }))).length;
    if (n) toast(`Scanning ${n} ${n === 1 ? 'catalog' : 'catalogs'}...`);
  },
  // Each provider's own switch: one that is being tested is stopped instead.
  async test() {
    const flips = await this.each(async (pid) => {
      const r = await fetch('/_api/test-provider/' + encodeURIComponent(pid), { method: 'POST' });
      return !!(await r.json().catch(() => ({}))).testing;
    });
    const n = flips.length;
    if (!n) return;
    const started = flips.filter(Boolean).length;
    toast(`Live test ${started ? `started on ${started} of ${n}` : `stopped on ${n}`} ${n === 1 ? 'provider' : 'providers'}`);
  },
  async remove() {
    const chosen = this.ids();
    const names = chosen.map((pid) => (S.providers.find((p) => p.id === pid) || {}).name || pid);
    if (!names.length) return;
    const shown = names.slice(0, 4).join(', ') + (names.length > 4 ? ', …' : '');
    const what = names.length === 1 ? `provider '${shown}'` : `these ${names.length} providers: ${shown}`;
    if (!confirm(`Remove ${what}? You can restore presets anytime in Wiring & Engine.`)) return;
    const gone = await this.each(async (pid) => (await fetch('/_api/provider/' + encodeURIComponent(pid), { method: 'DELETE' })).ok);
    const n = gone.filter(Boolean).length;
    if (chosen.includes(selectedPid)) { selectedPid = ''; hideToolResult(); }
    this.leave();
    toast(n ? `Removed ${n} ${n === 1 ? 'provider' : 'providers'}` : 'Nothing was removed');
    fetchState();
  },
  // Runs `act` on every ticked provider; one that fails does not hold up the others.
  async each(act) {
    return Promise.all(this.ids().map((pid) => act(pid).catch(() => false)));
  },
};
byId('btnSelect').innerHTML = icon('select');
byId('btnSelect').setAttribute('aria-label', 'Select providers');

/* ---------- Key field: masked input, hold to reveal, copy ---------- */
const KeyField = {
  HIDE_AFTER: 5000,
  attach(input) {
    input.type = 'password';
    input.autocomplete = 'off';
    input.spellcheck = false;
    const box = document.createElement('div');
    box.className = 'kf';
    input.replaceWith(box);
    box.innerHTML = `<span class="kf-key">${icon('key', 16)}</span><span class="kf-text"><span class="kf-show" aria-hidden="true"></span></span>
      <button type="button" class="kf-btn kf-eye" aria-label="Hold to show key" title="Hold to show">${icon('eye')}<svg class="kf-timer" viewBox="0 0 30 30" aria-hidden="true"><rect x="1" y="1" width="28" height="28" rx="9" pathLength="1"/></svg></button>
      <button type="button" class="kf-btn kf-copy" aria-label="Copy key" title="Copy">${icon('copy')}</button>`;
    box.querySelector('.kf-text').prepend(input);
    const face = box.querySelector('.kf-show');
    const eye = box.querySelector('.kf-eye');
    const copy = box.querySelector('.kf-copy');
    let timer = 0;

    const draw = () => {
      const v = input.value, open = box.classList.contains('open');
      box.classList.toggle('empty', !v);
      eye.disabled = copy.disabled = !v;
      // While typing, the browser's own password dots are shown instead.
      box.classList.toggle('typing', document.activeElement === input && !open);
      const c = [...v];
      const long = c.length > 48 && !open;
      const shown = long ? [...c.slice(0, 40), ...c.slice(-8)] : c;
      const tail = c.length > 10 ? 4 : 0, head = c.length > 10 ? 3 : 0;
      face.innerHTML = shown.map((ch, i) => {
        const secret = i >= head && i < shown.length - tail;
        if (!secret) return `<b>${esc(ch)}</b>`;
        return open ? `<b class="pop" style="--d:${Math.min(300, (i - head) * 9)}ms">${esc(ch)}</b>` : '<i></i>';
      }).join('');
    };
    const hide = () => {
      clearTimeout(timer);
      if (!box.classList.contains('open')) return;
      box.classList.remove('open');
      draw();
    };
    const show = () => {
      if (!input.value) return;
      box.classList.add('open');
      draw();
      clearTimeout(timer);
      timer = setTimeout(hide, KeyField.HIDE_AFTER);
    };
    eye.addEventListener('pointerdown', (e) => {
      if (e.button) return;
      e.preventDefault();
      eye.setPointerCapture(e.pointerId);
      show();
    });
    for (const ev of ['pointerup', 'pointercancel', 'blur']) eye.addEventListener(ev, hide);
    eye.addEventListener('keydown', (e) => { if ((e.key === ' ' || e.key === 'Enter') && !e.repeat) { e.preventDefault(); show(); } });
    eye.addEventListener('keyup', hide);
    addEventListener('blur', hide);
    copy.addEventListener('click', () => {
      navigator.clipboard?.writeText(input.value).then(() => {
        copy.innerHTML = icon('check');
        setTimeout(() => { copy.innerHTML = icon('copy'); }, 1200);
      }).catch(() => toast('Copy failed'));
    });
    for (const ev of ['input', 'focus', 'blur']) input.addEventListener(ev, draw);
    input.redraw = draw;
    draw();
    return box;
  },
};

/* Several keys for one provider; keeps the form's #fKeys in step. */
const KeyList = {
  load(keys) {
    const host = byId('keyList');
    host.textContent = '';
    for (const k of keys.length ? keys : ['']) KeyList.add(k);
    KeyList.sync();
  },
  add(value = '', focus = false) {
    const row = document.createElement('div');
    row.className = 'kl-row';
    const input = document.createElement('input');
    input.placeholder = 'Paste API key';
    input.setAttribute('aria-label', 'API key');
    input.value = value;
    row.appendChild(input);
    byId('keyList').appendChild(row);
    KeyField.attach(input);
    const del = document.createElement('button');
    del.type = 'button';
    del.className = 'kf-btn';
    del.setAttribute('aria-label', 'Remove key');
    del.title = 'Remove';
    del.innerHTML = icon('x', 14);
    del.onclick = () => {
      row.remove();
      if (!byId('keyList').children.length) KeyList.add();
      KeyList.sync();
    };
    row.appendChild(del);
    input.addEventListener('input', KeyList.sync);
    // Pasting several lines makes one field per key.
    input.addEventListener('paste', (e) => {
      const lines = (e.clipboardData?.getData('text') || '').split(/\s+/).filter(Boolean);
      if (lines.length < 2) return;
      e.preventDefault();
      input.value = lines[0];
      input.redraw();
      lines.slice(1).forEach((l) => KeyList.add(l));
      KeyList.sync();
    });
    if (focus) input.focus();
  },
  sync() {
    byId('fKeys').value = [...byId('keyList').querySelectorAll('input')].map((i) => i.value.trim()).filter(Boolean).join('\n');
  },
};

/* ---------- Context meter ---------- */
const SHADES = ['#fafafa', '#a3a3a3', '#6f6f6f', '#474747'];
const heat = (r) => (r >= 0.95 ? '#f87171' : r >= 0.8 ? '#fbbf24' : '');
const pct = (r) => `${Math.min(999, Math.round(r * 100))}%`;

function dial(ctx, size, ticks) {
  const alarm = heat(ctx.used / ctx.limit);
  const ends = [];
  let sum = 0;
  for (const it of ctx.items) ends.push((sum += it.tokens) / ctx.limit);
  let lines = '';
  for (let i = 0; i < ticks; i++) {
    const k = ends.findIndex((e) => e > (i + 0.35) / ticks);
    lines += `<line x1="40" y1="4" x2="40" y2="14" transform="rotate(${(360 / ticks) * i} 40 40)" stroke="${k < 0 ? '#2e2e2e' : alarm || SHADES[k % 4]}" data-k="${k}"/>`;
  }
  return `<svg class="dial" viewBox="0 0 80 80" width="${size}" height="${size}" stroke-width="${Math.min(5, 138 / ticks)}" stroke-linecap="round" aria-hidden="true">${lines}</svg>`;
}

const Context = {
  data: {},
  openMeters: new Set(),
  timer: 0,
  async refresh() {
    try {
      const d = await (await fetch('/_api/context')).json();
      Context.data = Object.fromEntries((d.services || []).map((s) => [s.id, s]));
    } catch { return; }
    Context.render();
    Relay.layout();
    Load.paint();
    if (onTab('providers')) renderProviderList();
  },
  /* Right after a request the tool still has to write its log. */
  soon() {
    clearTimeout(Context.timer);
    Context.timer = setTimeout(Context.refresh, 1200);
  },
  ago(ts) {
    const s = Math.max(0, Date.now() / 1000 - ts);
    if (s < 60) return 'just now';
    if (s < 3600) return `${Math.floor(s / 60)} min ago`;
    if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
    return `${Math.floor(s / 86400)} d ago`;
  },
  render() {
    for (const host of document.querySelectorAll('[data-ctx]')) {
      const svc = Context.data[host.dataset.ctx];
      if (!svc) continue;
      const card = host.closest('.wire-card');
      const prov = S.providers.find((p) => p.id === svc.pid);
      const chip = card.querySelector('.wire-state');
      chip.classList.toggle('on', svc.wired);
      setText(chip, svc.wired ? `Through ${prov ? prov.name : svc.pid}` : 'Not wired');
      const c = svc.context;
      if (!c) {
        setHtml(host, `<div class="cm-none">${svc.wired ? 'Context shows after the first request.' : 'No session found yet.'}</div>`);
        continue;
      }
      const open = Context.openMeters.has(svc.id);
      const ratio = c.used / c.limit;
      const facts = [c.model, c.project, Context.ago(c.updated_at)].filter(Boolean).map(esc).join(' · ');
      const notes = [
        c.note && `${c.note}.`,
        c.items_estimated && 'Split between parts is estimated from the last request.',
        c.limit_estimated && 'Window size is based on the model name.',
      ].filter(Boolean).map(esc).join(' ');
      setHtml(host, `<button type="button" class="cm-top" aria-expanded="${open}" aria-label="Context window, ${fmtTokExact(c.used)} of ${fmtTokExact(c.limit)} tokens">
          <span class="cm-dial">${dial(c, 52, 40)}<b style="color:${heat(ratio)}">${pct(ratio)}</b></span>
          <span class="cm-read"><b>${fmtTokSmart(c.used)} <small>of ${fmtTokSmart(c.limit)}</small></b><span>${facts}</span></span>
          <span class="cm-chev">${icon('chevron')}</span></button>
        <div class="cm-fold"><div>
          ${c.items.map((it, i) => `<div class="cm-row" data-k="${i}"><i style="background:${SHADES[i % 4]}"></i><span>${esc(it.label)}</span><span class="cm-bar"><u style="width:${Math.min(100, (it.tokens / c.limit) * 100)}%;background:${SHADES[i % 4]}"></u></span><span>${fmtTokExact(it.tokens)}</span></div>`).join('')}
          <div class="cm-row cm-left"><span>${ratio > 1 ? 'Over the window' : 'Available'}</span><span>${fmtTokExact(Math.abs(c.limit - c.used))}</span></div>
          ${notes ? `<p>${notes}</p>` : ''}
        </div></div>`);
      host.classList.toggle('open', open);
    }
    if (typeof renderHarnessStrip === 'function') renderHarnessStrip();
  },
  attach(root) {
    root.addEventListener('click', (e) => {
      const top = e.target.closest('.cm-top');
      if (!top) return;
      const host = top.closest('[data-ctx]');
      const open = host.classList.toggle('open');
      top.setAttribute('aria-expanded', open);
      Context.openMeters[open ? 'add' : 'delete'](host.dataset.ctx);
    });
    root.addEventListener('pointerover', (e) => {
      const host = e.target.closest('[data-ctx]');
      if (!host) return;
      const k = e.target.closest('.cm-row')?.dataset.k;
      host.querySelectorAll('.dial line').forEach((l) => { l.style.opacity = k !== undefined && l.dataset.k !== k ? 0.22 : ''; });
    });
  },
};

/* Streak along an SVG path, as sampled transforms the compositor can play. */
function comet(host, path, { back = false, ms = 700, loop = false }) {
  const len = path.getTotalLength(), N = 18, frames = [];
  let turn = 0;
  for (let i = 0; i <= N; i++) {
    const t = back ? 1 - i / N : i / N;
    const p = path.getPointAtLength(len * t);
    const near = path.getPointAtLength(len * Math.max(0, Math.min(1, t + (back ? -0.01 : 0.01))));
    if (near.x !== p.x || near.y !== p.y) turn = (Math.atan2(near.y - p.y, near.x - p.x) * 180) / Math.PI;
    const grow = Math.min(1, (i / N) * 4 + 0.05);
    frames.push({ transform: `translate(${p.x.toFixed(1)}px,${p.y.toFixed(1)}px) rotate(${turn.toFixed(1)}deg) scaleX(${grow})`, opacity: back ? 0.5 : 1 });
  }
  const el = document.createElement('i');
  el.className = 'comet';
  host.appendChild(el);
  return { el, run: el.animate(frames, { duration: ms, iterations: loop ? Infinity : 1 }) };
}

/* ---------- Routing map: providers to Exo to tools ---------- */
const AURA = '<i class="aura" aria-hidden="true"><i></i></i>';
const APPS = [
  ['codex', 'Codex'], ['claude', 'Claude Code'], ['opencode', 'OpenCode'],
  ['gemini', 'Gemini CLI'], ['deepseek', 'DeepSeek'], ['cli', 'CLI'],
];
const appName = (id) => (APPS.find((a) => a[0] === id) || [id, id])[1];

const Relay = {
  flows: new Map(),
  wires: {},
  paintTimer: 0,

  routers() {
    const ids = [];
    const add = (id) => { if (id && !ids.includes(id) && S.providers.some((p) => p.id === id)) ids.push(id); };
    for (const f of Relay.flows.values()) add(f.pid);
    add(S.codex_active_provider);
    Object.values(Context.data).forEach((s) => add(s.pid));
    add(S.default_provider);
    S.activity.slice(0, 40).forEach((a) => add(a.pid));
    S.providers.filter((p) => p.key_count).forEach((p) => add(p.id));
    // Fixed order, so nodes don't jump around as traffic moves.
    return S.providers.filter((p) => ids.slice(0, 5).includes(p.id));
  },
  layout() {
    if (!onTab('traffic')) return;
    const routers = Relay.routers();
    const changed = setHtml(byId('relayRouters'), routers.map((p) => `
      <button type="button" class="node" data-pid="${esc(p.id)}" title="Open ${esc(p.name)}">
        <span class="node-mark" style="--c:${esc(p.accent)}">${esc(p.name.slice(0, 2))}</span>
        <span class="node-text"><b>${esc(p.name)}</b><small></small></span>${AURA}</button>`).join('')
      || '<div class="node-none">Add a provider key to start routing.</div>');
    const apps = setHtml(byId('relayApps'), APPS.map(([id, name]) => `
      <button type="button" class="node" data-app="${id}" title="Open wiring for ${name}">
        <span class="node-text"><b>${name}</b><small></small></span><span class="node-dial"></span>${AURA}</button>`).join(''));
    if (changed || apps) Relay.draw();
    Relay.paint();
  },
  draw() {
    const root = byId('relay'), canvas = byId('relayWires');
    const box = root.getBoundingClientRect();
    if (!box.width) return;
    canvas.setAttribute('viewBox', `0 0 ${box.width} ${box.height}`);
    canvas.textContent = '';
    root.querySelectorAll('.comet').forEach((c) => c.remove());
    Relay.wires = {};
    const hub = byId('relayHub').getBoundingClientRect();
    const cy = hub.top + hub.height / 2 - box.top;
    const link = (key, x1, y1, x2, y2) => {
      const m = (x1 + x2) / 2;
      const d = `M${x1} ${y1}C${m} ${y1} ${m} ${y2} ${x2} ${y2}`;
      Relay.wires[key] = { d, el: svg('path', { d, class: 'wire' }, canvas) };
    };
    for (const n of root.querySelectorAll('.node')) {
      const r = n.getBoundingClientRect();
      const y = r.top + r.height / 2 - box.top;
      if (n.dataset.pid) link(`r:${n.dataset.pid}`, r.right - box.left, y, hub.left - box.left, cy);
      else link(`a:${n.dataset.app}`, hub.right - box.left, cy, r.left - box.left, y);
    }
  },
  /* Text and highlights, at most eight times a second. */
  paint() {
    if (!onTab('traffic')) return;
    Relay.paintTimer ||= setTimeout(() => {
      Relay.paintTimer = 0;
      if (!onTab('traffic')) return;
      const open = S.activity.filter((a) => !a.status);
      const sum = (key, id) => {
        const out = { n: 0, rate: 0, tokens: 0 };
        for (const a of open) if (a[key] === id) out.n++;
        for (const f of Relay.flows.values()) if (f[key] === id && f.phase === 'out') { out.rate += f.rate; out.tokens += f.tokens; }
        return out;
      };
      const live = (t) => (t.rate ? `${Math.round(t.rate)} tok/s` : t.tokens ? `${fmtTokSmart(t.tokens)} tok` : t.n ? 'Waiting for reply' : '');
      let rate = 0;
      for (const n of byId('relayRouters').querySelectorAll('.node')) {
        const p = S.providers.find((x) => x.id === n.dataset.pid);
        if (!p) continue;
        const t = sum('pid', p.id);
        rate += t.rate;
        n.classList.toggle('busy', t.n > 0 || t.rate > 0);
        setText(n.querySelector('small'), live(t) || (p.is_codex_active ? 'Active in Codex' : getEffectiveBadge(p).label));
        Relay.wires[`r:${p.id}`]?.el.classList.toggle('on', t.n > 0);
      }
      for (const n of byId('relayApps').querySelectorAll('.node')) {
        const svc = Context.data[n.dataset.app];
        const t = sum('client', n.dataset.app);
        const last = S.activity.find((a) => a.client === n.dataset.app);
        n.classList.toggle('busy', t.n > 0 || t.rate > 0);
        n.classList.toggle('off', !svc?.wired && !last);
        setText(n.querySelector('small'), live(t) || svc?.context?.model || last?.selected_model || (svc?.wired ? 'Ready' : 'Not wired'));
        const c = svc?.context;
        setHtml(n.querySelector('.node-dial'), c ? `${dial(c, 26, 20)}<b>${pct(c.used / c.limit)}</b>` : '');
        Relay.wires[`a:${n.dataset.app}`]?.el.classList.toggle('on', t.n > 0);
      }
      setText(byId('relayRate'), rate ? `${Math.round(rate)} tok/s` : S.enabled ? (open.length ? 'Working' : 'Idle') : 'Paused');
      byId('relayHub').classList.toggle('busy', open.length > 0);
      byId('relayHub').classList.toggle('paused', !S.enabled);
    }, 120);
  },
  pulse(key, back) {
    const wire = Relay.wires[key], way = back ? 'back' : 'forth';
    if (!wire || calm.matches) return;
    // One streak per wire and direction, replayed, so nothing is added to the page.
    if (wire[way]) wire[way].run.play();
    else {
      wire[way] = comet(byId('relay'), wire.el, { back, ms: 620 });
      if (back) wire[way].el.classList.add('back');
    }
  },
  /* Prompts travel tool to provider; tokens come back the other way. */
  send(client, pid, back) {
    if (!onTab('traffic')) return;
    const [a, b] = back ? [`a:${client}`, `r:${pid}`] : [`r:${pid}`, `a:${client}`];
    Relay.pulse(a, back);
    setTimeout(() => Relay.pulse(b, back), 480);
  },
  onFlow(d) {
    // Off screen, only remember routes that are still running.
    if (!onTab('traffic')) {
      if (d.phase === 'end') Relay.flows.delete(d.id);
      else Relay.flows.set(d.id, { sent: 0, ...d });
      return;
    }
    const now = performance.now();
    if (d.phase === 'end') {
      const f = Relay.flows.get(d.id);
      if (f) { f.rate = 0; f.tokens = d.tokens; }
      setTimeout(() => { Relay.flows.delete(d.id); Relay.paint(); }, 900);
      Relay.paint();
      return;
    }
    const f = Relay.flows.get(d.id) || { sent: 0 };
    const isNew = !Relay.flows.has(d.id);
    Object.assign(f, d);
    Relay.flows.set(d.id, f);
    if (isNew && d.pid && !byId('relayRouters').querySelector(`[data-pid="${CSS.escape(d.pid)}"]`)) Relay.layout();
    if (d.phase === 'in') Relay.send(d.client, d.pid, true);
    else if (now - f.sent > 420) { f.sent = now; Relay.send(d.client, d.pid, false); ServerMap.pulse(d.pid); }
    Relay.paint();
  },
  attach() {
    byId('relay').addEventListener('click', (e) => {
      const n = e.target.closest('.node');
      if (!n) return;
      if (n.dataset.app) { switchView('wiring'); return; }
      selectedPid = n.dataset.pid;
      selectedModel = '';
      switchView('providers');
    });
    new ResizeObserver(() => { if (onTab('traffic')) Relay.draw(); }).observe(byId('relay'));
  },
};

/* ---------- Load card ---------- */
const Load = {
  data: null,
  wires: {},
  stream(id, on) {
    const w = Load.wires[id];
    if (!w) return;
    if (on && !w.live && !calm.matches) w.live = comet(byId('loadArt'), w.path, { ms: id === 'exo' ? 700 : 1400, loop: true });
    else if (!on && w.live) { w.live.el.remove(); w.live = null; }
  },
  async refresh() {
    if (!onTab('traffic')) return;
    try { Load.data = await (await fetch('/_api/load')).json(); } catch { return; }
    Load.paint();
  },
  paint() {
    const d = Load.data;
    if (!d?.ok || !onTab('traffic')) return;
    const busy = Object.fromEntries(d.clients.map((c) => [c.id, c]));
    const weight = ([id]) => (busy[id] ? 100 + busy[id].active * 10 + busy[id].requests : 0) + (Context.data[id]?.wired ? 1 : 0);
    const top = [...APPS].sort((a, b) => weight(b) - weight(a)).slice(0, 4);
    const shown = APPS.filter((a) => top.includes(a));
    if (setHtml(byId('loadApps'), shown.map(([id, n]) => `<span class="pill" data-app="${id}">${n}</span>`).join(''))) Load.draw();
    for (const p of byId('loadApps').children) {
      const on = !!busy[p.dataset.app]?.active;
      p.classList.toggle('on', on);
      Load.stream(p.dataset.app, on);
    }
    Load.stream('exo', d.active > 0);
    const plural = (n, w) => `${n} ${w}${n === 1 ? '' : 's'}`;
    byId('loadDot').classList.toggle('on', d.active > 0);
    byId('loadStat').classList.toggle('busy', d.active > 0);
    byId('loadHub').classList.toggle('busy', d.active > 0);
    setText(byId('loadState'), d.active ? `Handling ${plural(d.active, 'request')}` : 'Idle');
    setText(byId('loadTpm'), `${fmtTokSmart(d.tokens_per_minute)} tok/min`);
    byId('loadBar').style.transform = `scaleX(${Math.min(1, d.percent_of_peak / 100)})`;
    setText(byId('loadText'), d.peak_tokens_per_minute
      ? `${d.percent_of_peak}% of your busiest minute, which was ${fmtTokSmart(d.peak_tokens_per_minute)} tokens.`
      : 'Fills up as requests finish, measured against your busiest minute.');
    setText(byId('loadRpm'), String(d.requests_per_minute));
    setText(byId('loadWait'), String(d.waiting));
    setText(byId('loadFail'), String(d.failed_per_minute));
    const max = Math.max(1, ...d.history);
    setHtml(byId('loadHist'), d.history.map((v) => `<i style="height:${v ? Math.max(8, (v / max) * 100) : 4}%" ${v ? 'class="v"' : ''}></i>`).join(''));
  },
  draw() {
    const art = byId('loadArt'), canvas = byId('loadWires');
    const box = art.getBoundingClientRect();
    if (!box.width) return;
    canvas.setAttribute('viewBox', `0 0 ${box.width} ${box.height}`);
    canvas.textContent = '';
    art.querySelectorAll('.comet').forEach((c) => c.remove());
    Load.wires = {};
    const hub = byId('loadHub').getBoundingClientRect(), stat = byId('loadStat').getBoundingClientRect();
    const hx = hub.left + hub.width / 2 - box.left, hy = hub.top - box.top;
    const wire = (d, id) => {
      Load.wires[id] = { path: svg('path', { d, class: 'wire' }, canvas) };
    };
    for (const p of byId('loadApps').children) {
      const r = p.getBoundingClientRect();
      const x = r.left + r.width / 2 - box.left, y = r.bottom - box.top, m = (y + hy) / 2;
      wire(`M${x} ${y}C${x} ${m + 8} ${hx} ${m - 8} ${hx} ${hy}`, p.dataset.app);
    }
    wire(`M${hx} ${hub.bottom - box.top}V${stat.top - box.top}`, 'exo');
    if (Load.data) requestAnimationFrame(Load.paint);
  },
  attach() {
    new ResizeObserver(() => { if (onTab('traffic')) Load.draw(); }).observe(byId('loadArt'));
    setInterval(Load.refresh, 2000);
  },
};

/* ---------- Activity ribbon: scrub a line, digits roll ---------- */
const Ribbon = (() => {
  let data = [], shape = null, at = 0, fmt = String, drill = null, key = '';

  function trace(values) {
    const peak = Math.max(0, ...values) || 1;
    const order = 10 ** Math.floor(Math.log10(peak));
    const top = Math.ceil(peak / order) * order;
    const n = values.length - 1, step = 1000 / Math.max(1, n);
    const y = values.map((v) => 100 - (v / top) * 100);
    const t = y.map((v, i) => {
      if (!i || i === n) return 0;
      const l = v - y[i - 1], r = y[i + 1] - v;
      return l * r > 0 ? (2 * l * r) / (l + r) : 0;
    });
    let d = `M0 ${y[0]}`;
    for (let i = 1; i <= n; i++) d += `C${(i - 2 / 3) * step} ${y[i - 1] + t[i - 1] / 3} ${(i - 1 / 3) * step} ${y[i] - t[i] / 3} ${i * step} ${y[i]}`;
    return { d: n ? d : `M0 ${y[0]}H1000`, y, top };
  }
  function roll(el, text, dir) {
    const old = el._text || '';
    if (old === text) return;
    el._text = text;
    el.setAttribute('aria-label', text);
    const same = old.length === text.length;
    el.innerHTML = [...text].map((c, i) => `<span${same && c !== old[i] ? ' class="r"' : ''}>${esc(c)}</span>`).join('');
    if (same && !calm.matches) {
      el.querySelectorAll('.r').forEach((s) => s.animate(
        [{ transform: `translateY(${dir * 45}%)`, opacity: 0 }, { transform: 'none', opacity: 1 }],
        { duration: 180, easing: 'cubic-bezier(.2,.8,.2,1)' }));
    }
  }
  function choose(i, force) {
    if (!data.length || !shape) return;
    i = Math.max(0, Math.min(data.length - 1, i));
    if (i === at && !force) return;
    const dir = i >= at ? 1 : -1;
    at = i;
    const p = data[i], prev = data[i - 1];
    const x = data.length > 1 ? (i / (data.length - 1)) * 100 : 50;
    const plot = byId('ribbonPlot');
    plot.style.setProperty('--x', x);
    plot.style.setProperty('--y', shape.y[i]);
    plot.setAttribute('aria-valuenow', i);
    plot.setAttribute('aria-valuetext', `${p.label}, ${fmt(p.value)}`);
    roll(byId('ribbonNum'), fmt(p.value), dir);
    setText(byId('ribbonStamp'), p.label);
    setText(byId('ribbonNote'), p.note);
    const delta = prev?.value > 0 ? ((p.value - prev.value) / prev.value) * 100 : null;
    const chip = byId('ribbonDelta');
    chip.hidden = delta === null;
    if (delta !== null) setText(chip, `${delta > 0 ? '+' : ''}${Math.abs(delta) >= 1000 ? Math.round(delta) : delta.toFixed(1)}% vs previous`);
  }
  return {
    update(points, format, onDrill, id) {
      const keep = key === id && data.length === points.length && at !== lastFilled(data);
      data = points; fmt = format; drill = onDrill; key = id;
      if (!data.length) { at = 0; shape = null; return; }
      shape = trace(data.map((p) => p.value));
      byId('ribbonLine').setAttribute('d', shape.d);
      byId('ribbonLit').setAttribute('d', shape.d);
      byId('ribbonArea').setAttribute('d', `${shape.d}L1000 100H0Z`);
      const plot = byId('ribbonPlot');
      plot.setAttribute('aria-valuemax', data.length - 1);
      plot.classList.toggle('drill', !!drill);
      setHtml(byId('ribbonScale'), [shape.top, shape.top / 2, 0].map((v) => `<span>${format(v)}</span>`).join(''));
      setHtml(byId('ribbonTicks'), [0, Math.floor((data.length - 1) / 2), data.length - 1].map((i) => `<span>${esc(data[i].label)}</span>`).join(''));
      choose(keep ? at : lastFilled(data), true);
    },
    attach() {
      const plot = byId('ribbonPlot');
      const from = (e) => {
        if (!data.length) return;
        const r = plot.getBoundingClientRect();
        if (!r.width) return;
        choose(Math.round(((e.clientX - r.left) / r.width) * (data.length - 1)));
      };
      plot.addEventListener('pointermove', from);
      plot.addEventListener('click', (e) => { if (!data.length) return; from(e); if (drill && data[at]?.value) drill(data[at].key); });
      plot.addEventListener('keydown', (e) => {
        if (!data.length) return;
        const to = { ArrowLeft: at - 1, ArrowRight: at + 1, Home: 0, End: data.length - 1 }[e.key];
        if (to !== undefined) { e.preventDefault(); choose(to); }
        else if (e.key === 'Enter' && drill && data[at]?.value) drill(data[at].key);
      });
    },
  };
  function lastFilled(d) {
    for (let i = d.length - 1; i > 0; i--) if (d[i].value > 0) return i;
    return Math.max(0, d.length - 1);
  }
})();

/* ---------- Changelog ---------- */
const Changelog = {
  data: null,
  pick: '',
  async load(refresh) {
    if (Changelog.data && !refresh) return;
    const btn = byId('clCheck');
    btn.disabled = true;
    try {
      const d = await (await fetch('/_api/changelog' + (refresh ? '?refresh=1' : ''))).json();
      Changelog.data = d;
      const newerRel = d.releases.find((r) => r.newer);
      if (refresh && newerRel) {
        Changelog.pick = newerRel.version;
      } else if (!d.releases.some((r) => r.version === Changelog.pick)) {
        Changelog.pick = (newerRel || d.releases.find((r) => r.installed) || d.releases[0])?.version || '';
      }
      Changelog.render();
      const why = { offline: 'Could not reach GitHub', rate_limited: 'GitHub is limiting requests, try again later', error: 'GitHub returned an error', not_configured: 'Set an update repository in Wiring & Engine' }[d.status];
      setText(byId('clStatus'), why ? `${why}. Showing notes included with this version.` : '');
      if (refresh) checkForUpdates(true);
      else if (newerRel && !window._updInfo?.isNewer) checkForUpdates(false);
    } catch {
      setText(byId('clStatus'), 'Could not load release notes.');
    } finally { btn.disabled = false; }
  },
  day: (iso, year) => {
    if (!iso) return '';
    const ms = Date.parse(`${iso}T12:00:00`);
    return Number.isNaN(ms) ? '' : new Date(ms).toLocaleDateString('en-US', { month: year ? 'long' : 'short', day: 'numeric', year: year ? 'numeric' : undefined });
  },
  render() {
    const all = Changelog.data?.releases || [];
    const i = Math.max(0, all.findIndex((r) => r.version === Changelog.pick));
    setHtml(byId('clList'), all.map((r) => `<button type="button" role="tab" data-v="${esc(r.version)}"><b>Version ${esc(r.version)}</b>${r.newer ? '<em>New</em>' : ''}<span>${Changelog.day(r.date)}</span></button>`).join(''));
    byId('clList').style.setProperty('--i', i);
    [...byId('clList').children].forEach((b, k) => { b.setAttribute('aria-selected', k === i); b.tabIndex = k === i ? 0 : -1; });
    const r = all[i];
    if (!r) return;
    const safeUrl = (typeof r.url === 'string' && /^https:\/\//i.test(r.url)) ? r.url : '';
    const cols = r.sections.map((s) => `<section><h4>${esc(s.title)}</h4><ul>${s.items.map((t) => `<li>${esc(t)}</li>`).join('')}</ul></section>`).join('');
    const changed = setHtml(byId('clCard'), `
      <header><span class="cl-tag">v${esc(r.version)}</span><time>${Changelog.day(r.date, true)}</time>
        <span class="cl-side">${r.installed ? '<span class="cl-now">Installed</span>' : ''}${r.newer ? '<button class="btn btn-primary btn-sm" onclick="openUpdateModal(true)">Update</button>' : ''}${safeUrl ? `<a class="btn btn-sm" href="${esc(safeUrl)}" target="_blank" rel="noopener">View on GitHub</a>` : ''}</span></header>
      <h2>${esc(r.title)}</h2>${r.summary ? `<p class="cl-sum">${esc(r.summary)}</p>` : ''}
      ${Changelog.timeline(all, r)}<div class="cl-cols">${cols}</div>`);
    if (changed && !calm.matches) byId('clCard').animate([{ opacity: 0, transform: 'translateY(6px)' }, { opacity: 1, transform: 'none' }], { duration: 220, easing: 'ease-out' });
  },
  /* How long each release was the current one. */
  timeline(all, sel) {
    const DAY = 864e5;
    const rows = all.filter((r) => r.date).slice(0, 5).map((r) => ({ r, from: Date.parse(r.date) })).filter((x) => !Number.isNaN(x.from));
    if (rows.length < 2) return '';
    const now = Math.floor(Date.now() / DAY) * DAY;
    rows.forEach((x, i) => { x.to = i ? Math.max(rows[i - 1].from, x.from + DAY) : Math.max(now, x.from) + DAY; });
    rows.reverse();
    const start = rows[0].from, end = Math.max(...rows.map((x) => x.to)) + DAY / 2;
    const at = (t) => ((t - start) / (end - start)) * 100;
    const days = Math.round((end - start) / DAY), every = Math.max(1, Math.ceil(days / 5));
    let grid = '';
    for (let d = 0; d < days; d += every) {
      const t = start + d * DAY;
      grid += `<span style="left:${at(t)}%">${Changelog.day(new Date(t).toISOString().slice(0, 10))}</span>`;
    }
    const bars = rows.map(({ r, from, to }) => {
      const left = Math.min(at(from), 78);
      return `<div class="tl-bar ${r.version === sel.version ? 'on' : ''}" style="margin-left:${left}%;width:max(${at(to) - at(from)}%, 92px)"><b>v${esc(r.version)}</b></div>`;
    }).join('');
    return `<figure class="tl"><figcaption><b>Release timeline</b><span>${rows.length} releases</span></figcaption>
      <div class="tl-body"><div class="tl-grid">${grid}</div><div class="tl-now" style="left:${at(now + DAY / 2)}%"></div>${bars}</div></figure>`;
  },
  attach() {
    const list = byId('clList');
    const go = (b) => { if (b) { Changelog.pick = b.dataset.v; Changelog.render(); byId('clList').querySelector('[aria-selected="true"]')?.focus(); } };
    list.addEventListener('click', (e) => go(e.target.closest('button')));
    list.addEventListener('keydown', (e) => {
      const cur = e.target.closest('button');
      if (e.key === 'ArrowDown') { e.preventDefault(); go(cur?.nextElementSibling); }
      if (e.key === 'ArrowUp') { e.preventDefault(); go(cur?.previousElementSibling); }
    });
  },
};

/* ---------- Appearance: saved per window profile ---------- */
const HOST = window.__TAURI__?.window ? window.__TAURI__ : null;
const Look = {
  state: { glass: 0, material: 'acrylic', accent: '#fafafa', glow: '#8b5cf6', secondary: '#b6bed4', radius: 18, blur: true, motion: true, rail: false },
  load() {
    try { Object.assign(Look.state, JSON.parse(localStorage.getItem('exo.look') || '{}')); } catch { /* use defaults */ }
    if (Look.state.material === 'blur') Look.state.material = 'clear';
    Look.apply();
  },
  set(key, value) {
    Look.state[key] = value;
    try { localStorage.setItem('exo.look', JSON.stringify(Look.state)); } catch { /* lasts until closed */ }
    Look.apply();
  },
  apply() {
    const { glass, material, accent, glow, motion, rail } = Look.state;
    const root = document.documentElement, on = HOST && glass > 0;
    root.classList.toggle('glass', !!on);
    root.classList.toggle('still', !motion);
    // Never thinner than about half, or text gets lost on a bright wallpaper.
    root.style.setProperty('--solid', `${100 - glass * 0.8}%`);
    const color = (value, fallback) => /^#[\da-f]{6}$/i.test(value) ? value : fallback;
    const primary = color(accent, '#fafafa'), secondary = color(Look.state.secondary, '#b6bed4'), tertiary = color(glow, '#8b5cf6');
    const radius = Math.min(32, Math.max(0, Number(Look.state.radius) || 0));
    const luminance = primary.slice(1).match(/../g).map((n) => parseInt(n, 16) / 255)
      .map((n) => n <= 0.04045 ? n / 12.92 : ((n + .055) / 1.055) ** 2.4).reduce((a, n, i) => a + n * [.2126, .7152, .0722][i], 0);
    root.style.setProperty('--hi', primary);
    root.style.setProperty('--on-primary', luminance > .179 ? '#000' : '#fff');
    root.style.setProperty('--secondary', secondary);
    root.style.setProperty('--corner', radius + 'px');
    root.classList.toggle('no-blur', !Look.state.blur);
    root.style.setProperty('--glow', tertiary);
    document.body.classList.toggle('rail', rail);
    if (!!on !== Look.wasOn) { Look.wasOn = !!on; ServerMap.draw(); }
    const isLinux = (typeof S !== 'undefined' && S.platform === 'linux') || /Linux/i.test(navigator.userAgent || '');
    const effectiveMaterial = isLinux ? 'clear' : material;
    const want = on && Look.state.blur ? effectiveMaterial : 'none';
    if (HOST && Look.sent !== want) {
      Look.sent = want;
      HOST.core.invoke('set_glass', { material: want }).catch(() => toast('Could not apply that window background'));
    }
    if (!byId('lookPop')) return;
    byId('lookPrimary').value = primary;
    byId('lookSecondary').value = secondary;
    byId('lookTertiary').value = tertiary;
    byId('lookRadius').value = radius;
    setText(byId('lookRadiusVal'), radius + ' px');
    byId('lookBlur').checked = Look.state.blur;
    byId('lookMotion').parentElement.setAttribute('aria-pressed', String(motion));
    byId('lookGlass').value = glass;
    setText(byId('lookGlassVal'), glass ? `${glass}%` : 'Off');
    byId('lookGlass').disabled = !HOST;
    byId('lookNote').hidden = !!HOST;
    byId('lookMotion').classList.toggle('on', motion);
    byId('lookRail').classList.toggle('on', rail);
    document.querySelectorAll('#lookMaterial button').forEach((b) => {
      const linuxUnsupported = isLinux && b.dataset.v !== 'clear';
      b.disabled = !on || linuxUnsupported;
      b.setAttribute('aria-pressed', b.dataset.v === effectiveMaterial);
    });
    document.querySelectorAll('#lookAccent button').forEach((b) => b.setAttribute('aria-pressed', b.dataset.v === accent));
    document.querySelectorAll('#lookGlow button').forEach((b) => b.setAttribute('aria-pressed', b.dataset.v === glow));
    byId('btnRail')?.setAttribute('aria-expanded', !rail);
  },
  attach() {
    for (const [id, key] of [['lookPrimary','accent'], ['lookSecondary','secondary'], ['lookTertiary','glow']]) {
      byId(id).addEventListener('input', e => Look.set(key, e.target.value));
    }
    byId('lookRadius').addEventListener('input', e => Look.set('radius', Number(e.target.value)));
    byId('lookBlur').addEventListener('change', e => Look.set('blur', e.target.checked));
    byId('lookGlass').addEventListener('input', (e) => Look.set('glass', Number(e.target.value)));
    byId('lookMaterial').addEventListener('click', (e) => { const v = e.target.closest('button')?.dataset.v; if (v) Look.set('material', v); });
    byId('lookAccent').addEventListener('click', (e) => { const v = e.target.closest('button')?.dataset.v; if (v) Look.set('accent', v); });
    byId('lookGlow').addEventListener('click', (e) => { const v = e.target.closest('button')?.dataset.v; if (v) Look.set('glow', v); });
    addEventListener('keydown', (e) => { if (e.ctrlKey && !e.shiftKey && e.key.toLowerCase() === 'b') { e.preventDefault(); Look.set('rail', !Look.state.rail); } });
  },
};

/* ---------- Window buttons ---------- */
const Win = {
  attach() {
    if (!HOST) return;
    document.body.classList.add('framed');
    const w = HOST.window.getCurrentWindow();
    byId('winMin').onclick = () => w.minimize();
    byId('winMax').onclick = () => w.toggleMaximize();
    byId('winClose').onclick = () => w.close();
    const sync = () => w.isMaximized().then((m) => {
      document.body.classList.toggle('maxed', m);
      byId('winMax').title = m ? 'Restore' : 'Maximize';
      byId('winMax').setAttribute('aria-label', byId('winMax').title);
    }).catch(() => {});
    let t = 0;
    addEventListener('resize', () => { clearTimeout(t); t = setTimeout(sync, 120); }, { passive: true });
    sync();
  },
};

/* ---------- Window frame: light runs around the whole window while Exo works ---------- */
const WinFrame = {
  seen: new Map(),
  working() {
    const now = Date.now(), ids = new Set();
    let open = Relay.flows.size > 0;
    for (const a of S.activity || []) {
      if (a.status) continue;
      ids.add(a.id);
      if (!WinFrame.seen.has(a.id)) WinFrame.seen.set(a.id, now);
      // A request that never reported back must not light the window forever.
      open ||= now - WinFrame.seen.get(a.id) < 5 * 60000;
    }
    for (const id of WinFrame.seen.keys()) if (!ids.has(id)) WinFrame.seen.delete(id);
    return open || !!Setup.job || !!Exa.data.checking || !!S.batch_running || Dubias.working || (S.providers || []).some((p) => p.probe?.testing);
  },
  attach() {
    setInterval(() => { if (!document.hidden) byId('winFrame').classList.toggle('busy', WinFrame.working()); }, 300);
  },
};

/* ---------- Call chip: one running check, with timer, fill and result ---------- */
function callChip(name, arg, expected = 1500) {
  const el = document.createElement('span');
  el.className = 'chip';
  el.dataset.status = 'running';
  el.setAttribute('role', 'status');
  el.innerHTML = `<i class="chip-fill"></i><span class="chip-slot"><b class="g-run">${icon('bolt', 14)}</b><b class="g-done">${icon('check', 14)}</b><b class="g-fail">${icon('retry', 14)}</b></span>
    <span class="chip-name">${esc(name)}</span><span class="chip-arg">${esc(arg)}</span><span class="chip-time">0 ms</span>`;
  const time = el.querySelector('.chip-time'), fill = el.querySelector('.chip-fill');
  const t0 = performance.now();
  const tick = setInterval(() => setText(time, `${Math.round(performance.now() - t0)} ms`), 50);
  // Creeps to 90% over the expected time and waits there.
  const creep = fill.animate([{ transform: 'scaleX(0)' }, { transform: 'scaleX(.9)' }], { duration: calm.matches ? 1 : expected, fill: 'forwards' });
  const end = (status, text) => {
    clearInterval(tick);
    creep.cancel();
    el.dataset.status = status;
    setText(time, text);
  };
  return {
    el,
    done(ms) { end('done', ms < 10000 ? `${ms} ms` : `${(ms / 1000).toFixed(1)} s`); },
    fail(text, retry) {
      end('fail', text);
      if (!calm.matches) el.animate([0, -1, 1, -0.66, 0.66, -0.33, 0].map((k) => ({ transform: `translateX(${k * 5}px)` })), 400);
      if (retry) { el.classList.add('again'); el.tabIndex = 0; el.title = 'Try again'; el.onclick = retry; el.onkeydown = (e) => { if (e.key === 'Enter') retry(); }; }
    },
  };
}

const Speed = {
  async run(pid) {
    const p = S.providers.find((x) => x.id === pid);
    if (!p) return;
    const urls = [p.base_url, ...(p.mirror_urls || [])];
    const box = byId('toolResultBox');
    box.innerHTML = '<div class="chips"></div><button class="btn btn-ghost btn-sm" onclick="hideToolResult()">Close</button>';
    box.style.borderColor = '';
    box.classList.add('show');
    const host = box.firstElementChild;
    const one = async (url, i, old) => {
      const chip = callChip(i ? `Mirror ${i}` : 'Primary', url.replace(/^https?:\/\//, '').split('/')[0]);
      if (old) old.replaceWith(chip.el); else host.appendChild(chip.el);
      const again = () => one(url, i, chip.el);
      try {
        const r = await fetch('/_api/speedtest/' + encodeURIComponent(pid), { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ only: url }) });
        const x = (await r.json()).results?.[0];
        if (x?.ok) { chip.done(x.latency_ms); return { url, i, ms: x.latency_ms }; }
        chip.fail(x?.status ? `HTTP ${x.status}` : 'No answer', again);
      } catch { chip.fail('Failed', again); }
      return null;
    };
    const res = (await Promise.all(urls.map((u, i) => one(u, i)))).filter(Boolean).sort((a, b) => a.ms - b.ms);
    if (res[0]?.i && box.contains(host)) {
      const b = document.createElement('button');
      b.className = 'btn btn-primary btn-sm';
      b.textContent = `Use mirror ${res[0].i}`;
      b.onclick = async () => {
        b.disabled = true;
        await fetch('/_api/speedtest/' + encodeURIComponent(pid), { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ promote: true }) });
        toast('Fastest address is now the primary one');
        hideToolResult();
        fetchState();
      };
      host.after(b);
    }
  },
};

/* ---------- Exa walks you through activating a provider in a tool ----------
   Exo first tries every model on the provider, so a tool only lists the ones
   that work. That can take a minute: she counts along and says when it is done.
   Tools clicked meanwhile wait their turn. */
const Setup = {
  NAMES: { codex: 'Codex', claude: 'Claude', deepseek: 'DeepSeek', opencode: 'OpenCode', gemini: 'Gemini CLI', cli: 'CLI' },
  queue: [], job: null, timer: 0,
  name: (kind) => Setup.NAMES[kind] || document.querySelector(`.harness-btn[data-harness="${kind}"] .hname`)?.textContent || kind,

  /* Sends the request and resolves with the answer. */
  run(kind, pid, url, payload) {
    if (Setup.job?.kind === kind || Setup.queue.some((j) => j.kind === kind)) return Promise.resolve(null);
    return new Promise((resolve) => {
      Setup.queue.push({ kind, pid, url, payload, resolve, name: Setup.name(kind), who: S.providers.find((p) => p.id === pid)?.name || 'your provider' });
      Setup.job ? Setup.paint() : Setup.next();
    });
  },
  async next() {
    const j = Setup.job = Setup.queue.shift() || null;
    if (!j) { Exa.badge(); return; }
    Object.assign(j, { phase: 'check', began: 0, tested: false });
    Setup.build('busy');
    Setup.paint();
    Exa.badge();
    let d;
    try {
      const r = await fetch(j.url, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(j.payload) });
      d = await r.json();
    } catch { d = { ok: false, message: 'Exo did not answer. Is it still running?' }; }
    try { await fetchState(); Context.refresh?.(); } catch { /* Exo is gone; still say so */ }
    Setup.finish(j, d);
    j.resolve(d);
  },
  /* What the check has found so far. Only the models that fit the tool are tried,
     so count those, and not older results of other models. */
  tally(j) {
    const probe = S.providers.find((p) => p.id === j.pid)?.probe || {}, all = probe.model_results || {};
    j.tried ||= new Set();
    const now = j.phase === 'check' && probe.testing ? Object.values(all).find((r) => r.state === 'testing') : null;
    if (now) {
      j.tried.add(now.model);
      const at = /\((\d+)\/(\d+)\)/.exec(now.detail);
      if (at) { j.at = at[1] - 1; j.total = Number(at[2]); }
    }
    const results = [...j.tried].map((m) => all[m]).filter(Boolean);
    const done = results.filter((r) => r.state !== 'testing').length;
    return { probe, results, total: j.total || 0, now: now?.model, done: now ? j.at : Math.max(done, j.at || 0),
      works: results.filter((r) => r.state === 'ok' || r.state === 'ratelimit').length };
  },
  onProbe(pid) {
    const j = Setup.job;
    if (!j || j.pid !== pid || j.phase !== 'check') return;
    const t = Setup.tally(j);
    if (t.probe.testing) {
      if (!j.tested) { j.tested = true; j.log = []; }
      if (t.done && !j.began) { j.began = Date.now(); j.first = t.done; }
      for (const r of t.results) {
        if (r.state !== 'testing' && !j.log.some((x) => x.model === r.model)) j.log.push(r);
      }
    } else if (j.tested) {
      j.phase = 'save';
    }
    Setup.paint();
  },
  left(j, t) {
    const n = t.done - j.first;
    if (n < 2 || !t.total) return '';
    const s = Math.ceil((Date.now() - j.began) / n * (t.total - t.done) / 1000);
    return s < 5 ? 'almost done' : s < 90 ? `about ${Math.ceil(s / 5) * 5} s left` : `about ${Math.round(s / 60)} min left`;
  },

  build(mood) {
    clearTimeout(Setup.timer);
    const box = byId('setupPop');
    box.innerHTML = `<div class="op-say su"><button type="button" class="op-x" data-su="hide" aria-label="Hide">${icon('x', 13)}</button>
      <b id="suTitle"></b><p id="suText"></p>
      <div id="suWork"><div class="su-bar"><i id="suFill"></i></div><div class="su-count"><span id="suCount"></span><span id="suLeft"></span></div>
        <div class="su-log" id="suLog"></div><div class="su-foot"><span id="suNext"></span><button type="button" class="btn btn-sm" id="suSkip" data-su="skip"></button></div></div>
      </div><span class="op-me">${exaArt(mood, 128)}</span>`;
    box.classList.add('show');
    document.body.classList.add('setting-up');
  },
  paint() {
    const j = Setup.job;
    if (!j || !byId('suTitle')) return;
    const t = Setup.tally(j), check = j.phase === 'check';
    byId('suWork').hidden = false;
    setText(byId('suTitle'), `Getting ${j.name} ready`);
    setText(byId('suText'), !check ? `Saving ${j.who} to ${j.name}${j.payload.restart_app && j.kind !== 'cli' ? ' and restarting it' : ''}...`
      : j.skipped ? 'Finishing the model being tried, then moving on.' : j.tested ? `Trying the models on ${j.who} that suit ${j.name}, so it only gets the ones that work.` : `Asking ${j.who} which models it has...`);
    const counting = check && j.tested && t.total > 0 && !!t.now;
    const fill = byId('suFill');
    fill.parentNode.classList.toggle('wait', check && !counting);
    fill.style.transform = `scaleX(${!check ? 1 : counting ? t.done / t.total : 0})`;
    setText(byId('suCount'), counting ? `${t.done} of ${t.total} checked, ${t.works} work` : check ? '' : `${t.works} of ${t.total} work`);
    setText(byId('suLeft'), counting ? Setup.left(j, t) : '');
    // Newest results, with the model being tried on top.
    const rows = (j.log || []).slice(-3).reverse().map((r) => ({ id: r.model, ok: r.state === 'ok' || r.state === 'ratelimit', note: r.state === 'ok' ? `${(r.ms / 1000).toFixed(1)} s` : r.state === 'ratelimit' ? 'busy now' : 'no answer' }));
    if (counting && t.now) rows.unshift({ id: t.now, now: true, note: '' });
    setHtml(byId('suLog'), rows.map((r) => `<div class="${r.now ? 'now' : r.ok ? 'ok' : 'no'}">${brandIcon(modelFamily(r.id).id, 14)}<span>${esc(r.id)}</span><small>${r.note}</small><i>${r.now ? '' : icon(r.ok ? 'check' : 'x', 12)}</i></div>`).join(''));
    setText(byId('suNext'), Setup.queue.length ? `Next: ${Setup.queue.map((q) => q.name).join(', ')}` : '');
    const skip = byId('suSkip');
    skip.hidden = !(counting && t.works && t.total - t.done > 1) || j.skipped;
    setText(skip, t.works === 1 ? 'Use the 1 that works' : `Use the ${t.works} that work`);
    // The button that was clicked counts along.
    document.querySelectorAll('.harness-btn').forEach((b) => {
      const mine = b.dataset.harness === j.kind, waits = Setup.queue.some((q) => q.kind === b.dataset.harness);
      b.classList.toggle('busy', mine || waits);
      if (mine || waits) setText(b.querySelector('.hstate'), waits ? 'Waiting' : counting ? `${t.done}/${t.total}` : check ? 'Checking' : 'Saving');
    });
  },
  finish(j, d) {
    const t = Setup.tally(j), ok = !!d?.ok, none = j.tested && !t.works;
    document.querySelectorAll(`.harness-btn[data-harness="${j.kind}"]`).forEach((b) => b.classList.remove('busy'));
    renderHarnessStrip();
    Setup.build(!ok || none ? 'bad' : 'good');
    byId('suWork').hidden = true;
    const title = !ok && none ? `${j.name} was not changed` : !ok ? `Could not set up ${j.name}` : none ? `${j.name} is set up, but no model answered` : `${j.name} is ready`;
    const stop = t.probe.test_aborted || '';
    const why = /401|no api key/i.test(stop) ? `${j.who} rejected your API key. Check the key, then try again.`
      : /offline|unreachable/i.test(stop) ? `${j.who} could not be reached. It may be down, or the address may be wrong.`
      : /429/.test(stop) ? `${j.who} is limiting requests right now. Try again in a few minutes.`
      : `Exo tried ${t.done === 1 ? '1 model' : t.done + ' models'} on ${j.who} and none worked.`;
    const text = none ? why + (ok ? '' : ` ${j.name} keeps the setup it had.`) : d?.message || (ok ? '' : 'Something went wrong. Try again.');
    setText(byId('suTitle'), title);
    setText(byId('suText'), text);
    // Working in another window by now? Then she tells you there.
    if (!document.hasFocus()) {
      fetch('/_api/notices/say', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ title, body: text, good: ok && !none, pid: j.pid || '' }) }).catch(() => {});
    }
    const wait = Setup.queue.length ? 2500 : ok && !none ? 7000 : 15000;
    Setup.job = null;
    Setup.timer = setTimeout(() => (Setup.queue.length ? Setup.next() : Setup.close()), wait);
    Exa.badge();
  },
  close() {
    clearTimeout(Setup.timer);
    byId('setupPop').classList.remove('show');
    document.body.classList.remove('setting-up');
    if (!Setup.job && Setup.queue.length) Setup.next();
  },
  attach() {
    byId('setupPop').addEventListener('click', (e) => {
      const b = e.target.closest('[data-su]');
      if (b?.dataset.su === 'hide') Setup.close();
      if (b?.dataset.su === 'skip' && Setup.job?.phase === 'check') {
        Setup.job.skipped = true;
        Setup.paint();
        // Asking again while a check runs stops it; the models found so far are used.
        fetch('/_api/test-provider/' + encodeURIComponent(Setup.job.pid), { method: 'POST' }).catch(() => {});
      }
    });
  },
};

/* ---------- Exa, the mascot (drawn in exa.js) ---------- */
const Exa = {
  data: { notices: [], checking: false },
  hideTimer: 0,
  seen: () => { try { return Number(localStorage.getItem('exo.seen')) || 0; } catch { return Exa.read || 0; } },
  markSeen() {
    Exa.read = Exa.data.notices[0]?.id || 0;
    try { localStorage.setItem('exo.seen', Exa.read); } catch { /* until closed */ }
    Exa.badge();
  },
  badge() {
    const n = Exa.data.notices.filter((x) => x.id > Exa.seen()).length;
    byId('exaCount').hidden = !n;
    setText(byId('exaCount'), n > 9 ? '9+' : String(n));
    byId('exaBtn').title = n ? `${n} new notice${n === 1 ? '' : 's'}` : 'Notices and auto check';
    const mood = Exa.data.checking || Setup.job ? 'busy' : 'calm';
    if (Exa.mood !== mood) { Exa.mood = mood; byId('exaFace').innerHTML = mascotHidden() ? icon('chevron', 18) : exaArt(mood, 28, true); }
  },
  async load() {
    try { Exa.data = await (await fetch('/_api/notices')).json(); } catch { return; }
    Exa.paint();
  },
  onNotice(n) {
    const old = Exa.data.notices.findIndex((x) => x.id === n.id);
    if (old >= 0) Exa.data.notices[old] = n;
    else Exa.data.notices.unshift(n);
    Exa.data.notices.length = Math.min(40, Exa.data.notices.length);
    // The desktop overlay shows it when it can; otherwise she appears in here.
    if (n.new && !n.overlay && !byId('exaMenu').open) Exa.pop(n);
    Exa.paint();
  },
  pop(n) {
    const box = byId('exaPop');
    box.innerHTML = `<div class="op-say"><button type="button" class="op-text" ${n.pid ? `data-pid="${esc(n.pid)}"` : ''}><b>${esc(n.title)}</b><span>${esc(n.body)}</span></button>
      <button type="button" class="op-x" aria-label="Dismiss">${icon('x', 13)}</button></div><span class="op-me">${exaArt(n.mood, 120)}</span>`;
    box.classList.add('show');
    Exa.wait(n.mood === 'bad' ? 12000 : 8000);
  },
  wait(ms) {
    clearTimeout(Exa.hideTimer);
    Exa.hideTimer = setTimeout(() => byId('exaPop').classList.remove('show'), ms);
  },
  plan: () => S.settings?.auto_check || { enabled: false, minutes: 30, providers: [] },
  async save(change) {
    const next = { ...Exa.plan(), ...change };
    S.settings.auto_check = next;
    Exa.paint();
    await fetch('/_api/settings', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ auto_check: next }) });
  },
  async flip(name) {
    S.settings[name] = S.settings[name] === false;
    Exa.paint();
    await fetch('/_api/settings', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ [name]: S.settings[name] }) });
  },
  paint() {
    Exa.badge();
    if (!byId('exaMenu').open) return;
    const plan = Exa.plan(), keyed = S.providers.filter((p) => p.key_count && !p.session_only);
    byId('ocOn').classList.toggle('on', plan.enabled);
    byId('ocLuna').classList.toggle('on', S.settings.notify_luna !== false);
    byId('ocTop').classList.toggle('on', S.settings.exa_overlay !== false);
    if (document.activeElement !== byId('ocEvery')) byId('ocEvery').value = String(plan.minutes);
    setHtml(byId('ocWho'), keyed.map((p) => `<button type="button" data-pid="${esc(p.id)}" aria-pressed="${plan.providers.includes(p.id)}">${esc(p.name)}</button>`).join('')
      || '<p>Add a key to a provider first.</p>');
    byId('ocNow').disabled = Exa.data.checking || !plan.providers.length;
    setText(byId('ocNow'), Exa.data.checking ? 'Checking' : 'Check now');
    byId('exaPanel').classList.toggle('busy', !!Exa.data.checking);
    setHtml(byId('exaList'), Exa.data.notices.map((n) => `<button type="button" class="on-row" ${n.pid ? `data-pid="${esc(n.pid)}"` : ''}>${exaArt(n.mood, 38, true)}<span><b>${esc(n.title)}${n.count > 1 ? ` <i>${n.count} times</i>` : ''}</b><span>${esc(n.body)}</span><small>${Context.ago(n.id / 1000)}</small></span></button>`).join('')
      || '<p>Nothing yet. Blocked model requests and check results show up here.</p>');
  },
  goTo(pid) {
    if (!pid || !S.providers.some((p) => p.id === pid)) return;
    selectedPid = pid; selectedModel = '';
    byId('exaMenu').open = false;
    switchView('providers');
  },
  attach() {
    Setup.attach();
    Exa.badge();
    const go = (e) => {
      const pid = e.target.closest('[data-pid]')?.dataset.pid;
      Exa.goTo(pid);
    };
    byId('exaMenu').addEventListener('toggle', () => {
      if (!byId('exaMenu').open) return;
      byId('exaPop').classList.remove('show');
      Exa.paint();
      Exa.markSeen();
    });
    byId('exaList').addEventListener('click', go);
    const pop = byId('exaPop');
    pop.addEventListener('click', (e) => { pop.classList.remove('show'); if (!e.target.closest('.op-x')) go(e); });
    pop.addEventListener('pointerenter', () => clearTimeout(Exa.hideTimer));
    pop.addEventListener('pointerleave', () => Exa.wait(2500));
    byId('ocWho').addEventListener('click', (e) => {
      const id = e.target.closest('button')?.dataset.pid;
      if (!id) return;
      const now = Exa.plan().providers;
      Exa.save({ providers: now.includes(id) ? now.filter((x) => x !== id) : [...now, id] });
    });
    byId('ocEvery').addEventListener('change', (e) => Exa.save({ minutes: Number(e.target.value) }));
  },
};

/* ---------- Server map ---------- */
const ServerMap = {
  COLS: 168, ROWS: 74, TOP: 82, BOTTOM: -56, LEFT: -170,
  land: null, data: null, all: false, asked: false, arcs: {},
  /* Position on the map as fractions of its width and height. */
  at(lat, lon) {
    let x = lon - ServerMap.LEFT;
    if (x < 0) x += 360;
    return [x / 360, (ServerMap.TOP - lat) / (ServerMap.TOP - ServerMap.BOTTOM)];
  },
  /* Looks servers up the first time the map scrolls into view. */
  attach() {
    const raw = atob('AAAAALj7/P//AQAAACQACAAAAAAAAAAAQHAP//8/APAAAAAAWAAAAAAAAAAAQICF//8/AMAAAAAAgAMAAAAAAAAAP7UB8P8/AAAAAAwA/g+AAwAAAADgYdsF4P8/AAAAAALg/ykCAgAAAADgL+cP4P8fAAAAgIH///8HDwAA+B8M/gz6wP8fAAAeAIj9/////4MA/P//Yf7pwf8AAMD/2//9//////8P9P///39gg39AAOB/+v/////////38P///7/hgAfgAPD9/v////////8D/P///w+JAA8AAHz+//////////8D/Pv//wc4AAIAAH7+////////f1gA4ID//w94AgAAAGz8////////AQQAAAD//x/4AwAAMCj+//////9/AAcAAAD+///5BwAAeAj+//////+/AAcAAAD4///8HwAAbP7/////////AwEAAADw////DwAAwP7/////////AQEAAADw//9/MgAAgP//////////AgAAAADg////QQAAwP//////////AAAAAADg////BwAAwP9fn/////9/AAAAAADg//9/AQAAgJcfnP////9/BgAAAADg//8/AAAA+DBPnP////8HAQAAAADg//8fAAAAeAj2P////38HAgAAAADg//8PAAAAeAD5P////z8GAQAAAADA//8PAAAAEA9g//////+MAQAAAACA//8HAAAA8A8A/////39QAAAAAAAA/v8DAAAA+D8C//////8QAAAAAAAA/P8BAAAA/H///////38AAAAAAAAA+AcCAAAA/P9/v/////8AAAAAAAAA9AEBAAAA/v9/P////38AAAAAAAAA6AMAAAAA////fsL//38AAAAAAAAA6AEAAACA//9//oP//x8AAAAAAAAAwEMAAACA/////Qf//AMAAAAAQAAAwDMgAACA/////AN++AQAAAAAAAAAAD8ABAAA////+QE++AEAAAAAAAAAALgAAACA////ewAO8IEAAAAAAAAAAOAAAAAA////PwAc4AMBAAAAAAAAAMAgAACA////BwAMgAMAAAAAAAAAAIDwAwAA/v//fwAIIAEAAAAAAAAAAAD9BwAA/v//PwAQIAADAAAAAAAAAAD4DwAA/P//PwAAQAACAAAAAAAAAAD4fwAACP7/HwAAWDAAAAAAAAAAAAD4/wAAAPD/HwAAoDgAAAAAAAAAAAD8fwAAAPj/BwAAcLwBAAAAAAAAAAD8fwMAAPj/BwAA4LgxAAAAAAAAAAD8/wcAAPD/AwAAwN3wAQAAAAAAAAD+/z8AAOD/AwAAAIGABwAAAAAAAAD+/38AAOD/AQAAAAUgjwAAAAAAAAD4/38AAMD/AwAAAPAEEgAAAAAAAAD8/z8AAOD/AwAAAAAAAAAAAAAAAAD4/z8AAMD/AwAAAABgAgAAAAAAAAD4/x8AAOD/IwAAAAB4AgAAAAAAAADg/x8AAOD/YwAAAAB+BgAAAAAAAADA/x8AAPD/OAAAAAD/BwAAAAAAAACA/x8AAOD/MAAAAAD/DwAAAAAAAADA/w8AAOB/GAAAAOD/HwAAAAAAAADA/wMAAMD/MAAAAPD/PwAAAAAAAADA/wAAAMA/AAAAAPD/PwAAAAAAAADA/wEAAMB/AAAAAPD/fwAAAAAAAADg/wAAAIA/AAAAAPD/PwAAAAAAAADAfwAAAAA/AAAAAOD/fwAAAAAAAADgPwAAAIAPAAAAAODhPwAAAAAAAADALwAAAAABAAAAAGCAPwAAAAAAAADgDwAAAAAAAAAAAAAAHwAAAAAAAADgDwAAAAAAAAAAAAAADAAGAAAAAADwAwAAAAAAAAAAAAAAAAAAAAAAAADAAQAAAAAAAAAAAAAACIABAAAAAADgAAAAAAAAAAAAAAAAAEAAAAAAAADgAAAAAAAAAAAAAAAAAGAAAAAAAADwAAAAAAAAAAAAAAAAAAAAAAAAAADwAAAAAAAAAIAAAAAAAAAAAAAAAABwCAAAAAAAAAAAAAAAAAAAAAAAAABgAAAAAAAAAAAAAAAAAAAAAAAAAADAAAAAAAAAAAAAAAAAAAAA');
    ServerMap.land = (r, c) => { const i = r * ServerMap.COLS + c; return (raw.charCodeAt(i >> 3) >> (i & 7)) & 1; };
    new ResizeObserver(() => { if (onTab('traffic')) ServerMap.draw(); }).observe(byId('mapStage'));
    new IntersectionObserver((e) => { if (e.some((x) => x.isIntersecting) && !ServerMap.asked) ServerMap.load(); }, { root: document.querySelector('.traffic-page') }).observe(byId('mapStage'));
    byId('mapWho').addEventListener('click', (e) => {
      const b = e.target.closest('button');
      if (!b) return;
      ServerMap.all = b.dataset.v === 'all';
      byId('mapWho').querySelectorAll('button').forEach((x) => x.setAttribute('aria-pressed', x === b));
      ServerMap.load();
    });
    const hover = (e) => { const id = e.target.closest?.('[data-spot]')?.dataset.spot; ServerMap.focus(e.type === 'pointerout' || e.type === 'focusout' ? null : id); };
    for (const ev of ['pointerover', 'pointerout', 'focusin', 'focusout']) byId('mapCard').addEventListener(ev, hover);
    byId('mapCard').addEventListener('click', (e) => {
      const row = e.target.closest('[data-pid]');
      if (!row) return;
      selectedPid = row.dataset.pid; selectedModel = '';
      switchView('providers');
    });
  },
  async load(refresh) {
    ServerMap.asked = true;
    const btn = byId('mapRefresh');
    btn.disabled = true;
    setText(byId('mapNote'), 'Looking up servers');
    try {
      ServerMap.data = await (await fetch(`/_api/locations?all=${ServerMap.all ? 1 : 0}${refresh ? '&refresh=1' : ''}`)).json();
    } catch { setText(byId('mapNote'), 'Could not look up servers.'); btn.disabled = false; return; }
    btn.disabled = false;
    ServerMap.list();
    ServerMap.draw();
  },
  spots() {
    const spots = new Map();
    for (const s of ServerMap.data?.servers || []) {
      if (s.kind !== 'ok' && s.kind !== 'cloudflare') continue;
      const key = `${s.lat.toFixed(0)},${s.lon.toFixed(0)}`;
      if (!spots.has(key)) spots.set(key, { key, lat: s.lat, lon: s.lon, city: s.city || s.country, list: [] });
      spots.get(key).list.push(s);
    }
    return [...spots.values()];
  },
  list() {
    const servers = [...ServerMap.data.servers].sort((a, b) => (a.latency_ms ?? 1e9) - (b.latency_ms ?? 1e9) || a.name.localeCompare(b.name));
    const where = (s) => ({
      ok: [...new Set([s.city, s.country].filter(Boolean))].join(', '),
      cloudflare: `Cloudflare, ${s.city || s.country}`,
      local: 'This PC or your network',
    }[s.kind] || 'Location not found');
    setHtml(byId('mapList'), servers.map((s) => {
      const spot = s.kind === 'ok' || s.kind === 'cloudflare' ? `${s.lat.toFixed(0)},${s.lon.toFixed(0)}` : '';
      return `<button type="button" data-pid="${esc(s.id)}" ${spot ? `data-spot="${spot}"` : ''} title="${esc([s.host, s.ip, s.org].filter(Boolean).join(' · '))}"><span><b>${esc(s.name)}</b><small>${esc(where(s))}</small></span><span>${s.latency_ms ? `${s.latency_ms} ms` : ''}</span></button>`;
    }).join('') || '<p class="card-sub">Add a key to a provider, or show all of them.</p>');
    const cf = servers.some((s) => s.kind === 'cloudflare');
    setText(byId('mapNote'), servers.length ? `Approximate, from each server's IP address.${cf ? ' Providers behind Cloudflare show the Cloudflare site nearest to you, because it hides the real server.' : ''}` : '');
  },
  draw() {
    const stage = byId('mapStage'), w = stage.clientWidth, h = stage.clientHeight;
    if (!w || !ServerMap.land) return;
    const M = ServerMap, cv = byId('mapDots'), dpr = Math.min(2, devicePixelRatio || 1);
    const spots = M.spots(), you = M.data?.you;
    cv.width = w * dpr; cv.height = h * dpr;
    const g = cv.getContext('2d');
    g.scale(dpr, dpr);
    const faint = document.documentElement.classList.contains('glass') ? 'rgba(255,255,255,.3)' : 'rgba(255,255,255,.18)';
    const dx = w / M.COLS, dy = h / M.ROWS, rad = Math.max(0.6, dx * 0.27);
    const marks = spots.map((s) => M.at(s.lat, s.lon).map((v, i) => v * (i ? h : w)));
    for (let r = 0; r < M.ROWS; r++) for (let c = 0; c < M.COLS; c++) {
      if (!M.land(r, c)) continue;
      const x = (c + (r % 2 ? 1 : 0.5)) * dx, y = (r + 0.5) * dy;
      const near = marks.some(([a, b]) => (a - x) ** 2 + (b - y) ** 2 < (dx * 3.4) ** 2);
      g.fillStyle = near ? 'rgba(255,255,255,.6)' : faint;
      g.beginPath(); g.arc(x, y, rad, 0, 7); g.fill();
    }
    const svgEl = byId('mapArcs');
    svgEl.setAttribute('viewBox', `0 0 ${w} ${h}`);
    svgEl.textContent = '';
    stage.querySelectorAll('.comet').forEach((c) => c.remove());
    M.arcs = {};
    if (you) {
      const [ux, uy] = M.at(you.lat, you.lon).map((v, i) => v * (i ? h : w));
      spots.forEach((s, i) => {
        const [x, y] = marks[i], len = Math.hypot(ux - x, uy - y);
        if (len < 6) return;
        const path = svg('path', { d: `M${x} ${y}Q${(x + ux) / 2} ${Math.max(4, (y + uy) / 2 - len * 0.28)} ${ux} ${uy}`, 'data-spot': s.key }, svgEl);
        for (const p of s.list) M.arcs[p.id] = { path };
      });
    }
    setHtml(byId('mapSpots'), spots.map((s, i) => `<button type="button" class="spot" data-spot="${s.key}" style="left:${marks[i][0]}px;top:${marks[i][1]}px" aria-label="${esc(s.city)}: ${esc(s.list.map((p) => p.name).join(', '))}"><span class="${marks[i][0] > w * 0.8 ? 'left' : ''}"><b>${esc(s.city)}</b>${esc(s.list.map((p) => p.name).join(', '))}</span></button>`).join('')
      + (you ? (([x, y]) => `<span class="spot you" style="left:${x * w}px;top:${y * h}px" title="You, approximately"></span>`)(M.at(you.lat, you.lon)) : ''));
  },
  focus(key) {
    byId('mapCard').querySelectorAll('[data-spot]').forEach((e) => e.classList.toggle('hot', !!key && e.dataset.spot === key));
  },
  /* Tokens arriving from a provider run along its arc. */
  pulse(pid) {
    const a = ServerMap.arcs[pid];
    if (!a || calm.matches) return;
    if (a.run) a.run.play(); else a.run = comet(byId('mapStage'), a.path, { ms: 900 }).run;
  },
};

/* ---------- Start ---------- */
function startComponents() {
  Look.attach();
  Look.load();
  Win.attach();
  WinFrame.attach();
  ServerMap.attach();
  Exa.attach();
  // Counts in the tabs change width while the app runs.
  const nav = new ResizeObserver(() => positionIndicator('navTabs', 'navIndicator', '.nav-tab.active'));
  document.querySelectorAll('.nav-tab').forEach((b) => nav.observe(b));
  document.querySelectorAll('.magnet').forEach((el) => Magnet.attach(el));
  document.querySelectorAll('.bento').forEach(Bento.attach);
  AnimatedList.attach(byId('providerList'), '.prow', (el) => el.click());
  AnimatedList.attach(byId('modelsGrid'), '.mchip', (el) => el.click());
  KeyField.attach(byId('quickKeyInput'));
  Context.attach(byId('view-wiring'));
  Relay.attach();
  Load.attach();
  Ribbon.attach();
  Changelog.attach();
  setInterval(() => { if (onTab('traffic') || onTab('wiring')) Context.refresh(); }, 15000);
  document.addEventListener('click', (e) => {
    document.querySelectorAll('details.menu[open]').forEach((d) => { if (!e.composedPath().includes(d) || e.target.closest('.menu-pop button')) d.open = false; });
  });
}
