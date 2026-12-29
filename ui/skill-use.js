// Tools page, "Skills": which skills were really called, and the tokens they add. The
// numbers come from the apps' own chats, so calls that don't go through Exo count too.
const SkillUse = {
  EVERY: 5000, FRESH: 60,
  problem: '', days: 30, sort: 'name', data: null, by: new Map(), timer: 0, turn: 0,

  async load() {
    const turn = ++this.turn;
    clearTimeout(this.timer);
    try {
      const data = await Local.ask('chats/skills', { days: this.days });
      if (turn !== this.turn) return;
      const had = this.by, first = !this.data;
      this.data = data;
      if (this.problem && byId('tlProblem').textContent === this.problem) setText(byId('tlProblem'), '');
      this.problem = '';
      this.by = new Map();
      for (const u of data.used) {
        const all = this.by.get(u.name) || { calls: 0, tokens: 0, last: 0, apps: [] };
        this.by.set(u.name, { calls: all.calls + u.calls, tokens: all.tokens + u.tokens, last: Math.max(all.last, u.last), apps: [...all.apps, u] });
      }
      const same = !first && this.by.size === had.size && [...this.by].every(([name, u]) => had.get(name)?.calls === u.calls && had.get(name)?.tokens === u.tokens);
      if (Tools.part === 'skills' && Tools.skills && !same) Tools.drawSkills();
      else this.age();
      this.draw();
    } catch (error) {
      if (turn === this.turn && Tools.part === 'skills') { this.problem = error.message; setText(byId('tlProblem'), error.message); }
    }
    // New calls show up while the page is open.
    if (turn === this.turn) this.timer = setTimeout(() => { if (onTab('tools') && Tools.part === 'skills') this.load(); }, this.EVERY);
  },

  short: (n) => n < 1000 ? String(n) : n < 1e6 ? (n / 1000).toFixed(n < 10000 ? 1 : 0) + 'k' : (n / 1e6).toFixed(1) + 'M',
  app: (id) => Tools.apps().find((a) => a.id === id)?.name || AppRail.name(id) || id,
  ago(at) {
    const s = Math.max(0, Date.now() / 1000 - at);
    return s < this.FRESH ? 'just now' : Context.ago(at);
  },
  get(name) { return this.by.get(name); },

  /* Skills that were called but aren't in a skill folder: they came with an app or a plugin. */
  extra() {
    const known = new Set(Tools.skills.map((s) => s.name));
    return [...this.by.keys()].filter((name) => !known.has(name)).map((name) => ({ name, about: 'Comes with an app or a plugin', shared: false, states: null }));
  },

  order(skills) {
    const value = (s) => this.get(s.name)?.[this.sort] || 0;
    return this.sort === 'name' ? skills : [...skills].sort((a, b) => value(b) - value(a));
  },

  COLUMNS: [['Called', 'How often a model used the skill'], ['Tokens', 'Roughly how much text the skill added when it was called']],
  cells(name) {
    const u = this.get(name);
    if (!u) return ['<span class="sku-none">Never</span>', '<span class="sku-none">0</span>'];
    const who = u.apps.map((a) => `${this.app(a.app)}: ${a.calls}`).join('\n');
    return [`<b title="${esc(who)}">${Local.count(u.calls, 'time')}</b><small${Date.now() / 1000 - u.last < this.FRESH ? ' class="sku-now"' : ''}>${esc(this.ago(u.last))}</small>`,
      `<b>${this.short(u.tokens)}</b>${u.calls > 1 ? `<small>${this.short(Math.round(u.tokens / u.calls))} each</small>` : ''}`];
  },

  /* Only the times change, so the rest of the table and the keyboard's place in it stay. */
  age() {
    document.querySelectorAll('#tlBody .mx tbody tr').forEach((tr, i) => {
      const cells = Tools.rows[i]?.facts && this.cells(Tools.rows[i].name);
      cells && tr.querySelectorAll('.mx-fact').forEach((td, n) => setHtml(td, cells[n]));
    });
  },

  draw() {
    const box = byId('tlUse');
    if (!box) return;
    box.hidden = Tools.part !== 'skills';
    if (box.hidden || !this.data) return;
    const all = [...this.by.values()], sum = (key) => all.reduce((n, u) => n + u[key], 0);
    const last = this.data.used.reduce((a, b) => (!a || b.last > a.last ? b : a), null);
    const lists = this.data.sent.map((s) => `<li>${AppRail.mark(s.app, 15)}<span>${esc(this.app(s.app))}</span><b>${this.short(s.tokens)} tokens</b><small>${Local.count(s.skills, 'skill')}</small></li>`).join('');
    setHtml(byId('suFacts'), `
      <div><small>Skill calls</small><b>${sum('calls').toLocaleString()}</b><p>${last ? `Last: ${esc(last.name)} in ${esc(this.app(last.app))}, ${esc(this.ago(last.last))}` : this.data.reading ? 'Reading your chats…' : 'No skill was called in this time.'}</p></div>
      <div><small>Tokens from called skills</small><b>${this.short(sum('tokens'))}</b><p>Their text when it was loaded. It then stays in that chat.</p></div>
      <div><small>Tokens for the list of skills</small>${lists ? `<ul>${lists}</ul><p>Sent in every chat, called or not. Fewer skills make it shorter.</p>` : '<b>Unknown</b><p>Only Claude Code and Codex write this down, and there is no such chat yet.</p>'}</div>`);
  },
};
