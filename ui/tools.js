// The Tools page: MCP servers, instructions and skills, kept once and shared with every app.
// "On this PC" is in tool-scan.js, "Find skills" in skill-finder.js and "App plugins" in app-plugins.js.
const Tools = {
  PAGE: 100,
  part: 'servers', data: null, skills: null, shown: 100, find: '', only: '', turn: 0, busy: false,
  HINTS: {
    on: 'on',
    off: 'off',
    changed: 'someone changed this in the app. Click to put Exo\'s version back',
    missing: 'someone removed this from the app. Click to add it again',
    own: 'the app has its own with this name. Exo leaves it alone',
    unknown: 'Exo can\'t read this app\'s file',
    none: 'it isn\'t in a skill folder, so Exo can\'t switch it',
  },
  MARKS: { on: '<path d="m5 12.5 4.5 4.5L19 7.5"/>', changed: '<path d="M12 6v7m0 4v.5"/>', missing: '<path d="M12 6v7m0 4v.5"/>', own: '<path d="M6 12h12"/>', unknown: '<path d="M12 6v7m0 4v.5"/>' },

  open() {
    if (!byId('tlBody')) this.build();
    this.load();
  },

  build() {
    byId('view-tools').innerHTML = `<div class="shr">
      <nav class="shr-nav" aria-label="What to share">
        <h2>Shared tools</h2>
        ${[['servers', 'MCP servers'], ['texts', 'Instructions'], ['skills', 'Skills'], ['scan', 'On this PC'], ['find', 'Find skills'], ['plugins', 'App plugins']].map(([id, name]) =>
          `<button type="button" data-part="${id}"><i></i><span>${name}</span><small data-count="${id}"></small></button>`).join('')}
        <div class="shr-sync"><button class="btn btn-sm" data-act="sync" id="tlSync">Sync with apps</button>
          <button class="btn btn-sm" id="tlUndo" data-act="undo" hidden></button>
          <p>Sync puts everything that is ticked back into the apps, if something changed or removed it there.</p></div>
      </nav>
      <div class="shr-main">
        <header class="shr-top"><div><h2 id="tlHead"></h2><p id="tlAbout"></p></div><div class="shr-acts" id="tlActs"></div></header>
        <p class="ch-note bad" id="tlProblem" role="alert"></p>
        <section class="sku" id="tlUse" aria-label="Skill use" hidden>
          <div class="ch-seg" role="group" aria-label="Time">${[[7, '7 days'], [30, '30 days'], [0, 'All time']].map(([days, name]) =>
            `<button type="button" data-act="useDays" data-days="${days}" aria-pressed="${SkillUse.days === days}">${name}</button>`).join('')}</div>
          <div class="sku-facts" id="suFacts"></div></section>
        <div class="shr-body" id="tlBody"></div>
      </div>
      <div class="mx-menu" id="tlMenu" popover></div>
      <dialog class="tool-dialog" id="tlDialog" aria-labelledby="tlTitle"></dialog>
    </div>`;
    const view = byId('view-tools');
    view.addEventListener('click', (e) => {
      const button = e.target.closest('button');
      if (!button || button.disabled) return;
      const { part, act } = button.dataset;
      if (part) {
        this.changePart(part);
        this.load();
      }
      const other = this.other();
      if (act) (other?.[act] ? other : this)[act](button.dataset, button);
    });
    view.addEventListener('input', (e) => {
      if (e.target.id !== 'tlFind') return;
      this.find = e.target.value;
      this.shown = this.PAGE;
      this.drawSkills();
    });
    view.addEventListener('change', (e) => {
      if (e.target.id === 'tlSort') { SkillUse.sort = e.target.value; this.drawSkills(); }
      if (e.target.id === 'tlOnly') { this.only = e.target.value; this.shown = this.PAGE; this.drawSkills(); }
      if (e.target.id === 'tlKind') this.kind();
      if (e.target.dataset.act === 'pick') ToolScan.pick(e.target.dataset.key, e.target.checked);
      if (e.target.dataset.act === 'pickAll') ToolScan.pickAll(e.target.checked);
    });
    view.addEventListener('submit', (e) => { e.preventDefault(); this.submit(); });
  },

  changePart(part) {
    if (part !== this.part) {
      // Also used by Rules, which can open Tools before its first render.
      this.turn++;
      if (this.part === 'find') { clearTimeout(Finder.timer); Finder.turn++; }
      if (this.part === 'plugins') AppPlugins.turn++;
      for (const id of ['tlBody', 'tlActs', 'tlMenu']) setHtml(byId(id), '');
      setText(byId('tlProblem'), '');
      this.rows = [];
      this.part = part;
    }
    this.shown = this.PAGE;
  },

  ABOUT: {
    servers: ['MCP servers', 'Tick the apps that should have each server. Click an app\'s icon to switch its whole column.'],
    texts: ['Instructions', 'What an app reads before every chat. An app reads one text at a time.'],
    skills: ['Skills', 'Tick the apps that should have each skill, and see which ones are really called.'],
    scan: ['On this PC', 'Skills and MCP servers that other programs, projects and plugins already have. Exo copies what you tick and leaves the originals alone.'],
    find: ['Find skills', 'Install skills from GitHub repositories and skills.sh.'],
    plugins: ['App plugins', 'The apps\' own plugins and marketplaces.'],
  },

  /// The parts that have a file of their own.
  other() { return { scan: ToolScan, find: Finder, plugins: AppPlugins }[this.part]; },

  async load() {
    const turn = ++this.turn;
    try {
      const [data, skills] = await Promise.all([
        Local.ask('shared/list'),
        this.part === 'skills' ? Local.ask('shared/skills') : null,
      ]);
      if (turn !== this.turn) return;
      this.data = data;
      if (skills) this.skills = skills.skills;
      setText(byId('tlProblem'), '');
      this.draw();
    } catch (error) {
      if (turn === this.turn) setText(byId('tlProblem'), error.message);
    }
  },

  /// Sends one change, then shows how things really are now.
  send(change, path = 'shared/change') { return this.run(() => Local.ask(path, change)); },

  async run(work, button) {
    if (this.busy) { toast('Exo is still busy with the last change.'); return false; }
    this.busy = true;
    if (button) button.disabled = true;
    let done = null, problem = null;
    try {
      done = (await work()).message;
    } catch (error) {
      problem = error.message;
    }
    this.busy = false;
    if (button) button.disabled = false;
    toast(problem || done, problem ? 9000 : 4000);
    await this.load();
    return !problem;
  },

  apps() { return this.data.apps; },

  draw() {
    document.querySelectorAll('.shr-nav [data-part]').forEach((b) => {
      if (b.dataset.part === this.part) b.setAttribute('aria-current', 'page');
      else b.removeAttribute('aria-current');
    });
    const counts = { servers: this.data.servers.servers.length, texts: this.data.instructions.instructions.length, skills: this.skills?.length };
    for (const [part, n] of Object.entries(counts)) setText(document.querySelector(`[data-count="${part}"]`), n ? String(n) : '');
    setText(byId('tlHead'), this.ABOUT[this.part][0]);
    setText(byId('tlAbout'), this.ABOUT[this.part][1]);
    byId('tlUse').hidden = this.part !== 'skills';
    const undo = byId('tlUndo'), last = this.data.undo;
    undo.hidden = !last || !['servers', 'texts'].includes(this.part);
    undo.textContent = 'Undo last change';
    undo.title = last ? `${last.what} (${new Date(last.time).toLocaleString()})` : '';
    if (this.part === 'servers') this.drawServers();
    if (this.part === 'texts') this.drawTexts();
    if (this.part === 'skills') { this.drawSkillBar(); SkillUse.load(); }
    this.other()?.load();
  },

  /// A table: one line for each thing and one column for each app. `rows` have an `id`,
  /// a `head` and `state(app)`. A click on an app's icon switches its whole column.
  table(rows, more = '', facts = []) {
    this.rows = rows;
    const apps = this.columns(), what = { servers: 'Server', texts: 'Instructions', skills: 'Skill' }[this.part];
    const on = (app) => rows.filter((r) => r.state(app.id) === 'on').length;
    return `<div class="mx-scroll panel"><table class="mx"><thead><tr><th scope="col">${what}</th>${facts.map(([name, about]) => `<th scope="col" class="mx-fact" title="${about}">${name}</th>`).join('')}<th scope="col" class="mx-all">All apps</th>
      ${apps.map((a) => `<th scope="col"><button type="button" class="mx-app" data-act="column" data-app="${a.id}" title="${esc(a.name)}: ${on(a)} of ${rows.length} on" aria-label="${esc(a.name)}: ${on(a)} of ${rows.length} on">${AppRail.mark(a.id, 18)}<small>${on(a)}</small></button></th>`).join('')}</tr></thead>
      <tbody>${rows.map((r, i) => `<tr><th scope="row">${r.head}</th>${(r.facts || []).map((f) => `<td class="mx-fact">${f}</td>`).join('')}<td class="mx-all">${this.allCell(r, i)}</td>${apps.map((a) => this.cell(r, i, a)).join('')}</tr>`).join('')}</tbody></table></div>${more}`;
  },
  /// Apps that aren't on this computer only show when something is on for them.
  columns() { return this.apps().filter((a) => a.installed || this.rows.some((r) => !['off', 'none'].includes(r.state(a.id)))); },
  box: (state, mark, attrs, label) => `<button type="button" class="mx-box ${state}" ${attrs} title="${esc(label)}" aria-label="${esc(label)}"><i><svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" stroke-width="3" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${mark || ''}</svg></i></button>`,
  cell(row, i, app) {
    const state = row.state(app.id), fixed = ['own', 'unknown', 'none'].includes(state) || (!app.installed && state === 'off');
    return `<td>${this.box(state, this.MARKS[state], `data-act="flip" data-row="${i}" data-app="${app.id}" aria-pressed="${state === 'on'}"${fixed ? ' disabled' : ''}`,
      `${row.name}, ${app.name}: ${this.HINTS[state]}`)}</td>`;
  },
  allCell(row, i) {
    const off = this.changes([row], true).length, on = this.changes([row], false).length, state = !on ? 'off' : off ? 'some' : 'on';
    return this.box(state, { on: this.MARKS.on, some: this.MARKS.own }[state], `data-act="everywhere" data-row="${i}" data-on="${off ? 1 : ''}" aria-pressed="${state === 'on' ? 'true' : state === 'some' ? 'mixed' : 'false'}"${off || on ? '' : ' disabled'}`,
      `${row.name}: switch ${off ? 'on' : 'off'} in every app`);
  },
  /// What a click on "all" would really change, as [what, app].
  changes(rows, on, only) {
    const apps = this.columns().filter((a) => (only ? a.id === only : true) && (!on || a.installed));
    const wanted = on ? ['off', 'missing', 'changed'] : ['on', 'missing', 'changed'];
    return rows.flatMap((r) => apps.filter((a) => wanted.includes(r.state(a.id))).map((a) => [r.id, a.id]));
  },
  switchAll(pairs, on) { return this.send({ do: 'switch', what: this.part, pairs, on }); },
  flip({ row, app }) { return this.switchAll([[this.rows[row].id, app]], this.rows[row].state(app) !== 'on'); },
  everywhere({ row, on }) { return this.switchAll(this.changes([this.rows[row]], !!on), !!on); },

  /// The small menu under an app's icon.
  column({ app }, button) {
    const menu = byId('tlMenu'), rows = this.part === 'skills' ? this.skillRows(this.matching()) : this.rows;
    const n = (on) => this.changes(rows, on, app).length, item = (on, word) => `<button type="button" class="btn btn-sm" data-act="switchColumn" data-app="${app}" data-on="${on ? 1 : ''}"${n(on) ? '' : ' disabled'}>Switch ${n(on)} ${word}</button>`;
    const one = this.part === 'texts';
    menu.innerHTML = `<strong>${AppRail.mark(app, 16)} ${esc(this.apps().find((a) => a.id === app).name)}</strong>
      <p>${rows.filter((r) => r.state(app) === 'on').length} of ${rows.length}${this.part === 'skills' && (this.find || this.only) ? ' found' : ''} on</p>
      ${one ? '<p>An app reads one text at a time, so choose it in the table.</p>' : item(true, 'on')}${item(false, 'off')}`;
    menu.showPopover();
    const at = button.getBoundingClientRect();
    menu.style.left = Math.max(8, Math.min(at.left, innerWidth - menu.offsetWidth - 8)) + 'px';
    menu.style.top = at.bottom + 4 + 'px';
  },
  switchColumn({ app, on }) {
    byId('tlMenu').hidePopover();
    const rows = this.part === 'skills' ? this.skillRows(this.matching()) : this.rows;
    return this.switchAll(this.changes(rows, !!on, app), !!on);
  },

  empty: (title, text) => `<div class="shr-empty"><strong>${title}</strong><p>${text}</p></div>`,

  drawServers() {
    const { servers, waiting } = this.data.servers;
    setHtml(byId('tlActs'), `
      ${waiting ? `<button class="btn btn-sm" data-act="importServers">Add ${waiting} from your apps</button>` : ''}
      <button class="btn btn-accent btn-sm" data-act="editServer">Add server</button>`);
    const rows = servers.map((s) => {
      const where = s.spec.type === 'stdio' ? [s.spec.command, ...s.spec.args].join(' ') : s.spec.url;
      return { id: s.name, name: s.name, state: (app) => s.states[app] || 'off',
        head: `<strong>${esc(s.name)}</strong><code title="${esc(where)}">${esc(where)}</code>${this.rowActs('Server', s.name)}` };
    });
    setHtml(byId('tlBody'), rows.length ? this.table(rows) : this.empty('No shared MCP servers yet', 'MCP servers give the apps extra abilities, such as reading a database or a website.'));
  },

  rowActs: (what, id) => `<div class="mx-acts"><button type="button" data-act="edit${what}" data-id="${esc(id)}">Edit</button><button type="button" data-act="delete${what}" data-id="${esc(id)}">Remove</button></div>`,

  drawTexts() {
    const { instructions, states, waiting } = this.data.instructions;
    const name = (id) => this.apps().find((a) => a.id === id)?.name || id;
    setHtml(byId('tlActs'), `
      ${waiting.map((app) => `<button class="btn btn-sm" data-act="copyText" data-app="${app}">Add ${esc(name(app))}'s own</button>`).join('')}
      <button class="btn btn-accent btn-sm" data-act="editText">Write instructions</button>`);
    const rows = instructions.map((i) => ({ id: i.id, name: i.name, state: (app) => (i.apps.includes(app) ? states[app] : 'off'),
      head: `<strong>${esc(i.name)}</strong><p>${esc(i.text.trim().slice(0, 200))}</p>${this.rowActs('Text', i.id)}` }));
    setHtml(byId('tlBody'), rows.length ? this.table(rows) : this.empty('No shared instructions yet',
      'Instructions are what an app reads before every chat, such as CLAUDE.md or AGENTS.md. An app reads one at a time.'));
  },

  drawSkillBar() {
    if (!byId('tlSort')) {
      setHtml(byId('tlActs'), `
        <div class="search-box"><input id="tlFind" type="search" placeholder="Find a skill" aria-label="Find a skill" value="${esc(this.find)}" /></div>
        <select class="limit-select" id="tlOnly" aria-label="Show"><option value="">All skills</option><option value="shared">Shared by Exo</option><option value="called">Called</option><option value="never">Never called</option></select>
        <select class="limit-select" id="tlSort" aria-label="Order"><option value="name">By name</option><option value="calls">Most called</option><option value="tokens">Most tokens</option><option value="last">Called last</option></select>
        <button class="btn btn-sm" data-act="checkSkills">Check for updates</button>`);
      byId('tlOnly').value = this.only;
      byId('tlSort').value = SkillUse.sort;
    }
    this.drawSkills();
  },

  matching() {
    const words = this.find.toLowerCase().split(/\s+/).filter(Boolean);
    const wanted = { shared: (s) => s.shared, called: (s) => SkillUse.get(s.name), never: (s) => !SkillUse.get(s.name) }[this.only];
    return SkillUse.order([...this.skills, ...SkillUse.extra()]).filter((s) => (!wanted || wanted(s))
      && words.every((w) => (s.name + ' ' + s.about).toLowerCase().includes(w)));
  },

  skillRows(skills) {
    return skills.map((s) => ({ id: s.name, name: s.name, facts: SkillUse.cells(s.name), state: (app) => (s.states ? s.states[app] || 'off' : 'none'),
      head: `<strong>${esc(s.name)}</strong><p title="${esc(s.about)}">${esc(s.about)}</p>${s.from ? `<small>${esc(s.from)}</small>` : ''}
        ${s.shared ? `<div class="mx-acts">${Finder.newer.has(s.name) ? `<button type="button" data-act="updateSkill" data-id="${esc(s.name)}">Update</button>` : ''}<button type="button" data-act="deleteSkill" data-id="${esc(s.name)}">Remove</button></div>` : ''}` }));
  },

  drawSkills() {
    const all = this.matching(), rows = all.slice(0, this.shown);
    setHtml(byId('tlBody'), rows.length ? this.table(this.skillRows(rows), all.length > rows.length
      ? `<button class="btn ch-more" data-act="moreSkills">Show more (${all.length - rows.length} left)</button>` : '', SkillUse.COLUMNS)
      : this.empty(this.find || this.only ? 'No skill matches' : 'No skills yet', 'Skills are folders with a SKILL.md that teach an app how to do something.'));
  },

  checkSkills(_, button) { return Finder.check(button); },
  updateSkill({ id }) { return Finder.update(id); },
  moreSkills() { this.shown += this.PAGE; this.drawSkills(); },
  deleteSkill({ id }) { return this.send({ do: 'delete_skill', name: id }); },
  deleteServer({ id }) { return this.send({ do: 'delete_server', name: id }); },
  importServers() { return this.send({ do: 'import_servers' }); },
  deleteText({ id }) { return this.send({ do: 'delete_instructions', id }); },
  copyText({ app }) { return this.send({ do: 'copy_instructions', app }); },
  undo() { return this.send({ do: 'undo' }); },
  sync(_, button) { return this.run(() => Local.ask('shared/change', { do: 'sync' }), button); },
  useDays({ days }, button) {
    SkillUse.days = Number(days);
    for (const b of button.parentElement.children) b.setAttribute('aria-pressed', String(b === button));
    return SkillUse.load();
  },

  /// `work` is for a dialog that does one thing. The others save what is being edited.
  dialog(title, body, label = 'Save', work = null) {
    this.work = work;
    const dialog = byId('tlDialog');
    dialog.innerHTML = `<form><div class="modal-head"><h3 id="tlTitle">${esc(title)}</h3>
        <button type="button" class="btn btn-ghost" data-act="close">Close</button></div>
      <div class="modal-body">${body}<output id="tlError" class="problem" role="alert"></output></div>
      <div class="modal-foot"><button class="btn btn-accent" id="tlSave">${label}</button></div></form>`;
    dialog.showModal();
  },

  close() { byId('tlDialog').close(); },

  editText({ id }) {
    const old = this.data.instructions.instructions.find((i) => i.id === id);
    this.editing = { what: 'text', id: old?.id || null };
    this.dialog(old ? 'Edit instructions' : 'Write instructions', `
      <div class="field"><label for="tlName">Name</label><input id="tlName" required maxlength="80" /></div>
      <div class="field"><label for="tlText">What the apps should know</label><textarea id="tlText" required></textarea></div>`);
    byId('tlName').value = old?.name || '';
    byId('tlText').value = old?.text || '';
  },

  editServer({ id }) {
    const old = this.data.servers.servers.find((s) => s.name === id);
    this.editing = { what: 'server', old: old?.name || null };
    const field = (key, label, area) => `<div class="field"><label for="${key}">${label}</label>${area
      ? `<textarea id="${key}" rows="2" spellcheck="false"></textarea>` : `<input id="${key}" spellcheck="false" autocomplete="off" />`}</div>`;
    this.dialog(old ? 'Edit server' : 'Add server', `
      ${old ? '' : `<div class="field"><label for="tlPaste">Paste its settings (JSON), if you have them</label>
        <textarea id="tlPaste" rows="2" spellcheck="false" placeholder='{ "mcpServers": { … } }'></textarea></div>`}
      <div class="tool-bar">${field('tlName', 'Name')}
        <div class="field"><label for="tlKind">Kind</label><select id="tlKind">
          <option value="stdio">Program on this computer</option><option value="http">Web address (HTTP)</option><option value="sse">Web address (SSE, older)</option></select></div></div>
      <div data-kind="stdio">${field('tlCommand', 'Command')}${field('tlArgs', 'Arguments, one per line', true)}
        ${field('tlEnv', 'Environment variables, NAME=value on each line', true)}${field('tlCwd', 'Folder to start in (optional)')}</div>
      <div data-kind="web">${field('tlUrl', 'Address')}${field('tlHeaders', 'Headers, Name: value on each line', true)}</div>
      <fieldset class="shr-apps"><legend>Switch on for</legend>${this.apps().filter((a) => a.installed || old?.apps.includes(a.id)).map((a) =>
        `<label><input type="checkbox" value="${a.id}"${old?.apps.includes(a.id) ? ' checked' : ''} /> ${esc(a.name)}</label>`).join('')}</fieldset>`);
    this.fill(old?.name || '', old?.spec || { type: 'stdio' });
    byId('tlPaste')?.addEventListener('input', (e) => this.paste(e.target.value));
  },

  lines: (map, between) => Object.entries(map || {}).map(([k, v]) => k + between + v).join('\n'),

  fill(name, spec) {
    const values = { tlName: name, tlKind: spec.type, tlCommand: spec.command, tlArgs: (spec.args || []).join('\n'),
      tlEnv: this.lines(spec.env, '='), tlCwd: spec.cwd, tlUrl: spec.url, tlHeaders: this.lines(spec.headers, ': ') };
    Object.entries(values).forEach(([id, value]) => { byId(id).value = value ?? ''; });
    this.kind();
  },

  kind() {
    const program = byId('tlKind').value === 'stdio';
    document.querySelectorAll('#tlDialog [data-kind]').forEach((el) => { el.hidden = (el.dataset.kind === 'stdio') !== program; });
  },

  /// Takes the forms that instructions on the web use: with or without the outer
  /// "mcpServers", and a command as text or as a list.
  parsePaste(text) {
    let doc = JSON.parse(text), name = '';
    doc = doc.mcpServers || doc.servers || doc.mcp || doc;
    if (!doc.command && !doc.url && !doc.httpUrl) [name, doc] = Object.entries(doc)[0] || ['', {}];
    const [command, ...rest] = [].concat(doc.command || []);
    const url = doc.httpUrl || doc.url;
    if (!command && !url) throw new Error('nothing to use');
    const kind = doc.type || doc.transport;
    const type = command ? 'stdio' : kind === 'sse' ? 'sse' : 'http';
    // A scalar is one literal argument, never a command line or a list of characters.
    const args = doc.args == null ? [] : [].concat(doc.args);
    if (![command, ...rest, ...args].every((v) => v == null || typeof v === 'string')) throw new Error('invalid command arguments');
    return [name, { type, command, args: [...rest, ...args], env: doc.env || doc.environment, cwd: doc.cwd, url, headers: doc.headers }];
  },

  paste(text) {
    try {
      this.fill(...this.parsePaste(text));
      setText(byId('tlError'), '');
    } catch {
      setText(byId('tlError'), text.trim() ? 'This isn\'t complete JSON for a server yet.' : '');
    }
  },

  pairs(id, between, what) {
    const lines = byId(id).value.split('\n').filter((l) => l.trim());
    return Object.fromEntries(lines.map((line) => {
      const at = line.indexOf(between);
      if (at < 1) throw new Error(`"${line.trim()}" isn't a ${what}. Write it as ${what === 'header' ? 'Name: value' : 'NAME=value'}.`);
      const value = line.slice(at + 1);
      return [line.slice(0, at).trim(), what === 'header' ? value.trim() : value];
    }));
  },

  spec() {
    const value = (id) => byId(id).value.trim(), type = byId('tlKind').value;
    if (type !== 'stdio') return { type, url: value('tlUrl'), headers: this.pairs('tlHeaders', ':', 'header') };
    const args = byId('tlArgs').value.split('\n').map((l) => l.replace(/\r$/, '')).filter((l) => l.trim());
    const spec = { type, command: value('tlCommand'), args, env: this.pairs('tlEnv', '=', 'variable') };
    return value('tlCwd') ? { ...spec, cwd: value('tlCwd') } : spec;
  },

  async submit() {
    const button = byId('tlSave');
    if (button.disabled) return;
    button.disabled = true;
    setText(byId('tlError'), '');
    try {
      const { message } = await (this.work || (() => this.saveEdited()))();
      this.close();
      toast(message);
      await this.load();
    } catch (error) {
      setText(byId('tlError'), error.message);
    }
    button.disabled = false;
  },

  saveEdited() {
    const { what, id, old } = this.editing;
    const change = what === 'text'
      ? { do: 'save_instructions', id, name: byId('tlName').value, text: byId('tlText').value }
      : { do: 'save_server', old, server: { name: byId('tlName').value.trim(), spec: this.spec(),
        apps: [...document.querySelectorAll('.shr-apps input:checked')].map((box) => box.value) } };
    return Local.ask('shared/change', change);
  },
};
