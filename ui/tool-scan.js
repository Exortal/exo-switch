// Tools page, "On this PC": skills, MCP servers and plugins that other programs, projects
// and plugins already have. What is ticked is copied into Exo; the originals stay as they are.
const ToolScan = {
  PAGE: 100,
  data: null, busy: false, find: '', from: '', all: false, shown: 100, picked: new Set(),
  KINDS: [['servers', 'MCP servers'], ['skills', 'Skills']],

  load() {
    this.drawBar();
    if (this.data) this.draw();
    return this.look();
  },

  async look() {
    if (this.busy) return;
    this.busy = true;
    this.drawBar();
    if (!this.data) setHtml(byId('tlBody'), Tools.empty('Looking around on this PC…', 'Exo only reads. Nothing is changed.'));
    try {
      this.data = await Local.ask('shared/scan');
      if (Tools.part === 'scan') setText(byId('tlProblem'), '');
    } catch (error) {
      if (Tools.part === 'scan') { setText(byId('tlProblem'), error.message); if (!this.data) setHtml(byId('tlBody'), ''); }
    }
    this.busy = false;
    // What is gone can't stay ticked.
    const open = new Set(this.rows().filter((r) => this.free(r)).map((r) => r.key));
    this.picked = new Set([...this.picked].filter((key) => open.has(key)));
    if (Tools.part === 'scan' && this.data) this.draw();
  },

  rows() {
    return this.data ? this.KINDS.flatMap(([kind]) => this.data[kind].map((r) => ({ ...r, kind, key: `${kind}:${r.id}` }))) : [];
  },
  free: (r) => !r.listed && !r.problem,
  matching() {
    const words = this.find.toLowerCase().split(/\s+/).filter(Boolean);
    return this.rows().filter((r) => (this.all || !r.listed) && (!this.from || r.place === this.from)
      && words.every((w) => `${r.name} ${r.about} ${r.place}`.toLowerCase().includes(w)));
  },

  drawBar() {
    if (Tools.part !== 'scan') return;
    if (!byId('tsFind')) {
      setHtml(byId('tlActs'), `
        <div class="search-box"><input id="tsFind" type="search" placeholder="Search" aria-label="Search what was found" value="${esc(this.find)}" /></div>
        <select class="limit-select" id="tsFrom" aria-label="From"></select>
        <select class="limit-select" id="tsAll" aria-label="Show"><option value="">Not in Exo yet</option><option value="1">Everything found</option></select>
        <button class="btn btn-sm" id="tsAgain" data-act="look">Scan again</button>`);
      byId('tsAll').value = this.all ? '1' : '';
      const change = (id, event, use) => byId(id).addEventListener(event, (e) => { use(e.target.value); this.shown = this.PAGE; this.draw(); });
      change('tsFind', 'input', (v) => { this.find = v; });
      change('tsFrom', 'change', (v) => { this.from = v; });
      change('tsAll', 'change', (v) => { this.all = !!v; });
    }
    byId('tsAgain').disabled = this.busy;
    setText(byId('tsAgain'), this.busy ? 'Scanning…' : 'Scan again');
  },

  drawPlaces() {
    const counts = new Map();
    for (const r of this.rows()) if (this.all || !r.listed) counts.set(r.place, (counts.get(r.place) || 0) + 1);
    if (this.from && !counts.has(this.from)) this.from = '';
    setHtml(byId('tsFrom'), `<option value="">From everywhere</option>${[...counts].sort().map(([place, n]) =>
      `<option value="${esc(place)}">${esc(place)} (${n})</option>`).join('')}`);
    byId('tsFrom').value = this.from;
  },

  row(r) {
    const note = r.listed ? 'In Exo already' : r.problem;
    return `<label class="ts-row${note ? ' ts-off' : ''}"><input type="checkbox" data-act="pick" data-key="${esc(r.key)}"${this.picked.has(r.key) ? ' checked' : ''}${note ? ' disabled' : ''} />
      <span class="shr-name"><strong>${esc(r.name)}</strong>${r.about ? `<p title="${esc(r.about)}">${esc(r.about)}</p>` : ''}</span>
      <small>${esc(r.place)}${note ? `<br>${esc(note)}` : ''}</small></label>`;
  },

  draw() {
    if (Tools.part !== 'scan' || !this.data) return;
    this.drawBar();
    this.drawPlaces();
    const all = this.matching(), seen = all.slice(0, this.shown), free = all.filter((r) => this.free(r)), n = this.picked.size;
    const ticked = free.length > 0 && free.every((r) => this.picked.has(r.key));
    const known = this.rows().filter((r) => r.listed).length;
    const lists = this.KINDS.map(([kind, name]) => {
      const rows = seen.filter((r) => r.kind === kind);
      return rows.length ? `<section class="panel ts-list" aria-label="${name}"><h3>${name} <small>${all.filter((r) => r.kind === kind).length}</small></h3>${rows.map((r) => this.row(r)).join('')}</section>` : '';
    }).join('');
    const plugins = this.data.plugins.length ? `<section class="panel ts-list" aria-label="Plugins"><h3>Plugins <small>${this.data.plugins.length}</small></h3>
      <ul class="ts-plugins">${this.data.plugins.map((p) => `<li>${AppRail.mark(p.app, 16)}<span>${esc(p.name)}</span></li>`).join('')}</ul>
      <p class="ts-foot">A plugin belongs to one app. <button type="button" class="ts-link" data-part="plugins">Manage them under App plugins</button></p></section>` : '';
    setHtml(byId('tlBody'), `${this.data.problems.map((p) => `<p class="ch-note bad">${esc(p)}</p>`).join('')}
      ${free.length ? `<div class="ts-bar"><label><input type="checkbox" data-act="pickAll"${ticked ? ' checked' : ''} /> Select all ${free.length}</label>
        <button class="btn btn-accent btn-sm" data-act="add"${n ? '' : ' disabled'}>${n ? `Add ${n} to Exo` : 'Add to Exo'}</button></div>` : ''}
      ${lists || (this.find || this.from ? Tools.empty('Nothing matches', 'Try other words or another place.')
        : Tools.empty('Nothing new on this PC', known ? `Exo already shows all ${known} skills and servers it found.` : 'Exo found no skills or MCP servers.'))}
      ${all.length > this.shown ? `<button class="btn ch-more" data-act="moreHere">Show more (${all.length - this.shown} left)</button>` : ''}${plugins}`);
  },

  pick(key, on) { this.picked = new Set(on ? [...this.picked, key] : [...this.picked].filter((k) => k !== key)); this.draw(); },
  pickAll(on) {
    const free = this.matching().filter((r) => this.free(r)).map((r) => r.key);
    this.picked = new Set(on ? [...this.picked, ...free] : [...this.picked].filter((k) => !free.includes(k)));
    this.draw();
  },
  moreHere() { this.shown += this.PAGE; this.draw(); },
  async add(_, button) {
    const ids = (kind) => this.rows().filter((r) => r.kind === kind && this.picked.has(r.key)).map((r) => r.id);
    const change = { do: 'add_found', skills: ids('skills'), servers: ids('servers') };
    // The list is read again afterwards, so what was added is no longer ticked.
    if (await Tools.run(() => Local.ask('shared/change', change), button)) this.picked = new Set();
  },
};
