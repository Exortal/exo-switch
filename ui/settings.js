// The Settings page: its side menu, and which fields still have to be saved.
const SettingsPage = {
  changed: new Set(),
  fields: ['setBlockedModels', 'setCooldown', 'setRetries', 'setTurnMax', 'setTurnKeep', 'setSfMode', 'setSessionRotate', 'setBreakerThreshold', 'setBreakerCooldown', 'setDecacherMode', 'setCacheDir', 'setCacheTtl', 'setCacheMax'],

  sources: { codex: 'Codex', claude: 'Claude', gemini: 'Gemini', opencode: 'OpenCode', deepseek: 'DeepSeek', pi: 'Pi', omp: 'Oh My Pi', kimi: 'Kimi', grok: 'Grok Build', mcode: 'MCode' },

  attach() {
    const history = byId('historySources');
    for (const [id, title] of Object.entries(this.sources)) {
      const label = document.createElement('label');
      const box = document.createElement('input');
      box.type = 'checkbox';
      box.value = id;
      label.append(box, title);
      history.append(label);
    }
    history.addEventListener('change', async () => {
      const boxes = [...history.querySelectorAll('input')];
      const sources = boxes.filter((b) => b.checked).map((b) => b.value);
      boxes.forEach((b) => { b.disabled = true; });
      try {
        if (await saveSetting({ history_sources: sources })) {
          S.settings.history_sources = sources;
          fetchUsageAnalytics(true);
          Context.refresh();
        }
      } finally {
        boxes.forEach((b) => { b.disabled = false; });
        this.paint(S.settings);
      }
    });
    // A field you are changing keeps your value while the page refreshes around it.
    const note = (e) => {
      if (!this.fields.includes(e.target.id)) return;
      this.changed.add(e.target.id);
      this.showSave();
    };
    const page = byId('view-settings');
    page.addEventListener('input', note);
    page.addEventListener('change', note);
    page.querySelector('.set-nav').addEventListener('click', (e) => {
      const button = e.target.closest('[data-go]');
      if (button) this.go(button.dataset.go);
    });
    byId('setScroll').addEventListener('scroll', () => this.follow(), { passive: true });
    this.mark('failover');
  },

  parts() { return [...document.querySelectorAll('#view-settings [data-part]')]; },

  go(name) {
    this.parts().find((p) => p.dataset.part === name)?.scrollIntoView({ block: 'start', behavior: 'instant' });
    this.mark(name);
  },

  // Marks the part at the top of the window, or the last one when the page is at its end.
  follow() {
    const box = byId('setScroll'), parts = this.parts();
    const top = box.getBoundingClientRect().top + 80;
    const passed = parts.filter((p) => p.getBoundingClientRect().top <= top);
    const atEnd = box.scrollTop + box.clientHeight >= box.scrollHeight - 2;
    // A part picked in the menu that can't reach the top stays marked at the end.
    if (atEnd && parts.indexOf(parts.find((p) => p.dataset.part === this.current)) >= passed.length) return;
    this.mark((passed.at(-1) || parts[0]).dataset.part);
  },

  mark(name) {
    this.current = name;
    document.querySelectorAll('.set-nav [data-go]').forEach((b) => {
      if (b.dataset.go === name) b.setAttribute('aria-current', 'true');
      else b.removeAttribute('aria-current');
    });
  },

  flip(id, on) {
    byId(id).classList.toggle('on', on);
    byId(id).closest('[role=switch]').setAttribute('aria-checked', String(on));
  },

  // Everything here that shows a state and is not a field.
  paint(st) {
    const on = { swAutoFailover: st.auto_failover, swBalances: st.show_balances !== false, swStrictModel: st.strict_model_failover, swSfCompact: st.session_compact_fallback !== false, swPrivacy: st.privacy_filter_enabled, swDecacher: st.decacher_enabled, swExternalCache: st.external_cache_enabled, swAutoStart: S.auto_start };
    for (const key of ['location_lookups', 'background_updates', 'automatic_catalogs', 'test_on_wire', 'log_proxy_events']) {
      on['sw_' + key] = key === 'log_proxy_events' ? st[key] !== false : st[key];
    }
    byId('historySources').querySelectorAll('input').forEach((b) => {
      if (!b.disabled) b.checked = (st.history_sources || []).includes(b.value);
    });
    Object.entries(on).forEach(([id, value]) => this.flip(id, !!value));
    const now = [st.session_filter_mode || 'auto', st.turn_limit_max ?? 0, st.turn_limit_keep_recent ?? 0, st.session_rotate_after ?? 0].join();
    byId('sfPresets').querySelectorAll('button').forEach((b) => b.setAttribute('aria-pressed', String(b.dataset.preset === now)));
    this.folded();
    this.paused();
    this.backups(st.failover_queue || []);
  },

  folded() {
    const some = [
      [S.turns_folded, 'steps summarized'], [S.text_truncations, 'text cuts'],
      [S.omitted_attachments, 'attachments omitted'], [S.decrypt_repairs, 'repairs'],
      [S.session_rotations, 'fresh sessions'], [S.auto_compactions, 'provider summaries']
    ].filter(([n]) => n);
    setText(byId('sfStatsBadge'), some.map(([n, what]) => `${n.toLocaleString()} ${what}`).join(', ') || 'Nothing shortened yet');
  },

  paused() {
    const open = (S.breakers || []).filter((b) => b.open), name = (id) => S.providers.find((p) => p.id === id)?.name || id;
    setText(byId('breakerStatusBadge'), open.map((b) => `${name(b.pid)}, ${b.cooldown_remaining_secs} seconds left`).join('. ') || 'None');
    byId('breakerReset').disabled = !open.length;
  },

  backups(queue) {
    const name = (id) => S.providers.find((p) => p.id === id)?.name || id;
    setHtml(byId('failoverQueueList'), queue.length ? `<ol class="st-list">${queue.map((id, i) => `<li><i>${i + 1}</i><span><b>${esc(name(id))}</b></span>
      <button type="button" class="btn btn-sm" data-move="-1" aria-label="Move ${esc(name(id))} up"${i ? '' : ' disabled'} onclick="moveQueueItem(${i},-1)">Up</button><button type="button" class="btn btn-sm" data-move="1" aria-label="Move ${esc(name(id))} down"${i < queue.length - 1 ? '' : ' disabled'} onclick="moveQueueItem(${i},1)">Down</button><button type="button" class="btn btn-sm" aria-label="Remove ${esc(name(id))}" onclick="removeQueueItem(${i})">Remove</button></li>`).join('')}</ol>`
      : '<div class="st-empty"><b>No fixed order</b><p>Exo tries every provider that has a key and the same model.</p></div>');
    const free = S.providers.filter((p) => !queue.includes(p.id)), pick = byId('addQueueSelect'), chosen = pick.value;
    if (document.activeElement !== pick || free.every((p) => p.id !== chosen)) {
      setHtml(pick, free.map((p) => `<option value="${esc(p.id)}">${esc(p.name)}${providerReady(p) ? '' : ' (no key)'}</option>`).join('') || '<option value="">Every provider is in the list</option>');
      if (free.some((p) => p.id === chosen)) pick.value = chosen;
    }
    pick.disabled = byId('addQueueBtn').disabled = !free.length;
  },

  showSave() {
    byId('setSave').disabled = !this.changed.size;
    setText(byId('setHint'), this.changed.size ? 'You have unsaved changes.' : 'Switches save right away.');
  },

  saved() {
    this.changed.clear();
    this.showSave();
  },
};
