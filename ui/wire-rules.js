// The stop between models and apps: the rules an app adds to every request (ECC,
// instructions, skills and so on) and the ones Exo applies on the way.
const Rules = {
  apps: {},
  problem: '',

  async load() {
    try {
      const r = await fetch('/_api/shared/rules', { method: 'POST', headers: { 'Content-Type': 'application/json', 'X-Exo-Editor': '1' }, body: '{}' });
      const d = await r.json();
      if (!d.ok) throw Error(d.message);
      Rules.apps = d.apps;
      Rules.problem = '';
    } catch (e) { Rules.problem = e.message || 'Exo couldn\'t read the rules.'; }
    Rules.paint();
  },

  /* [name, detail, where to change it] for what the app itself adds. */
  own(app) {
    const a = Rules.apps[app], n = (count, word) => Relay.plural(count, word);
    if (!a || a.problem) return [];
    return [
      a.ecc && ['ECC', a.ecc_rules ? n(a.ecc_rules, 'rule') : 'Installed', '', 'ecc'],
      a.instructions && ['Instructions', 'Your own text', 'tools:texts'],
      a.skills && ['Skills', String(a.skills), 'tools:skills'],
      a.agents && ['Agents', String(a.agents)],
      a.servers && ['MCP servers', String(a.servers), 'tools:servers'],
      a.hooks && ['Hooks', String(a.hooks)],
    ].filter(Boolean);
  },
  exo() {
    const s = S.settings || {};
    return [
      ['Model lock', 'On', 'settings:proxy'],
      s.privacy_filter_enabled && ['Hide secrets', 'On', 'settings:privacy'],
      s.model_upgrader_enabled && ['Model upgrades', 'On', 'settings:upgrades'],
      s.external_cache_enabled && ['Answer cache', 'On', 'settings:caching'],
    ].filter(Boolean);
  },
  /* Why the app's own rules aren't listed. */
  why(app) {
    return Rules.problem || Rules.apps[app]?.problem || (Rules.apps[app] ? 'It adds nothing of its own.' : 'Exo can\'t read this app\'s own rules.');
  },

  row([name, detail, go = '', cls = '']) {
    const inside = `<b>${name}</b><span>${esc(detail)}</span>`;
    return go ? `<button type="button" class="rule ${cls}" data-go-rule="${go}" title="Open ${name}">${inside}</button>` : `<div class="rule ${cls}">${inside}</div>`;
  },
  /* Everything about the open app. */
  full(app) {
    const own = Rules.own(app);
    return `<div class="rule-card" data-rules="${app}"><h3>Rules</h3>
      <h4>From ${esc(AppRail.name(app))}</h4>${own.map(Rules.row).join('') || `<p>${esc(Rules.why(app))}</p>`}
      <h4>From Exo</h4>${Rules.exo().map(Rules.row).join('')}</div>`;
  },
  /* One small card for each app that uses the shown provider. */
  brief(app) {
    const own = Rules.own(app), names = own.map(([name]) => name), ecc = names.includes('ECC');
    const rest = names.filter((name) => name !== 'ECC').join(', ');
    return `<button type="button" class="rule-card brief" data-rules="${app}" title="${esc(AppRail.name(app))}: ${esc(names.join(', ') || Rules.why(app))}">
      <span>${AppRail.mark(app, 15)}${ecc ? '<b class="ecc">ECC</b>' : `<b>${names.length ? 'Rules' : 'No own rules'}</b>`}</span><small>${esc(rest || 'Exo\'s rules only')}</small></button>`;
  },
  /* The apps to show, in the order of the list on the right. */
  shown() {
    if (Board.app) return [Board.app];
    return AppRail.APPS.map(([id]) => id).filter((id) => AppRail.uses(id).models.some((m) => m.provider === selectedPid));
  },
  paint() {
    const apps = Rules.shown();
    byId('ruleList').hidden = !apps.length;
    setHtml(byId('ruleList'), Board.app ? Rules.full(Board.app) : apps.map(Rules.brief).join(''));
    Board.soon();
  },
  card(app) { return byId('ruleList').querySelector(`[data-rules="${app}"]`); },

  attach() {
    byId('ruleList').addEventListener('click', (e) => {
      const go = e.target.closest('[data-go-rule]')?.dataset.goRule, card = e.target.closest('.brief');
      if (card) Board.open(card.dataset.rules);
      if (!go) return;
      const [page, part] = go.split(':');
      if (page === 'tools') Tools.changePart(part);
      switchView(page);
      if (page === 'settings') SettingsPage.go(part);
    });
    byId('ruleList').addEventListener('scroll', Board.soon, { passive: true });
    new ResizeObserver(Board.soon).observe(byId('ruleList'));
  },
};
