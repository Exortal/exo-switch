// Dubias, "Prompt test": the same prompt for one model or several, side by side.
const Contest = {
  MOST: 6,
  sides: [],
  /* Everyone in a test: the first one and the ones it is compared with. */
  all: (r) => [r, ...(r.rivals || [])],
  dead: (r) => Contest.all(r).every((x) => x.verdict === 'failed'),

  usable: () => S.providers.filter((p) => providerReady(p) && !p.session_only),
  models: (pid) => S.providers.find((p) => p.id === pid)?.probe?.models || [],
  first: (pid) => { const p = S.providers.find((x) => x.id === pid), list = Contest.models(pid); return list.includes(p?.default_model) || !list.length ? p?.default_model || '' : list[0]; },

  /* Reads the last choice once, and drops providers that are gone. */
  tidy() {
    if (!Contest.read) {
      Contest.read = true;
      try { Contest.sides = JSON.parse(localStorage.getItem('exo.sides')) || []; } catch { /* none kept */ }
    }
    const known = new Set(Contest.usable().map((p) => p.id));
    Contest.sides = (Array.isArray(Contest.sides) ? Contest.sides : []).filter((s) => known.has(s?.pid)).slice(0, Contest.MOST);
    if (!Contest.sides.length && known.size) {
      const pid = known.has(Dubias.pid) ? Dubias.pid : [...known][0];
      Contest.sides = [{ pid, model: [...Dubias.picked][0] || Contest.first(pid) }];
    }
    // The model list may have arrived after the provider was chosen.
    Contest.sides = Contest.sides.map((s) => (s.model ? s : { ...s, model: Contest.first(s.pid) }));
  },
  set(sides) {
    Contest.sides = sides;
    try { localStorage.setItem('exo.sides', JSON.stringify(sides)); } catch { /* until closed */ }
    Contest.draw();
  },
  /* A provider that isn't in the test yet, with the same model if it has it. */
  next() {
    const providers = Contest.usable();
    if (!providers.length || Contest.sides.length >= Contest.MOST) return null;
    const model = Contest.sides[0]?.model, used = new Set(Contest.sides.map((s) => s.pid));
    const free = providers.filter((p) => !used.has(p.id));
    const p = free.find((x) => Contest.models(x.id).includes(model)) || free[0] || providers[0];
    return { pid: p.id, model: Contest.models(p.id).includes(model) ? model : Contest.first(p.id) };
  },

  draw() {
    const box = byId('dbSides');
    if (!box) return;
    Contest.tidy();
    const n = Contest.sides.length, option = (value, name, on) => `<option value="${esc(value)}"${on ? ' selected' : ''}>${esc(name)}</option>`;
    setHtml(box, n ? `<ol>${Contest.sides.map((s, i) => {
      const models = [...new Set([s.model, ...Contest.models(s.pid)])].filter(Boolean);
      return `<li><b>${i + 1}</b>
        <select class="limit-select" data-side="${i}" data-set="pid" aria-label="Provider ${i + 1}">${Contest.usable().map((p) => option(p.id, p.name + (Dubias.official(p) ? ' (official)' : ''), p.id === s.pid)).join('')}</select>
        <select class="limit-select" data-side="${i}" data-set="model" aria-label="Model ${i + 1}">${models.map((m) => option(m, m, m === s.model)).join('') || '<option value="">No models listed yet</option>'}</select>
        <button type="button" class="btn btn-sm" data-drop="${i}" aria-label="Remove provider ${i + 1}"${n > 1 ? '' : ' disabled'}>Remove</button></li>`; }).join('')}</ol>
      <div class="ds-foot"><button type="button" class="btn btn-sm" data-add="1"${n < Contest.MOST ? '' : ' disabled'}>Add a provider</button><p>${n > 1 ? `All ${n} get the same prompt at the same moment.` : 'Add more providers to compare them side by side.'}</p></div>`
      : '<p class="db-help">Choose a local provider or add a provider with a key on the Providers page first.</p>');
  },
  attach() {
    byId('dbAskExecution').onchange = () => { byId('dbAskAgent').disabled = byId('dbAskExecution').value !== 'direct'; };
    const box = byId('dbSides');
    box.addEventListener('change', (e) => {
      const { side, set } = e.target.dataset, { value } = e.target;
      if (!set) return;
      Contest.set(Contest.sides.map((s, i) => {
        if (i !== Number(side)) return s;
        if (set === 'model') return { ...s, model: value };
        return { pid: value, model: Contest.models(value).includes(s.model) ? s.model : Contest.first(value) };
      }));
      box.querySelector(`[data-side="${side}"][data-set="${set}"]`)?.focus();
    });
    box.addEventListener('click', (e) => {
      const { add, drop } = e.target.closest('button')?.dataset || {};
      if (add) {
        Contest.tidy();
        const next = Contest.next();
        if (next) Contest.set([...Contest.sides, next]);
        else Contest.draw();
      } else if (drop) Contest.set(Contest.sides.filter((_, i) => i !== Number(drop)));
    });
  },

  async send() {
    if (Dubias.asking) { post('/_api/dubias/stop', { ask: true }); return; }
    const prompt = byId('dbPrompt').value.trim();
    if (!prompt) { byId('dbPrompt').focus(); return; }
    const available = new Set(Contest.usable().map((p) => p.id));
    if (Contest.sides.some((s) => !available.has(s.pid))) {
      Contest.draw();
      return toast('A provider is no longer available. Check the selection before sending.');
    }
    const [first, ...against] = Contest.sides;
    if (!first?.model || against.some((s) => !s.model)) { toast('Pick a model for every provider first'); return; }
    const d = await post('/_api/dubias/ask', { ...first, prompt, effort: byId('dbEffort').value, agent: byId('dbAskAgent').value, execution: byId('dbAskExecution').value, against });
    if (!d.ok) { toast(d.message); return; }
    // A very quick failure can arrive before this answer does.
    if (Dubias.data.history.some((r) => r.id === d.record.id)) return;
    Dubias.asking = d.record;
    Dubias.busy();
    Dubias.result();
  },

  versus: (r, name = (x) => x.provider) => { const n = r.rivals?.length || 0; return n > 1 ? `${name(r)} vs ${n} others` : n ? `${name(r)} vs ${name(r.rivals[0])}` : name(r); },

  /* The shareable picture grows with the number of drawings: up to three in a row. */
  layout(n) {
    const cols = n === 4 ? 2 : Math.min(3, n), W = cols === 3 ? 1500 : 1200, gap = 24, pad = 56;
    const w = Math.floor((W - 2 * pad - gap * (cols - 1)) / cols), h = Math.round(w * 0.827), row = h + 175, top = 154;
    const rows = Math.ceil(n / cols);
    return { W, H: top + rows * row + 161, w, h, base: top + rows * row, at: (i) => ({ x: pad + (i % cols) * (w + gap), y: top + Math.floor(i / cols) * row }) };
  },
  async paint(r, { c, text, wrap, box, drawn, exa, w, at }) {
    text(r.prompt.replace(/\s+/g, ' '), 56, 128, 19, '#d4d4d4', { max: at.W - 112 });
    const all = Contest.all(r);
    for (const [i, s] of all.entries()) {
      const { x, y } = at.at(i), under = y + at.h;
      await drawn(s, x, y, at.w, at.h);
      const n = text(Dubias.who(s), x, under + 40, 18, '#a3a3a3', { max: at.w - 130 });
      if (s.official) { box(x + n + 12, under + 22, 78, 25, 6, '#fafafa'); text('Official', x + n + 51, under + 39, 14, '#0a0a0a', { weight: 600, align: 'center' }); }
      text(s.model, x, under + 80, 32, '#fafafa', { weight: 600, max: at.w, min: 18 });
      if (s.verdict === 'failed') { wrap(Dubias.who(s) === s.provider ? s.note : 'It did not answer.', x, under + 118, 17, '#fb923c', at.w, 2, 25); continue; }
      Dubias.facts(s).filter(([k]) => k !== 'First word').reduce((to, [k, v]) => {
        c.font = "600 19px 'Segoe UI Variable Display','Segoe UI',system-ui,sans-serif";
        const wide = Math.max(c.measureText(v).width, k.length * 7.6);
        if (to + wide > x + at.w) return to;
        text(k, to, under + 120, 15, '#a3a3a3');
        text(v, to, under + 145, 19, '#fafafa', { weight: 600 });
        return to + wide + 26;
      }, x);
    }
    if (exa) c.drawImage(exa, 44, at.base - 17, 131, 140);
    const others = all.length > 2 ? ` against ${all.length - 1} others` : '';
    if (r.good != null) { text(r.good ? 'Good' : 'Bad', 192, at.base + 53, 34, w.color, { weight: 700 }); text(`${Dubias.who(r)} ${r.good ? 'holds up' : 'falls short'}${others}, judged by eye`, 192, at.base + 83, 18, '#d4d4d4', { max: at.W - 300 }); }
    else text('Same prompt, same moment', 192, at.base + 65, 20, '#d4d4d4');
  },
};

/* How many prompts "Verify" sends, kept per provider: some allow only a few at a time. */
const Pace = {
  all: null,
  read() { if (!Pace.all) { try { Pace.all = JSON.parse(localStorage.getItem('exo.pace')) || {}; } catch { Pace.all = {}; } } return Pace.all; },
  of(pid) {
    const p = Pace.read()[pid], prompts = [1, 2, 3].includes(p?.prompts) ? p.prompts : 3;
    const rounds = prompts === 3 && Number.isInteger(p?.rounds) && p.rounds >= 1 && p.rounds <= 10 ? p.rounds : 1;
    const plan = { prompts, rounds, one_by_one: p?.one_by_one === true };
    if (p?.audit) plan.audit = Audit.normalized({ ...plan, audit: p.audit });
    return plan;
  },
  set(change) {
    Pace.all = { ...Pace.read(), [Dubias.pid]: { ...Pace.of(Dubias.pid), ...change } };
    try { localStorage.setItem('exo.pace', JSON.stringify(Pace.all)); } catch { /* until closed */ }
    Pace.draw();
    Dubias.button();
  },
  draw() {
    const { prompts, rounds, one_by_one: turns } = Pace.of(Dubias.pid);
    Audit.draw(false, Pace.of(Dubias.pid));
    byId('dbPace').querySelectorAll('[data-n]').forEach((b) => b.setAttribute('aria-pressed', String(Number(b.dataset.n) === prompts)));
    byId('dbPace').querySelectorAll('[data-turns]').forEach((b) => { b.setAttribute('aria-pressed', String((b.dataset.turns === '1') === turns)); b.disabled = prompts === 1; });
    byId('dbPace').querySelectorAll('[data-rounds]').forEach((b) => {
      b.setAttribute('aria-pressed', String(Number(b.dataset.rounds) === rounds));
      b.disabled = prompts < 3;
    });
    setText(byId('dbPaceNote'), prompts < 3 ? 'Short checks show a ranking with no percentage. Choose 3 prompts to compare rounds.'
      : rounds > 1 ? 'Each round uses three new prompts. Conflicting results stay mixed. Scheduled checks have a separate plan.'
      : 'Extra rounds can reveal inconsistent results. Choose One by one for providers that limit concurrent requests.');
  },
  attach() {
    byId('dbPace').addEventListener('click', (e) => {
      const { n, turns, rounds } = e.target.closest('button')?.dataset || {};
      if (n) Pace.set({ prompts: Number(n), ...(n === '3' ? {} : { rounds: 1 }) });
      else if (rounds) Pace.set({ rounds: Number(rounds) });
      else if (turns) Pace.set({ one_by_one: turns === '1' });
    });
  },
  cost(models) {
    const plan = Pace.of(Dubias.pid);
    if (plan.audit) return Audit.estimate(plan, models);
    const { prompts, rounds } = Pace.of(Dubias.pid), total = prompts * rounds, n = total * models;
    const one = total === 1 ? '1 short prompt' : `${total} short prompts`;
    return `Sends ${one}${models > 1 ? ' to each model' : ''}, about ${n.toLocaleString('en')},000 tokens. Models that think first use more.`;
  },
};
