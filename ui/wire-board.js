// Wiring on the Providers page: providers on the left, then models, then the rules each app
// adds (wire-rules.js), then apps, and lines for what uses what. With an app open, its models can be ticked, from any
// provider, each with its own thinking level. Nothing changes in the app until Save.
const Board = {
  app: '',
  // Ticked models by ID without a level, in order: the first is the app's default.
  picked: new Map(),
  saved: [],
  error: '',
  saving: false,
  view: 0,
  wires: {},
  drawn: '',
  frame: 0,

  id(pid, model) {
    const pick = Thinking.split(model);
    return pick.provider ? pick.id : `exo/${pid}/${model}`;
  },
  part(id) { const [, pid, ...model] = id.split('/'); return { pid, model: model.join('/') }; },
  provider(pid) { return S.providers.find((p) => p.id === pid); },
  ids() { return [...Board.picked].map(([id, level]) => (level ? id.replace(/^exo\/([^/]*)/, `exo/$1@${level}`) : id)); },
  get dirty() { return Board.ids().join('\n') !== Board.saved.join('\n'); },

  /* ---- Opening and leaving an app ---- */
  open(app) {
    if (app === Board.app || !Board.leave()) return;
    Board.view++;
    Board.app = app;
    Board.error = '';
    Board.load();
    // A model that was selected first is what the app was clicked for.
    const id = Board.id(selectedPid, selectedModel);
    if (selectedModel && !Board.picked.has(id) && !Board.blocked(Board.part(id).pid)) {
      Board.picked.set(id, Thinking.split(selectedModel).level);
    }
    Board.show();
    AppSettings.refresh();
  },
  close() {
    if (!Board.leave()) return;
    const row = document.querySelector(`.app-row[data-app="${Board.app}"]`);
    Board.view++;
    Board.app = '';
    selectedModel = '';
    Board.show();
    row?.focus();
  },
  leave() { return !Board.app || !Board.dirty || confirm(`Leave ${AppRail.name(Board.app)} without saving your changes?`); },
  load() {
    const { models } = AppRail.uses(Board.app);
    Board.picked = new Map(models.map((m) => [m.id, m.level]));
    Board.saved = Board.ids();
  },
  /* Settings that changed elsewhere, unless something here isn't saved yet. */
  sync() {
    if (Board.app && !Board.dirty && !Board.saving) Board.load();
    Board.show();
  },
  show() {
    document.querySelector('.inspector').classList.toggle('wiring', !!Board.app);
    AppRail.paint();
    renderInspector();
    Board.paint();
  },

  /* ---- Why something can't be used, or may not work ---- */
  blocked(pid) {
    return wiringProblem(Board.provider(pid), Board.app);
  },
  why(pid, model) {
    const blocked = Board.blocked(pid);
    if (blocked) return blocked;
    const { models = [], model_results: results = {} } = Board.provider(pid).probe || {}, r = results?.[model];
    if (r && !['ok', 'testing'].includes(r.state)) return r.detail || { mismatch: 'Another model answered.', ratelimit: 'Too many requests. Try again later.' }[r.state] || 'The test failed.';
    return models?.length && !models.includes(model) ? `${Board.provider(pid).name} doesn't list this model any more.` : '';
  },
  /* Shown instead of the models when a provider has none. */
  none(p) {
    const pr = p.probe || {};
    const [title, text, button] = p.session_only ? [sessionLabel(p) + ' has no model set', 'Set a default model when you import the account.']
      : !providerReady(p) ? [`${p.name} has no API key`, 'Paste the key above to see its models.']
      : pr.state === 'scanning' ? ['Getting the models', `Asking ${p.name} for its list.`]
      : pr.checked_at ? [`No models from ${p.name}`, pr.detail || 'It answered with an empty list.', 'Try again']
      : ['No models yet', `Exo hasn't asked ${p.name} for its list.`, 'Get models'];
    return `<div class="board-none"><b>${esc(title)}</b><p>${esc(text)}</p>${button ? `<button type="button" class="btn btn-sm" onclick="scanSelected()">${button}</button>` : ''}</div>`;
  },

  /* ---- The models in the middle ---- */
  /* What the app has, and new ticks from other providers, stay at the top. */
  top() {
    if (!Board.app) return [];
    const other = [...Board.picked.keys()].filter((id) => Board.part(id).pid !== selectedPid);
    return [...new Set([...Board.saved.map((id) => Thinking.split(id).id), ...other])];
  },
  users(id) {
    return AppRail.APPS.map(([app]) => app).filter((app) => AppRail.uses(app).models.some((m) => m.id === id));
  },
  /* The parts of a model's row that depend on wiring. */
  extras(pid, model) {
    const id = Board.id(pid, model), why = Board.why(pid, model), on = Board.picked.has(id);
    const reason = why ? `<small class="mwhy" title="${esc(why)}">${esc(why)}</small>` : '';
    if (!Board.app) {
      const users = Board.users(id);
      return { cls: users.length ? 'used' : '', before: '', reason, after: users.map((app) => `<i class="muse" title="Used by ${esc(AppRail.name(app))}">${AppRail.mark(app, 14)}</i>`).join('') };
    }
    const off = !!Board.blocked(pid) && !on;
    const levels = [['', 'App decides'], ...Object.entries(Thinking.LEVELS)].map(([value, name]) => `<option value="${value}"${value === (Board.picked.get(id) || '') ? ' selected' : ''}>${name}</option>`).join('');
    return { cls: `in ${on ? 'ticked' : ''} ${off ? 'off' : ''}`, reason,
      before: `<i class="mtick" aria-hidden="true">${on ? icon('check', 11) : ''}</i>`,
      after: on ? `<label class="mthink"><span>Thinking</span><select class="think-pick" data-level="${esc(id)}" aria-label="Thinking for ${esc(model)}">${levels}</select></label>` : '' };
  },
  toggle(id) {
    if (Board.saving) return;
    const { pid } = Board.part(id), blocked = Board.blocked(pid);
    if (Board.picked.has(id)) Board.picked.delete(id);
    else if (blocked) return toast(blocked);
    else Board.picked.set(id, '');
    Board.changed(id);
  },
  changed(id) {
    Board.error = '';
    renderModels();
    Board.paint();
    if (id) byId('modelsGrid').querySelector(`[data-id="${CSS.escape(id)}"]`)?.focus();
  },

  /* ---- The app's name above, and Save below ---- */
  paint() {
    byId('boardHead').hidden = byId('boardBar').hidden = !Board.app;
    if (Board.app) {
      const app = AppSettings.apps.find((a) => a.id === Board.app), uses = AppRail.uses(Board.app), name = AppRail.name(Board.app);
      const whole = !uses.models.length && uses.pids.map((pid) => Board.provider(pid)?.name || pid).join(', ');
      const text = whole ? `It can use any model from ${whole} now. Tick models to choose them yourself.`
        : 'Tick the models it should use. Pick another provider on the left to add more.';
      setHtml(byId('boardHead'), `<span class="board-mark">${AppRail.mark(Board.app, 24)}</span><div><h2>${esc(name)}</h2><p>${esc(text)}</p></div>
        <button type="button" class="btn btn-sm" data-do="undo"${app?.steps && !Board.saving ? '' : ' disabled'} title="Undo the last change to ${esc(name)}">Undo${app?.steps ? ` (${app.steps})` : ''}</button>
        <button type="button" class="btn btn-sm" data-do="remove"${(app?.connected || app?.steps) && !Board.saving ? '' : ' disabled'}>Remove Exo</button>
        <button type="button" class="side-btn" data-do="close" aria-label="Close ${esc(name)}">${icon('x', 15)}</button>`);
      setHtml(byId('boardBar'), Board.bar(app));
      for (const control of document.querySelectorAll('#boardBar select, #boardBar button:not([data-do=save]), .mthink select')) control.disabled = Board.saving;
    }
    Board.soon();
  },
  bar(app) {
    const ids = [...Board.picked.keys()], levels = new Set(Board.picked.values()), all = levels.size === 1 ? [...levels][0] : null;
    const problem = Board.error || app?.problem || (Board.dirty && !ids.length ? 'Tick at least one model, or use Remove Exo.' : '');
    const option = (value, name, on) => `<option value="${esc(value)}"${on ? ' selected' : ''}>${esc(name)}</option>`;
    const count = Relay.plural(ids.length, 'model');
    return `${problem ? `<p class="board-problem" role="alert">${esc(problem)}</p>` : ''}
      ${ids.length ? `<label>Default <select data-set="first">${ids.map((id, i) => option(id, Board.part(id).model, !i)).join('')}</select></label>
      <label>Thinking for all <select data-set="all">${all === null ? option('mixed', 'Different per model', true) : ''}${option('', 'App decides', all === '')}${Object.entries(Thinking.LEVELS).map(([v, n]) => option(v, n, v === all)).join('')}</select></label>` : ''}
      <button type="button" class="board-restart" role="switch" aria-checked="${!!S.restart_codex_on_switch}" data-do="restart"><i class="switch${S.restart_codex_on_switch ? ' on' : ''}"></i>Restart app</button>
      <span class="board-end">${Board.dirty ? '<button type="button" class="btn btn-sm" data-do="cancel">Cancel</button>' : ''}
      <button type="button" class="btn btn-sm btn-primary" data-do="save"${Board.dirty && ids.length && !Board.saving ? '' : ' disabled'}>${Board.saving ? 'Saving' : Board.dirty ? `Save ${count}` : ids.length ? `${count} saved` : 'Save'}</button></span>`;
  },
  async act(button) {
    const what = button?.dataset.do;
    if (!what || (Board.saving && what !== 'close')) return;
    if (what === 'close') Board.close();
    else if (what === 'cancel') { Board.load(); Board.changed(); }
    else if (what === 'restart') { await toggleRestartMode(); Board.paint(); }
    else if (what === 'save') await Board.save();
    else if (what === 'undo' || what === 'remove') await AppSettings.run(Board.app, what, button);
  },
  async save() {
    if (Board.saving || !Board.app || !Board.dirty || !Board.picked.size) return;
    const app = Board.app, ids = Board.ids(), view = Board.view;
    if (app === 'cli' && !confirmCliWiring()) return;
    Board.saving = true;
    Board.error = '';
    Board.paint();
    try {
      const r = await fetch(`/_api/app-settings/${encodeURIComponent(app)}/models`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(ids) });
      const d = await r.json();
      if (d.ok) toast(d.message);
      // Another app may have been opened in the meantime.
      if (view !== Board.view) { if (!d.ok) toast(d.message, 9000); } else if (d.ok) Board.saved = ids;
      else Board.error = d.message;
    } catch {
      const problem = `Exo didn't answer, so ${AppRail.name(app)} may not be saved. Try again.`;
      if (Board.view === view) Board.error = problem;
      else toast(problem, 9000);
    }
    try {
      await Promise.all([AppSettings.refresh(), Context.refresh()]);
    } finally {
      Board.saving = false;
      Board.show();
      fetchState();
    }
  },

  /* ---- Lines ---- */
  soon() { Board.frame ||= requestAnimationFrame(() => { Board.frame = 0; Board.draw(); }); },
  /* Where a row's line starts. Rows out of view keep theirs at the edge of the list. */
  spot(row, list) {
    const r = row?.getBoundingClientRect(), box = list.getBoundingClientRect();
    return r?.height ? { left: r.left, right: r.right, y: Math.min(box.bottom - 6, Math.max(box.top + 6, r.top + r.height / 2)) } : null;
  },
  lines() {
    const grid = byId('modelsGrid'), view = grid.getBoundingClientRect(), out = [];
    const providers = byId('providerList'), apps = byId('appRows'), rules = byId('ruleList');
    const savedIds = new Set(Board.saved);
    for (const chip of grid.querySelectorAll('.mchip')) {
      const c = chip.getBoundingClientRect(), y = c.top + c.height / 2;
      if (y < view.top || y > view.bottom) continue;
      const { id } = chip.dataset, { pid } = Board.part(id), color = Board.provider(pid)?.accent || '#777';
      const on = Board.picked.has(id), level = Board.picked.get(id);
      const users = Board.app ? (on ? [Board.app] : []) : Board.users(id);
      const draft = Board.app && on && !savedIds.has(level ? id.replace(/^exo\/([^/]*)/, `exo/$1@${level}`) : id);
      const cls = `${users.length ? 'lit' : ''} ${draft ? 'draft' : ''}`;
      const from = Board.spot(providers.querySelector(`.prow[data-pid="${CSS.escape(pid)}"]`), providers);
      if (from) out.push({ key: `p ${id}`, cls, color, at: [from.right, from.y, c.left, y] });
      for (const app of users) {
        const to = Board.spot(Rules.card(app), rules);
        if (to) out.push({ key: `${app} ${id}`, cls, color, at: [c.right, y, to.left, to.y] });
      }
    }
    // Whatever the model, an app's rules come before the app.
    for (const app of Rules.shown()) {
      const from = Board.spot(Rules.card(app), rules), to = Board.spot(apps.querySelector(`[data-app="${app}"]`), apps);
      const cls = !Board.app || Board.picked.size ? `lit ${Board.app && Board.dirty ? 'draft' : ''}` : '';
      if (from && to) out.push({ key: app, cls, color: 'var(--glow)', at: [from.right, from.y, to.left, to.y] });
    }
    return out;
  },
  draw() {
    if (!onTab('providers')) return;
    const root = document.querySelector('.workspace'), canvas = byId('boardWires'), box = root.getBoundingClientRect(), lines = Board.lines();
    const drawn = JSON.stringify([box.width, box.height, lines]);
    if (drawn === Board.drawn) return;
    Board.drawn = drawn;
    // Reuse paths while a balance or probe updates. In-flight comets finish
    // on their original trajectories even if a row has moved.
    const previous = Board.wires;
    Board.wires = Object.create(null);
    for (const { key, cls, color, at } of lines) {
      const [x1, x2] = [at[0] - box.left, at[2] - box.left], [y1, y2] = [at[1] - box.top, at[3] - box.top], m = (x1 + x2) / 2;
      const el = previous[key]?.el || svg('path', {}, canvas);
      el.setAttribute('d', `M${x1} ${y1}C${m} ${y1} ${m} ${y2} ${x2} ${y2}`);
      el.setAttribute('class', `wire ${cls}`);
      el.style.setProperty('--c', color);
      Board.wires[key] = { color, el };
    }
    for (const [key, wire] of Object.entries(previous)) if (!Board.wires[key]) wire.el.remove();
  },
  /* A request runs from the app to the provider, and its answer back. */
  send(id, back) {
    const a = S.activity.find((x) => x.id === id);
    if (!a || !onTab('providers') || calm.matches) return;
    const model = Board.id(a.pid, Relay.model(a.selected_model)), steps = [a.client, `${a.client} ${model}`, `p ${model}`];
    const run = (key) => {
      const wire = Board.wires[key];
      if (!wire) return;
      const streak = comet(document.querySelector('.workspace'), wire.el, { back: !back, ms: 620 });
      streak.el.style.setProperty('--c', wire.color);
      streak.run.onfinish = () => streak.el.remove();
    };
    (back ? steps.reverse() : steps).forEach((key, i) => setTimeout(run, i * 480, key));
  },

  attach() {
    const grid = byId('modelsGrid');
    for (const id of ['boardHead', 'boardBar']) byId(id).addEventListener('click', (e) => Board.act(e.target.closest('[data-do]')));
    byId('boardBar').addEventListener('change', (e) => {
      if (Board.saving) return;
      const { value } = e.target, all = [...Board.picked];
      if (e.target.dataset.set === 'first') Board.picked = new Map([...all.filter(([id]) => id === value), ...all.filter(([id]) => id !== value)]);
      else if (e.target.dataset.set === 'all' && value !== 'mixed') Board.picked = new Map(all.map(([id]) => [id, value]));
      Board.changed();
    });
    grid.addEventListener('change', (e) => {
      if (Board.saving || !e.target.dataset.level) return;
      Board.picked.set(e.target.dataset.level, e.target.value);
      Board.changed(e.target.dataset.level);
    });
    // Keys in a thinking menu are not for the list around it.
    byId('modelsBox').addEventListener('keydown', (e) => { if (e.target.closest('select')) e.stopPropagation(); }, true);
    const lists = [grid, byId('providerList'), byId('appRows')], resized = new ResizeObserver(Board.soon), rebuilt = new MutationObserver(Board.soon);
    for (const list of lists) {
      list.addEventListener('scroll', Board.soon, { passive: true });
      list.addEventListener('transitionend', Board.soon);
      resized.observe(list);
      rebuilt.observe(list, { childList: true });
    }
  },
};
