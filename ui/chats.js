// The Chats page: every app's old chats in one searchable list.
const Local = {
  // These answers hold private text, so Exo only gives them to its own page.
  async ask(path, body) {
    let response, data;
    try {
      response = await fetch('/_api/' + path, {
        method: 'POST',
        headers: { 'content-type': 'application/json', 'x-exo-editor': '1' },
        body: JSON.stringify(body || {}),
      });
      data = await response.json();
    } catch {
      throw new Error(response ? 'Exo gave an answer this page can\'t read.' : 'Exo isn\'t answering. Is it still running?');
    }
    if (!response.ok || !data.ok) throw new Error(data.message || 'That didn\'t work.');
    return data;
  },
  when(seconds) {
    if (!seconds) return '';
    const date = new Date(seconds * 1000), today = new Date();
    const time = date.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
    if (date.toDateString() === today.toDateString()) return time;
    const day = { day: 'numeric', month: 'short' };
    if (date.getFullYear() !== today.getFullYear()) day.year = 'numeric';
    return date.toLocaleDateString([], day) + ' ' + time;
  },
  count: (n, one, many) => `${Number(n).toLocaleString()} ${n === 1 ? one : many || one + 's'}`,
};

const Chats = {
  STEP: 200, SPOKEN: ['user', 'assistant'],
  query: { text: '', app: '', folder: '', by_folder: false, page: 1 }, view: 'all',
  data: null, chat: null, listTurn: 0, readTurn: 0, timer: 0,

  open() {
    if (!byId('chList')) this.build();
    this.load();
  },

  build() {
    byId('view-chats').innerHTML = `<div class="ch">
      <aside class="ch-side panel">
        <div class="ch-find">
          <div class="search-box"><input id="chText" type="search" placeholder="Search in all chats" aria-label="Search in all chats" autocomplete="off" spellcheck="false" /></div>
          <div class="ch-filters">
            <select class="limit-select" id="chApp" aria-label="App"></select>
            <select class="limit-select" id="chFolder" aria-label="Folder"></select>
          </div>
          <div class="ch-count"><p class="ch-note" id="chNote" role="status"></p>
            <div class="ch-seg" role="group" aria-label="Group chats" id="chGroup"><button type="button" data-by="" aria-pressed="true">By day</button><button type="button" data-by="1" aria-pressed="false">By folder</button></div></div>
        </div>
        <div class="ch-list" id="chList"></div>
        <div class="ch-pages" id="chPages"></div>
      </aside>
      <article class="ch-read panel" id="chRead"><p class="ch-empty">Choose a chat to read it.</p></article>
    </div>`;
    byId('chText').addEventListener('input', () => {
      clearTimeout(this.typing);
      this.typing = setTimeout(() => this.filter({ text: byId('chText').value }), 250);
    });
    byId('chApp').addEventListener('change', (e) => this.filter({ app: e.target.value }));
    byId('chFolder').addEventListener('change', (e) => this.filter({ folder: e.target.value }));
    byId('chGroup').addEventListener('click', (e) => {
      const by = e.target.closest('button')?.dataset.by;
      if (by === undefined) return;
      for (const b of byId('chGroup').children) b.setAttribute('aria-pressed', String(b.dataset.by === by));
      this.filter({ by_folder: !!by });
    });
    byId('chPages').addEventListener('click', (e) => {
      const page = e.target.closest('button')?.dataset.page;
      if (page) { this.query = { ...this.query, page: Number(page) }; byId('chList').scrollTop = 0; this.load(); }
    });
    byId('chList').addEventListener('click', (e) => {
      const button = e.target.closest('button[data-key]');
      if (button) this.read(Number(button.dataset.key), button.dataset.message);
    });
    byId('chRead').addEventListener('click', (e) => {
      const button = e.target.closest('button[data-act]');
      if (button) this[button.dataset.act](button);
    });
  },

  filter(change) {
    this.query = { ...this.query, ...change, page: 1 };
    byId('chList').scrollTop = 0;
    this.load();
  },

  async load() {
    const turn = ++this.listTurn;
    clearTimeout(this.timer);
    let data;
    try {
      data = await Local.ask('chats/list', this.query);
    } catch (error) {
      if (turn === this.listTurn) this.note(error.message, true);
      return;
    }
    // A slower, older answer must not replace a newer one.
    if (turn !== this.listTurn) return;
    this.data = data;
    this.draw();
    if (data.reading && onTab('chats')) this.timer = setTimeout(() => this.load(), 800);
  },

  note(text, bad) {
    const note = byId('chNote');
    note.textContent = text;
    note.classList.toggle('bad', !!bad);
  },

  draw() {
    const d = this.data, names = Object.fromEntries(d.names);
    const options = (all, rows, chosen, label) => {
      const known = rows.some(([id]) => id === chosen) || !chosen ? rows : [[chosen, 0], ...rows];
      return `<option value="">${all}</option>` + known.map(([id, n]) =>
        `<option value="${esc(id)}"${id === chosen ? ' selected' : ''}>${esc(label(id))} (${n})</option>`).join('');
    };
    setHtml(byId('chApp'), options('All apps', d.apps, this.query.app, (id) => names[id] || id));
    setHtml(byId('chFolder'), options('All folders', d.folders, this.query.folder, (path) => path));
    const found = Local.count(d.total, 'chat');
    if (d.problem) this.note(d.problem, true);
    else if (d.reading) this.note(d.reading.total ? `Reading your chats: ${d.reading.done} of ${d.reading.total} files…` : 'Looking for chats…');
    else this.note(found);
    const nothing = d.reading ? '' : this.query.text || this.query.app || this.query.folder
      ? 'No chat matches.' : 'No chats yet. Chats from Codex, Claude Code and the other apps show up here.';
    setHtml(byId('chList'), this.groups(d.chats) || `<p class="ch-empty">${nothing}</p>`);
    setHtml(byId('chPages'), d.pages < 2 ? '' : `
      <button class="btn btn-sm" data-page="${d.page - 1}"${d.page <= 1 ? ' disabled' : ''}>Newer</button>
      <span>${d.page} of ${d.pages}</span>
      <button class="btn btn-sm" data-page="${d.page + 1}"${d.page >= d.pages ? ' disabled' : ''}>Older</button>`);
  },

  /* Which heading a chat belongs under. */
  group(c) {
    if (this.query.by_folder) return c.folder || 'No folder';
    const day = 86400000, today = new Date().setHours(0, 0, 0, 0), at = c.active * 1000;
    return at >= today ? 'Today' : at >= today - day ? 'Yesterday' : at >= today - 6 * day ? 'Last 7 days' : 'Earlier';
  },
  groups(chats) {
    let last = null;
    return chats.map((c) => {
      const name = this.group(c), head = name === last ? '' : `<h4 title="${esc(name)}">${esc(this.query.by_folder ? name.split(/[\\/]/).filter(Boolean).pop() || name : name)}</h4>`;
      last = name;
      return head + this.row(c);
    }).join('');
  },

  mark: (app, size) => AppRail.name(app) ? AppRail.mark(app, size) : '',
  marked: (text) => esc(text).replaceAll('\u0001', '<mark>').replaceAll('\u0002', '</mark>'),

  row(c) {
    const open = this.chat?.key === c.key;
    const more = c.hits > c.snippets.length ? `<small>${Local.count(c.hits - c.snippets.length, 'more match', 'more matches')}</small>` : '';
    return `<div class="ch-row${open ? ' open' : ''}">
      <button type="button" class="ch-open" data-key="${c.key}" title="${esc(c.app_name)}${c.folder ? ' · ' + esc(c.folder) : ''}"${open ? ' aria-current="true"' : ''}>
        <i>${this.mark(c.app, 18)}</i>
        <div><strong>${esc(c.title || 'Untitled chat')}</strong>
        <span><b>${esc(c.app_name)}</b> · ${esc(Local.when(c.active))}${c.folder && !this.query.by_folder ? ' · ' + esc(c.folder) : ''}</span></div>
      </button>
      ${c.snippets.map((s) => `<button type="button" class="ch-hit" data-key="${c.key}" data-message="${s.message}">${this.marked(s.text)}</button>`).join('')}${more}
    </div>`;
  },

  async read(key, message) {
    const turn = ++this.readTurn;
    const at = message === undefined ? null : Number(message);
    setHtml(byId('chRead'), '<p class="ch-empty">Opening…</p>');
    let data;
    try {
      data = await Local.ask('chats/read', { key, limit: this.STEP, from: at === null ? null : Math.max(0, at - 20) });
    } catch (error) {
      if (turn === this.readTurn) setHtml(byId('chRead'), `<p class="ch-empty bad">${esc(error.message)}</p>`);
      return;
    }
    if (turn !== this.readTurn) return;
    this.chat = { key, info: data.chat, from: data.from, total: data.total, messages: data.messages };
    this.draw();
    this.drawChat();
    const body = byId('chBody');
    const target = at === null ? null : body.querySelector(`[data-n="${at}"]`);
    if (target) {
      target.classList.add('found');
      target.scrollIntoView({ block: 'center' });
    } else {
      body.scrollTop = body.scrollHeight;
    }
  },

  drawChat() {
    const { info: c, from, total, messages } = this.chat;
    const end = from + messages.length;
    const buttons = c.command ? `
      ${this.data?.terminal ? '<button class="btn btn-accent btn-sm" data-act="resume">Continue in terminal</button>' : ''}
      <button class="btn btn-sm" data-act="copy" title="${esc(c.command)}">Copy command</button>`
      : `<small>${esc(c.app_name)} can't open an old chat from outside.</small>`;
    setHtml(byId('chRead'), `
      <header class="ch-head">
        <i>${this.mark(c.app, 24)}</i>
        <div><h3>${esc(c.title || 'Untitled chat')}</h3>
          <p>${esc(c.app_name)} · ${esc(Local.when(c.started))}${c.folder ? ' · ' + esc(c.folder) : ''}</p></div>
        <div class="ch-acts">${buttons}</div>
      </header>
      <div class="ch-tools">
        <div class="ch-seg" role="group" aria-label="What to show">${[['all', 'Everything'], ['talk', 'Only the talk']].map(([id, name]) =>
          `<button type="button" data-act="show" data-view="${id}" aria-pressed="${this.view === id}">${name}</button>`).join('')}</div>
        <span>${Local.count(total, 'message')}</span>
        <button class="btn btn-sm" data-act="copyAll">Copy as Markdown</button>
        <button class="btn btn-sm" data-act="save" data-kind="md">Save as Markdown</button>
        <button class="btn btn-sm" data-act="save" data-kind="json">Save as JSON</button>
      </div>
      <div class="ch-body" id="chBody" tabindex="0" aria-label="Messages">
        ${from > 0 ? `<button class="btn btn-sm ch-more" data-act="earlier">Show earlier messages (${from} more)</button>` : ''}
        ${this.messages(messages, from)}
        ${end < total ? `<button class="btn btn-sm ch-more" data-act="later">Show later messages (${total - end} more)</button>` : ''}
      </div>
      <button type="button" class="btn btn-sm ch-latest" data-act="latest" hidden>Go to the latest</button>`);
    const body = byId('chBody');
    body.onscroll = () => { byId('chRead').querySelector('.ch-latest').hidden = body.scrollHeight - body.scrollTop - body.clientHeight < 600; };
  },

  // What people and models said stays open; everything between is folded away.
  messages(all, from) {
    const out = [];
    let steps = [];
    const flush = () => {
      if (!steps.length) return;
      const tools = [...new Set(steps.map((m) => m.tool).filter(Boolean))].slice(0, 4).join(', ');
      out.push(`<details class="ch-steps"><summary>${Local.count(steps.length, 'step')}${tools ? ' · ' + esc(tools) : ''}</summary>
        ${steps.map((m) => this.step(m)).join('')}</details>`);
      steps = [];
    };
    all.forEach((m, i) => {
      if (!this.SPOKEN.includes(m.kind)) { if (this.view === 'all') steps.push(m); return; }
      flush();
      out.push(`<div class="ch-msg ${m.kind}" data-n="${from + i}">
        <small>${m.kind === 'user' ? 'You' : 'Assistant'}${m.at ? ' · ' + esc(Local.when(m.at)) : ''}<button type="button" data-act="copyOne" data-at="${i}">Copy</button></small>
        <div>${this.rich(m.text)}${m.cut ? '…' : ''}</div></div>`);
    });
    flush();
    return out.join('');
  },

  /* Code blocks, code in a line, bold and headings. Everything else stays as written. */
  rich(text) {
    const line = (part) => esc(part).replace(/`([^`\n]+)`/g, '<code>$1</code>').replace(/\*\*([^*\n]+)\*\*/g, '<b>$1</b>').replace(/^#{1,4} (.+)$/gm, '<b>$1</b>');
    return String(text ?? '').replace(/\r\n?/g, '\n').split(/^(```[^\n]*\n[\s\S]*?\n?```[ \t]*)$/m).map((part, i) => {
      if (i % 2 === 0) return line(part.replace(i ? /^\n/ : /^$/, ''));
      const block = /^```([^\n]*)\n([\s\S]*?)\n?```[ \t]*$/.exec(part);
      if (!block) return line(part);
      const [, name, code] = block;
      return `<div class="ch-code"><small>${esc(name.trim() || 'Code')}<button type="button" data-act="copyCode">Copy</button></small><pre>${esc(code)}</pre></div>`;
    }).join('');
  },

  step(m) {
    const name = { thinking: 'Thinking', tool: m.tool || 'Tool', result: 'Result', note: 'Added by the app' }[m.kind];
    return `<div class="ch-step"><small>${esc(name)}</small><pre>${esc(m.text)}${m.cut ? '\n… (cut)' : ''}</pre></div>`;
  },

  async more(from, limit, join) {
    const chat = this.chat, turn = this.readTurn;
    try {
      const data = await Local.ask('chats/read', { key: chat.key, from, limit });
      if (turn !== this.readTurn) return false;
      this.chat = { ...chat, total: data.total, ...join(data) };
      this.drawChat();
      return true;
    } catch (error) {
      toast(error.message, 5000);
      return false;
    }
  },

  async earlier() {
    const { from, messages } = this.chat, start = Math.max(0, from - this.STEP);
    const below = byId('chBody').scrollHeight - byId('chBody').scrollTop;
    const done = await this.more(start, from - start, (d) => ({ from: d.from, messages: [...d.messages, ...messages] }));
    // Stay at the message that was at the top.
    if (done) byId('chBody').scrollTop = byId('chBody').scrollHeight - below;
  },

  async later() {
    const { from, messages } = this.chat, top = byId('chBody').scrollTop;
    const done = await this.more(from + messages.length, this.STEP, (d) => ({ messages: [...messages, ...d.messages] }));
    if (done) byId('chBody').scrollTop = top;
  },

  async resume() {
    try {
      toast((await Local.ask('chats/open', { key: this.chat.key })).message, 5000);
    } catch (error) {
      toast(error.message, 8000);
    }
  },

  async put(text, what) {
    try {
      await navigator.clipboard.writeText(text);
      toast(`Copied ${what}`);
    } catch {
      toast('The clipboard can\'t be used right now. Click in the window and try again.', 6000);
    }
  },
  copy() { return this.put(this.chat.info.command, this.chat.info.command); },
  copyOne(button) {
    const message = this.chat?.messages[button.dataset.at];
    if (!message) return;
    if (message.cut) return toast('This message was shortened. Export the chat to get the full text.', 7000);
    return this.put(message.text, 'this message');
  },
  copyCode(button) { return this.put(button.closest('.ch-code').querySelector('pre').textContent, 'this code'); },

  show(button) {
    this.view = button.dataset.view;
    this.drawChat();
    this.latest();
  },
  latest() { byId('chBody').scrollTop = byId('chBody').scrollHeight; },

  /* The whole chat, not only the part on the page. Follows what is shown. */
  whole(kind) { return Local.ask('chats/save', { key: this.chat.key, steps: this.view === 'all', json: kind === 'json' }); },
  async copyAll() {
    try { await this.put((await this.whole('md')).text, 'the whole chat'); } catch (error) { toast(error.message, 6000); }
  },
  async save(button) {
    try {
      const { name, text } = await this.whole(button.dataset.kind);
      const url = URL.createObjectURL(new Blob([text], { type: 'application/octet-stream' }));
      const link = Object.assign(document.createElement('a'), { href: url, download: name });
      link.click();
      setTimeout(() => URL.revokeObjectURL(url), 10000);
      toast('Saved as ' + name);
    } catch (error) { toast(error.message, 6000); }
  },
};
