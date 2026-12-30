// Tools page, "App plugins": each app's own plugins, managed through the app's own command.
const AppPlugins = {
  PAGE: 60,
  apps: null, app: '', where: 'installed', find: '', mine: null, catalog: null, markets: [], shown: 60, turn: 0,

  current() { return this.apps?.find((a) => a.id === this.app); },
  ask: (body) => Local.ask('app-plugins/list', body),
  order(action) { return Local.ask('app-plugins/change', { app: this.app, ...action }); },

  async load() {
    const turn = ++this.turn;
    const stale = () => turn !== this.turn || Tools.part !== 'plugins';
    try {
      const { apps } = await this.ask();
      if (stale()) return;
      this.apps = Array.isArray(apps) ? apps : [];
      if (!this.current()) {
        const next = this.apps.find((a) => a.ready) || this.apps[0];
        Object.assign(this, { app: next?.id || '', mine: null, catalog: null, markets: [] });
      }
      if (!this.apps.length) {
        setHtml(byId('tlActs'), '');
        return this.draw();
      }
      this.drawBar();
      if (!this.current().ready) return this.draw();
      if (!this.mine) this.waiting();
      const mine = await this.ask({ app: this.app });
      if (stale()) return;
      this.mine = mine.plugins || [];
      this.markets = mine.markets || [];
      setText(byId('tlProblem'), mine.problem || '');
      this.draw();
      if (this.where !== 'catalog') return;
      const { plugins } = await this.ask({ app: this.app, catalog: true });
      if (stale()) return;
      this.catalog = plugins || [];
      this.draw();
    } catch (error) {
      if (stale()) return;
      setText(byId('tlProblem'), error.message);
      if (this.apps) setHtml(byId('tlBody'), '');
    }
  },

  waiting() { setHtml(byId('tlBody'), Tools.empty(`Asking ${esc(this.current().name)}…`, 'This can take a few seconds.')); },

  drawBar() {
    if (!byId('apFind')) {
      setHtml(byId('tlActs'), `
        <select class="limit-select" id="apApp" aria-label="App"></select>
        <select class="limit-select" id="apWhere" aria-label="Show"><option value="installed">Installed</option><option value="catalog">All plugins</option></select>
        <div class="search-box"><input id="apFind" type="search" placeholder="Find a plugin" aria-label="Find a plugin" value="${esc(this.find)}" /></div>
        <button class="btn btn-sm" data-act="refresh">Refresh list</button>
        <button class="btn btn-sm" data-act="showMarkets" id="apMarkets">Marketplaces</button>`);
      byId('apWhere').value = this.where;
      byId('apFind').addEventListener('input', (e) => { this.find = e.target.value; this.shown = this.PAGE; this.draw(); });
      byId('apWhere').addEventListener('change', (e) => { this.where = e.target.value; this.shown = this.PAGE; this.load(); });
      byId('apApp').addEventListener('change', (e) => {
        Object.assign(this, { app: e.target.value, mine: null, catalog: null, markets: [], shown: this.PAGE });
        this.load();
      });
    }
    setHtml(byId('apApp'), this.apps.map((a) => `<option value="${a.id}">${esc(a.name)}${a.ready ? '' : ' (not installed)'}</option>`).join(''));
    byId('apApp').value = this.app;
    byId('apMarkets').hidden = !this.current().markets;
    byId('tlActs').querySelectorAll('button').forEach((b) => { b.disabled = !this.current().ready; });
  },

  /// The installed plugin that a row in the catalog stands for.
  installed(p) { return (this.mine || []).find((m) => m.id === p.id || (p.also && m.id === p.also) || (m.also && m.also === p.id)); },

  row(p) {
    const mine = this.where === 'installed' ? p : this.installed(p), button = (act, label, kind = '') =>
      `<button class="btn ${kind} btn-sm" data-act="${act}" data-id="${esc((mine || p).id)}">${label}</button>`;
    let acts = p.installable ? button('install', 'Install', 'btn-accent') : '<span class="shr-tag">Can\'t be installed here</span>';
    if (mine) {
      const change = mine.removable ? (this.current().updates ? button('update', 'Update') : '') + button('remove', 'Remove', 'btn-danger') : '';
      acts = mine.project ? '<span class="shr-tag">Belongs to a project</span>'
        : `<button type="button" class="shr-chip ${mine.on ? 'on' : 'off'}" data-act="flip" data-id="${esc(mine.id)}" data-on="${mine.on ? '' : 1}"
            aria-pressed="${mine.on}" aria-label="${esc(p.name)}">${mine.on ? 'On' : 'Off'}</button>${change}`;
    }
    const from = [p.market, p.version && `version ${p.version}`, p.name === p.id ? '' : p.id].filter(Boolean).join(' · ');
    return `<section class="shr-row panel"><div class="shr-name"><strong>${esc(p.name)}</strong><p>${esc(p.about)}</p><small>${esc(from)}</small></div>
      <div class="shr-row-acts">${acts}</div></section>`;
  },

  draw() {
    if (Tools.part !== 'plugins') return;
    const app = this.current();
    if (!app) return setHtml(byId('tlBody'), Tools.empty('No supported apps found', 'Install a supported app, then open this page again.'));
    if (!app.ready) {
      return setHtml(byId('tlBody'), Tools.empty(`${esc(app.name)} isn't installed as a terminal command`,
        `Exo manages plugins through the app's own command. Install it, start it once, then open this page again.`));
    }
    const list = this.where === 'installed' ? this.mine : this.catalog;
    if (!list || !this.mine) return this.waiting();
    const words = this.find.toLowerCase().split(/\s+/).filter(Boolean);
    const all = list.filter((p) => words.every((w) => [p.name, p.id, p.about, p.market].join(' ').toLowerCase().includes(w)));
    const none = this.find ? Tools.empty('No plugin matches', 'Try other words.')
      : this.where === 'installed' ? Tools.empty('No plugins yet', 'Choose "All plugins" to see what you can install.')
        : Tools.empty('Nothing to install', app.markets ? 'Add a marketplace first.' : 'The app has no plugins in its list.');
    return setHtml(byId('tlBody'), (all.slice(0, this.shown).map((p) => this.row(p)).join('') || none)
      + (all.length > this.shown ? `<button class="btn ch-more" data-act="morePlugins">Show more (${all.length - this.shown} left)</button>` : ''));
  },

  morePlugins() { this.shown += this.PAGE; this.draw(); },
  flip({ id, on }, button) { return Tools.run(() => this.order({ do: 'switch', id, on: !!on }), button); },
  update({ id }, button) { return Tools.run(() => this.order({ do: 'update', id }), button); },
  refresh(_, button) { this.catalog = null; return Tools.run(() => this.order({ do: 'refresh' }), button); },

  install({ id }) {
    Tools.dialog('Install a plugin', `<p>Install <b>${esc(id)}</b> in ${esc(this.current().name)}?</p>
      <p>Plugins can run programs on this computer with your rights. Only install ones you trust.</p>`, 'Install', () => this.order({ do: 'install', id }));
  },

  remove({ id }) {
    Tools.dialog('Remove a plugin', `<p>Remove <b>${esc(id)}</b> from ${esc(this.current().name)}? Exo can't undo this, but you can install it again.</p>`,
      'Remove', () => this.order({ do: 'remove', id }));
  },

  showMarkets() {
    const rows = this.markets.map((m) => `<li><span><b>${esc(m.name)}</b> ${esc(m.source)}</span>${m.removable
      ? `<button type="button" class="btn btn-danger btn-sm" data-act="dropMarket" data-id="${esc(m.name)}">Remove</button>` : '<span class="shr-tag">Built in</span>'}</li>`).join('');
    Tools.dialog(`Marketplaces of ${this.current().name}`, `<ul class="shr-list">${rows || '<li>The list is empty.</li>'}</ul>
      <div class="field"><label for="apSource">Add a marketplace</label>
        <input id="apSource" required placeholder="owner/name, a link, or a folder" spellcheck="false" autocomplete="off" /></div>`, 'Add',
    () => { this.catalog = null; return this.order({ do: 'add_market', source: byId('apSource').value }); });
  },

  dropMarket({ id }) {
    Tools.close();
    this.catalog = null;
    return Tools.run(() => this.order({ do: 'remove_market', name: id }));
  },
};
