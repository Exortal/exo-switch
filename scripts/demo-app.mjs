// Stands in for the apps' own commands in the demo (see demo.mjs). It keeps its
// state in the demo's profile and answers in the same form as the real programs.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const [app, ...args] = process.argv.slice(2);
const store = path.join(path.dirname(fileURLToPath(import.meta.url)), `${app}.json`);
const CATALOG = {
  claude: { 'demo-market': [['code-review', 'Reviews a change before you commit it.'], ['frontend-design', 'Helps build pages that look good.'],
    ['test-writer', 'Writes tests for the code you change.'], ['release-notes', 'Turns commits into release notes.'], ['db-helper', 'Explains and checks SQL.']] },
  codex: { 'demo-official': [['github', 'Works with issues and pull requests.'], ['figma', 'Reads designs.'], ['sentry', 'Looks up errors.']] },
  grok: { 'demo-market': [['web-research', 'Collects sources about a topic.'], ['diagrams', 'Draws diagrams from text.']] },
  mcode: { official: [['computer-use', 'Uses the mouse and keyboard.'], ['browser-use', 'Uses a browser.']] },
  openclaw: { clawhub: [['@demo/calendar', 'Reads your calendar.'], ['@demo/notes', 'Keeps notes.']] },
};
const fresh = () => {
  const markets = Object.fromEntries(Object.keys(CATALOG[app] || {}).map((m) => [m, `demo/${m}`]));
  const [market, list] = Object.entries(CATALOG[app])[0];
  return { markets, installed: { [idOf(list[0][0], market)]: { on: true }, [idOf(list[1][0], market)]: { on: false } } };
};
const idOf = (name, market) => (['grok', 'openclaw'].includes(app) ? name.split('/').pop() : `${name}@${market}`);
const print = (value) => console.log(JSON.stringify(value));
const fail = (why) => { console.error(`Error: ${why}`); process.exit(1); };
const read = (file) => { try { return fs.readFileSync(file, 'utf8'); } catch { return ''; } };

// Pi keeps its packages in its settings file, so there is nothing else to store.
if (app === 'pi') {
  const doc = JSON.parse(read('settings.json') || '{}');
  const source = (p) => p.source || p, list = doc.packages || [], id = args[1];
  const save = (packages) => fs.writeFileSync('settings.json', JSON.stringify({ ...doc, packages }, null, 2));
  if (args[0] === 'list') console.log(list.length ? 'User packages:\n' + list.map((p) => `  ${source(p)}\n    ${process.cwd()}`).join('\n') : 'No packages installed.');
  if (args[0] === 'install' && !list.some((p) => source(p) === id)) save([...list, id]);
  if (args[0] === 'remove') save(list.filter((p) => source(p) !== id));
  if (args[0] === 'update') console.log(`Updated ${id}`);
  process.exit(0);
}

const state = JSON.parse(read(store) || 'null') || fresh();
const save = () => fs.writeFileSync(store, JSON.stringify(state));
const [, verb, target, extra] = args;
const all = Object.entries(CATALOG[app]).filter(([m]) => state.markets[m])
  .flatMap(([market, list]) => list.map(([name, about]) => ({ name, about, market, id: idOf(name, market) })));

/// Codex and Grok keep the switches in their settings.
const codexOff = (id) => new RegExp(`\\[plugins\\."${id}"\\][^\\[]*enabled = false`).test(read('config.toml'));
function grokSwitch(id, on) {
  const text = read('config.toml'), found = text.match(/^disabled = \[(.*)\]$/m);
  const names = (found?.[1] || '').split(',').map((n) => n.trim()).filter((n) => n && n !== `"${id}"`);
  const line = `disabled = [${[...names, ...(on ? [] : [`"${id}"`])].join(', ')}]`;
  fs.writeFileSync('config.toml', found ? text.replace(found[0], line) : `${text}\n[plugins]\n${line}\n`);
}
function switchTo(id, on) {
  if (!state.installed[id]) fail(`Plugin "${id}" is not installed`);
  state.installed[id].on = on;
  if (app === 'grok') grokSwitch(id, on);
}

function show(available) {
  const mine = Object.keys(state.installed).map((id) => ({ ...(all.find((p) => p.id === id) || { name: id.split('@')[0], about: '', market: id.split('@')[1] }), id }));
  const rest = all.filter((p) => !state.installed[p.id]);
  const form = (p, installed) => ({ pluginId: p.id, name: p.name, description: p.about, version: '1.0.0', marketplaceName: p.market, installed,
    enabled: installed && (app === 'codex' ? !codexOff(p.id) : state.installed[p.id].on) });
  if (app === 'openclaw') return print({ plugins: mine.map((p) => ({ ...form(p, true), id: p.id, origin: 'global' })) });
  if (app === 'grok') return print([...mine.map((p) => ({ ...form(p, true), status: 'installed', marketplace: p.market })),
    ...(available ? rest.map((p) => ({ ...form(p, false), status: 'available', marketplace: p.market })) : [])]);
  const installed = mine.map((p) => ({ ...form(p, true), id: p.id, scope: 'user' }));
  if (app === 'claude' && !available) return print(installed);
  return print({ installed, available: available ? rest.map((p) => form(p, false)) : [] });
}

function market() {
  const name = extra?.split('/').pop();
  if (target === 'entries') return print({ entries: all.map((p) => ({ id: p.name, label: p.name.split('/').pop(), version: '1.0.0' })) });
  if (target === 'add') state.markets[name] = extra;
  if (target === 'remove') delete state.markets[extra];
  save();
  if (target !== 'list') return print({ outcome: 'ok' });
  const list = Object.entries(state.markets);
  if (app === 'codex') return print({ marketplaces: list.map(([n]) => ({ name: n, root: '.' })) });
  return print(list.map(([n, s]) => (app === 'grok' ? { name: n, kind: 'git', source: { repo: s } } : { name: n, source: 'github', repo: s })));
}

if (verb === 'list') show(args.includes('--available'));
else if (verb === 'marketplace') market();
else {
  const id = target.replace('clawhub:', '').replace(/^.*\//, app === 'openclaw' ? '' : '$&');
  if (['install', 'add'].includes(verb)) {
    if (!all.some((p) => p.id === id)) fail(`Plugin "${id}" was not found`);
    state.installed[id] = { on: true };
  } else if (['uninstall', 'remove'].includes(verb)) delete state.installed[id];
  else if (verb === 'enable' || verb === 'disable') switchTo(id, verb === 'enable');
  save();
  if (app === 'claude') print({ outcome: 'ok', updateOutcome: verb === 'update' ? 'up_to_date' : undefined });
  else console.log(`${id} is up to date`);
}
