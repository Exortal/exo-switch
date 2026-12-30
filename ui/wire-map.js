// The map on the Routing page: which app uses which model, from which provider, and the
// requests moving between them. Its look follows Agent Relay from React Bits (David Haz,
// MIT + Commons Clause).
const Relay = {
  FOLD: 6,
  flows: new Map(),
  links: [],
  wires: {},
  unfolded: new Set(),
  hidden: new Map(),
  picked: '',
  timer: 0,

  plural(n, word) { return `${n} ${word}${n === 1 ? '' : 's'}`; },
  model(id) { return Thinking.split(id).id.replace(/^exo\/[^/]*\//, ''); },
  app(id) { return AppRail.name(id) || appName(id) || 'Other app'; },
  provider(id) { return S.providers.find((p) => p.id === id); },

  /* What is set up, and what recent requests used even if it isn't. */
  collect() {
    const links = new Map();
    const add = (app, model, pid, level, wired) => {
      const key = [app, model, pid].join('\n');
      if (Relay.provider(pid) && !links.has(key)) links.set(key, { app, model, pid, level, wired });
    };
    for (const [id] of AppRail.APPS) {
      const uses = AppRail.uses(id);
      uses.models.forEach((m) => add(id, Relay.model(m.id), m.provider, m.level, true));
      if (!uses.models.length) uses.pids.forEach((pid) => add(id, '', pid, '', true));
    }
    S.activity.slice(0, 40).forEach((a) => a.selected_model !== '(none)' && add(a.client, Relay.model(a.selected_model), a.pid, '', false));
    // "Any model" is only for apps whose models aren't known yet.
    const all = [...links.values()];
    return all.filter((l) => l.model || !all.some((o) => o.model && o.app === l.app && o.pid === l.pid));
  },
  /* A provider with many models shows the first few, the rest as one node. */
  fold(links) {
    const shown = new Map();
    for (const { pid, model } of links) shown.set(pid, (shown.get(pid) || new Set()).add(model));
    Relay.hidden.clear();
    for (const [pid, models] of shown) {
      if (Relay.unfolded.has(pid) || models.size <= Relay.FOLD + 1) continue;
      [...models].slice(Relay.FOLD).forEach((model) => Relay.hidden.set(`m:${pid}/${model}`, `m:${pid}/+`));
    }
  },
  modelNode(pid, model) {
    const key = `m:${pid}/${model}`;
    return Relay.hidden.get(key) || key;
  },
  path(l) { return [`a:${l.app}`, Relay.modelNode(l.pid, l.model), `p:${l.pid}`]; },

  node(key, name, mark, color) {
    return `<button type="button" class="node" data-node="${esc(key)}" aria-pressed="false" title="${esc(name)}"${color ? ` style="--c:${esc(color)}"` : ''}>
      <span class="node-mark">${mark}</span><span class="node-text"><b>${esc(name)}</b><small></small></span><i class="node-dot"></i></button>`;
  },
  columns() {
    const has = (key) => Relay.links.some((l) => Relay.path(l).includes(key));
    const known = AppRail.APPS.map(([id]) => id);
    const apps = [...new Set([...known, ...Relay.links.map((l) => l.app)])].filter((id) => has(`a:${id}`));
    const providers = S.providers.filter((p) => has(`p:${p.id}`));
    const models = providers.flatMap((p) => {
      const names = [...new Set(Relay.links.filter((l) => l.pid === p.id).map((l) => l.model))];
      const rest = names.filter((name) => Relay.hidden.has(`m:${p.id}/${name}`)).length;
      const nodes = names.slice(0, names.length - rest).map((name) => Relay.node(`m:${p.id}/${name}`, name || 'Any model', brandIcon(modelFamily(name).id, 17), p.accent));
      return rest ? [...nodes, Relay.node(`m:${p.id}/+`, `${rest} more models`, '+', p.accent)] : nodes;
    });
    return [
      apps.map((id) => Relay.node(`a:${id}`, Relay.app(id), known.includes(id) ? AppRail.mark(id, 18) : '?')),
      models,
      providers.map((p) => Relay.node(`p:${p.id}`, p.name, esc(p.name.slice(0, 2)), p.accent)),
    ];
  },
  layout() {
    if (!onTab('traffic')) return;
    Relay.links = Relay.collect();
    Relay.fold(Relay.links);
    const columns = Relay.columns();
    const changed = ['relayApps', 'relayModels', 'relayRouters'].map((id, i) => setHtml(byId(id), columns[i].join(''))).some(Boolean);
    byId('relay').hidden = !Relay.links.length;
    if (Relay.picked && !Relay.find(Relay.picked)) Relay.picked = '';
    if (changed) Relay.draw();
    Relay.paint();
  },
  find(key) { return byId('relay').querySelector(`[data-node="${CSS.escape(key)}"]`); },

  draw() {
    const root = byId('relay'), canvas = byId('relayWires'), box = root.getBoundingClientRect();
    if (!box.width) return;
    canvas.setAttribute('viewBox', `0 0 ${box.width} ${box.height}`);
    canvas.textContent = '';
    root.querySelectorAll('.comet').forEach((c) => c.remove());
    Relay.wires = {};
    const link = (from, to, color) => {
      const key = `${from}\n${to}`, a = Relay.find(from)?.getBoundingClientRect(), b = Relay.find(to)?.getBoundingClientRect();
      if (Relay.wires[key] || !a || !b) return;
      const [x1, y1, x2, y2] = [a.right - box.left, a.top + a.height / 2 - box.top, b.left - box.left, b.top + b.height / 2 - box.top], m = (x1 + x2) / 2;
      Relay.wires[key] = { color, el: svg('path', { d: `M${x1} ${y1}C${m} ${y1} ${m} ${y2} ${x2} ${y2}`, class: 'wire', style: `--c:${color}` }, canvas) };
    };
    for (const l of Relay.links) {
      const [app, model, provider] = Relay.path(l), color = Relay.provider(l.pid)?.accent || 'var(--glow)';
      link(app, model, color);
      link(model, provider, color);
    }
  },

  /* Text and highlights, at most eight times a second. */
  paint() {
    if (!onTab('traffic')) return;
    Relay.timer ||= setTimeout(() => {
      Relay.timer = 0;
      if (onTab('traffic')) Relay.repaint();
    }, 120);
  },
  /* Per node: open requests, tokens a second and tokens so far. */
  live() {
    const out = new Map(), wires = new Set();
    for (const a of S.activity) {
      if (a.status) continue;
      const path = Relay.path({ app: a.client, model: Relay.model(a.selected_model), pid: a.pid }), flow = Relay.flows.get(a.id);
      for (const key of path) {
        const t = out.get(key) || { n: 0, rate: 0, tokens: 0 };
        const answer = flow?.phase === 'out' ? flow : { rate: 0, tokens: 0 };
        out.set(key, { n: t.n + 1, rate: t.rate + answer.rate, tokens: t.tokens + answer.tokens });
      }
      wires.add(`${path[0]}\n${path[1]}`).add(`${path[1]}\n${path[2]}`);
    }
    return { nodes: out, wires };
  },
  about(key) {
    const mine = Relay.links.filter((l) => Relay.path(l).includes(key));
    const count = (field) => new Set(mine.map((l) => (field === 'model' ? `${l.pid}/${l.model}` : l[field]))).size;
    if (key.startsWith('m:')) {
      const levels = new Set(mine.map((l) => l.level).filter(Boolean));
      return levels.size === 1 ? `${Thinking.LEVELS[[...levels][0]]} thinking` : mine.some((l) => l.wired) ? 'Ready' : 'Used recently';
    }
    if (key.startsWith('a:') && !mine.some((l) => l.wired)) return 'Used recently';
    if (mine.every((l) => !l.model)) return key.startsWith('a:') ? 'Any model' : Relay.plural(count('app'), 'app');
    return Relay.plural(count('model'), 'model');
  },
  repaint() {
    const { nodes, wires } = Relay.live();
    const onPath = Relay.links.filter((l) => !Relay.picked || Relay.path(l).includes(Relay.picked)).map((l) => Relay.path(l));
    const lit = new Set(onPath.flat()), litWires = new Set(onPath.flatMap(([a, m, p]) => [`${a}\n${m}`, `${m}\n${p}`]));
    for (const n of byId('relay').querySelectorAll('.node')) {
      const key = n.dataset.node, t = nodes.get(key);
      n.classList.toggle('busy', !!t);
      n.classList.toggle('dim', !lit.has(key));
      n.setAttribute('aria-pressed', String(key === Relay.picked));
      setText(n.querySelector('small'), !t ? Relay.about(key) : t.rate ? `${Math.round(t.rate)} tok/s` : t.tokens ? `${fmtTokSmart(t.tokens)} tok` : 'Waiting for reply');
    }
    for (const [key, wire] of Object.entries(Relay.wires)) {
      wire.el.classList.toggle('on', wires.has(key));
      wire.el.classList.toggle('lit', !!Relay.picked && litWires.has(key));
      wire.el.classList.toggle('dim', !litWires.has(key));
    }
    const open = S.activity.filter((a) => !a.status).length;
    const rate = [...Relay.flows.values()].reduce((sum, f) => sum + (f.phase === 'out' ? f.rate : 0), 0);
    setText(byId('relayRate'), !S.enabled ? 'Paused' : rate ? `${Math.round(rate)} tok/s` : open ? 'Working' : 'Idle');
    setHtml(byId('relayNote'), Relay.note());
  },
  /* The sentence under the map, about the picked node or all of it. */
  note() {
    const list = (items) => new Intl.ListFormat('en').format([...new Set(items)]);
    if (!Relay.links.length) return `<span>No app uses Exo yet. Pick an app on the right of the Providers page to connect it.</span><button type="button" class="btn btn-sm" data-open>Open Providers</button>`;
    const key = Relay.picked, mine = Relay.links.filter((l) => !key || Relay.path(l).includes(key));
    const count = (of) => new Set(mine.map(of)).size;
    if (!key) return `<span>${Relay.plural(count((l) => l.app), 'app')}, ${Relay.plural(count((l) => `${l.pid}/${l.model}`), 'model')}, ${Relay.plural(count((l) => l.pid), 'provider')}. Click one to follow its lines.</span>`;
    const from = list(mine.map((l) => Relay.provider(l.pid)?.name || l.pid));
    const apps = list(mine.map((l) => Relay.app(l.app) + (key.startsWith('m:') && l.level ? ` (${Thinking.LEVELS[l.level]} thinking)` : '')));
    const names = list(mine.map((l) => l.model || 'any model'));
    const recent = S.activity.filter((a) => Relay.path({ app: a.client, model: Relay.model(a.selected_model), pid: a.pid }).includes(key));
    const failed = recent.filter((a) => a.status >= 400).length;
    const text = key.startsWith('a:') ? `${apps} uses ${names} from ${from}.` : key.startsWith('p:') ? `${from} gives ${names} to ${apps}.` : `${names} from ${from} is used by ${apps}.`;
    const history = recent.length ? ` ${Relay.plural(recent.length, 'recent request')}${failed ? `, ${failed} failed` : ''}.` : ' No recent requests.';
    return `<span>${esc(text)}${history}</span><button type="button" class="btn btn-sm" data-open>${key.startsWith('a:') ? 'Open app' : 'Open provider'}</button>`;
  },

  pulse(from, to, back) {
    const wire = Relay.wires[`${from}\n${to}`], way = back ? 'back' : 'forth';
    if (!wire || calm.matches) return;
    // One streak per line and direction, replayed, so nothing is added to the page.
    if (wire[way]) { wire[way].run.play(); return; }
    wire[way] = comet(byId('relay'), wire.el, { back, ms: 620 });
    wire[way].el.style.setProperty('--c', wire.color);
  },
  /* A prompt goes from the app to the provider. The answer comes back the same way. */
  send(id, back) {
    const a = S.activity.find((x) => x.id === id);
    if (!a) return;
    const [app, model, provider] = Relay.path({ app: a.client, model: Relay.model(a.selected_model), pid: a.pid });
    const steps = back ? [[model, provider], [app, model]] : [[app, model], [model, provider]];
    Relay.pulse(...steps[0], back);
    setTimeout(() => Relay.pulse(...steps[1], back), 480);
  },
  onFlow(d) {
    const old = Relay.flows.get(d.id), now = performance.now();
    if (d.phase === 'end') {
      if (!onTab('traffic')) { Relay.flows.delete(d.id); return; }
      if (old) Relay.flows.set(d.id, { ...old, rate: 0, tokens: d.tokens });
      setTimeout(() => { Relay.flows.delete(d.id); Relay.paint(); WinFrame.show(); }, 900);
      Relay.paint();
      return;
    }
    const due = !old || d.phase === 'in' || now - old.sent > 420;
    Relay.flows.set(d.id, { ...old, ...d, sent: due ? now : old.sent });
    if (due) Board.send(d.id, d.phase === 'out');
    if (!onTab('traffic')) return;
    if (!old) Relay.layout();
    if (due) Relay.send(d.id, d.phase === 'out');
    if (due && d.phase === 'out') ServerMap.pulse(d.pid);
    Relay.paint();
  },

  pick(key) {
    if (key.endsWith('/+')) {
      Relay.unfolded.add(key.slice(2, -2));
      Relay.layout();
      return;
    }
    Relay.picked = key === Relay.picked ? '' : key;
    Relay.repaint();
  },
  /* The Providers page, at what is picked. */
  open() {
    const key = Relay.picked, l = Relay.links.find((x) => Relay.path(x).includes(key));
    if (l && !key.startsWith('a:')) {
      selectedPid = l.pid;
      selectedModel = key.startsWith('m:') ? l.model : '';
    }
    switchView('providers');
    if (l && key.startsWith('a:') && AppRail.name(l.app)) Board.open(l.app);
  },
  attach() {
    byId('relay').addEventListener('click', (e) => Relay.pick(e.target.closest('.node')?.dataset.node || Relay.picked));
    byId('relayNote').addEventListener('click', (e) => { if (e.target.closest('[data-open]')) Relay.open(); });
    new ResizeObserver(() => { if (onTab('traffic')) Relay.draw(); }).observe(byId('relay'));
  },
};
