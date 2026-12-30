// Tools page, "Find skills": skills in GitHub repositories and at skills.sh, and updates
// for the ones that were installed from there.
const Finder = {
  PAGE: 60, WEB: '@web',
  from: '', find: '', all: null, web: [], shown: 60, turn: 0, timer: 0, newer: new Map(),

  async load() {
    clearTimeout(this.timer);
    this.drawBar();
    if (this.all) this.draw();
    else setHtml(byId('tlBody'), Tools.empty('Looking for skills…', 'The first time takes a little longer: Exo downloads each repository in your list.'));
    if (this.from === this.WEB) return this.search();
    return this.browse(false);
  },

  /// Runs `ask`, and drops the answer when something newer was asked or the part was left.
  async latest(ask, use) {
    const turn = ++this.turn;
    try {
      const data = await ask();
      if (turn !== this.turn || Tools.part !== 'find') return;
      use(data);
      setText(byId('tlProblem'), '');
      this.drawBar();
      this.draw();
    } catch (error) {
      if (turn === this.turn && Tools.part === 'find') setText(byId('tlProblem'), error.message);
    }
  },

  /// Asks for each repository on its own, and shows it as soon as it is there.
  async browse(again) {
    const turn = ++this.turn;
    const stale = () => turn !== this.turn || Tools.part !== 'find';
    try {
      const { sources } = await Local.ask('skill-finder/list', { do: 'sources' });
      if (stale()) return;
      const before = this.all || { sources: [], skills: [] };
      this.all = {
        sources: sources.map((id) => ({ count: 0, ...before.sources.find((s) => s.id === id), id, waiting: true })),
        skills: before.skills.filter((s) => sources.includes(s.source)),
      };
      this.drawBar();
      this.draw();
      setText(byId('tlProblem'), '');
      await Promise.all(sources.map(async (id) => {
        try {
          const got = await Local.ask('skill-finder/list', { do: 'browse', again, source: id });
          if (!stale()) this.arrived(id, got);
        } catch (error) {
          if (stale()) return;
          this.arrived(id, { sources: [{ id, count: 0, problem: id + ': ' + error.message }], skills: [] });
        }
      }));
    } catch (error) {
      if (stale()) return;
      for (const source of this.all?.sources || []) source.waiting = false;
      setText(byId('tlProblem'), error.message);
      this.draw();
    }
  },

  arrived(id, got) {
    const order = this.all.sources.map((s) => s.id);
    const skills = [...this.all.skills.filter((s) => s.source !== id), ...got.skills];
    this.all = {
      sources: this.all.sources.map((s) => (s.id === id ? { ...got.sources[0], id, waiting: false } : s)),
      skills: skills.sort((a, b) => order.indexOf(a.source) - order.indexOf(b.source)),
    };
    setText(byId('tlProblem'), '');
    this.drawBar();
    this.draw();
  },

  search() {
    const words = this.find.trim();
    if (words.length < 2) { this.turn++; this.web = []; return this.draw(); }
    return this.latest(() => Local.ask('skill-finder/list', { do: 'search', words }), (data) => { this.web = data.skills; });
  },

  drawBar() {
    if (!byId('sfFind')) {
      setHtml(byId('tlActs'), `
        <div class="search-box"><input id="sfFind" type="search" placeholder="Find a skill" aria-label="Find a skill" value="${esc(this.find)}" /></div>
        <select class="limit-select" id="sfFrom" aria-label="Where to look"></select>
        <button class="btn btn-sm" data-act="lookAgain">Look again</button>
        <button class="btn btn-sm" data-act="sources">Repositories</button>`);
      byId('sfFind').addEventListener('input', (e) => this.typed(e.target.value));
      byId('sfFrom').addEventListener('change', (e) => { this.from = e.target.value; this.shown = this.PAGE; this.load(); });
    }
    const sources = this.all?.sources || [];
    if (this.from !== this.WEB && !sources.some((s) => s.id === this.from)) this.from = '';
    const option = (value, name) => `<option value="${esc(value)}"${value === this.from ? ' selected' : ''}>${esc(name)}</option>`;
    setHtml(byId('sfFrom'), option('', 'All my repositories') + sources.map((s) => option(s.id, `${s.id} (${s.count})`)).join('')
      + option(this.WEB, 'Everywhere (skills.sh)'));
    byId('sfFrom').value = this.from;
  },

  typed(text) {
    this.find = text;
    this.shown = this.PAGE;
    clearTimeout(this.timer);
    if (this.from === this.WEB) {
      this.turn++;
      this.timer = setTimeout(() => this.search(), 350);
    }
    else this.draw();
  },

  matching() {
    if (this.from === this.WEB) return this.web;
    const words = this.find.toLowerCase().split(/\s+/).filter(Boolean);
    return (this.all?.skills || []).filter((s) => (!this.from || s.source === this.from)
      && words.every((w) => (s.name + ' ' + s.about + ' ' + s.source).toLowerCase().includes(w)));
  },

  review(page) {
    if (typeof page !== 'string' || /[\x00-\x20\\]/.test(page)) return '';
    try {
      const url = new URL(page);
      if (url.protocol !== 'https:' || url.username || url.password || url.port
          || !['github.com', 'skills.sh'].includes(url.hostname)) return '';
      return ` · <a href="${esc(url.href)}" target="_blank" rel="noopener noreferrer">Read it first</a>`;
    } catch { return ''; }
  },

  row(s, i) {
    const button = { yes: '<span class="shr-tag">Installed</span>', other: '<span class="shr-tag" title="You have a different skill with this name.">Name in use</span>' }[s.have]
      || `<button class="btn btn-accent btn-sm" data-act="choose" data-at="${i}">Install</button>`;
    return `<section class="shr-row panel">
      <div class="shr-name"><strong>${esc(s.name)}</strong><p>${esc(s.about)}</p>
        <small>${esc(s.source)}${s.installs ? ` · ${Local.count(s.installs, 'install')}` : ''}${this.review(s.page)}</small></div>
      <div class="shr-row-acts">${button}</div></section>`;
  },

  draw() {
    if (Tools.part !== 'find') return;
    const all = this.matching(), web = this.from === this.WEB;
    const broken = web ? [] : (this.all?.sources || []).filter((s) => s.problem);
    const waiting = web ? [] : (this.all?.sources || []).filter((s) => s.waiting && !s.count).map((s) => s.id);
    const none = waiting.length ? '' : web && this.find.trim().length < 2
      ? Tools.empty('Search all public skills', 'Type at least two letters. skills.sh gets the words you type, and nothing else.')
      : Tools.empty('No skill matches', web ? 'Try other words.' : 'Try other words, or choose "Everywhere" to search more places.');
    setHtml(byId('tlBody'), broken.map((s) => `<p class="ch-note bad">${esc(s.problem)}</p>`).join('')
      + (waiting.length ? `<p class="ch-note">Downloading ${esc(waiting.join(', '))}…</p>` : '')
      + (all.slice(0, this.shown).map((s, i) => this.row(s, i)).join('') || none)
      + (all.length > this.shown ? `<button class="btn ch-more" data-act="moreFound">Show more (${all.length - this.shown} left)</button>` : ''));
  },

  moreFound() { this.shown += this.PAGE; this.draw(); },
  async lookAgain(_, button) {
    button.disabled = true;
    await (this.from === this.WEB ? this.search() : this.browse(true));
    button.disabled = false;
  },

  choose({ at }) {
    const skill = this.matching()[at];
    if (!skill) return;
    const apps = Tools.apps().filter((a) => a.installed);
    Tools.dialog(`Install ${skill.name}`, `
      <p>From <b>${esc(skill.source)}</b>. A skill tells an app what to do and can bring its own programs. Only install ones you trust.</p>
      <fieldset class="shr-apps"><legend>Switch on for</legend>${apps.map((a) =>
        `<label><input type="checkbox" value="${a.id}" checked /> ${esc(a.name)}</label>`).join('')}</fieldset>`, 'Install', () => Local.ask('skill-finder/change', {
      do: 'install', source: skill.source, path: skill.path, name: skill.name,
      apps: [...document.querySelectorAll('.shr-apps input:checked')].map((box) => box.value),
    }));
  },

  sources() {
    const rows = (this.all?.sources || []).map((s) => `<li><span>${esc(s.id)}</span>
      <button type="button" class="btn btn-danger btn-sm" data-act="dropSource" data-id="${esc(s.id)}">Remove</button></li>`).join('');
    Tools.dialog('Repositories', `<ul class="shr-list">${rows || '<li>The list is empty.</li>'}</ul>
      <div class="field"><label for="sfAdd">Add a GitHub repository</label>
        <input id="sfAdd" required placeholder="owner/name" spellcheck="false" autocomplete="off" /></div>`, 'Add',
    () => Local.ask('skill-finder/change', { do: 'add_source', source: byId('sfAdd').value }));
  },

  async dropSource({ id }) {
    Tools.close();
    await Tools.send({ do: 'remove_source', source: id }, 'skill-finder/change');
  },

  /// Looks online for newer versions of installed skills. The Skills part shows them.
  async check(button) {
    button.disabled = true;
    try {
      const { newer, problems } = await Local.ask('skill-finder/list', { do: 'updates', again: true });
      this.newer = new Map(newer.map((s) => [s.name, s.edited]));
      const found = newer.length ? `${Local.count(newer.length, 'skill')} can be updated` : 'Your skills are up to date';
      toast([problems.length && !newer.length ? '' : found, ...problems].filter(Boolean).join('. '), problems.length ? 9000 : 4000);
    } catch (error) {
      toast(error.message, 9000);
    }
    button.disabled = false;
    if (Tools.part === 'skills') Tools.drawSkills();
  },

  update(name) {
    const run = () => Local.ask('skill-finder/change', { do: 'update', name }).then((done) => { this.newer.delete(name); return done; });
    if (!this.newer.get(name)) return Tools.run(run);
    return Tools.dialog(`Update ${name}`, `<p>You changed this skill on this computer. The new version replaces your changes. Your old copy moves to Exo's removed_skills folder.</p>`, 'Update', run);
  },
};
