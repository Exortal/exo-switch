// What is left at each provider: money, or the quota of a plan.
// Exo asks the providers and keeps the answers; this only shows them.
const Balance = (() => {
  const LOOK_AGAIN = 60e3, WHILE_CHECKING = 1500, LOW_PERCENT = 10;
  let items = {}, known = false, busy = '', due = 0, timer = 0, loading = false, revision = 0;

  function later(ms) {
    clearTimeout(timer);
    due = Date.now() + ms;
    timer = setTimeout(() => { if (onTab('providers')) load(true); }, ms);
  }

  document.addEventListener('visibilitychange', () => { if (onTab('providers')) load(); });

  async function load(now = false) {
    if (loading || busy || !onTab('providers') || (!now && Date.now() < due)) return;
    loading = true;
    const turn = revision;
    let checking = false;
    try {
      const r = await fetch('/_api/balances');
      const d = await r.json();
      if (turn !== revision) return;
      if (!r.ok || !d.ok) throw Error();
      checking = !!d.checking;
      known = !checking;
      show(d.items || {});
    } catch {
      if (turn === revision) { known = false; show({}); }
    } finally {
      loading = false;
      if (turn === revision) later(checking ? WHILE_CHECKING : LOOK_AGAIN);
    }
  }

  function show(next) {
    items = next;
    if (document.body.dataset.tab !== 'providers') return;
    renderProviderList();
    const p = S.providers.find((x) => x.id === selectedPid);
    if (p) paint(p);
  }

  async function check(pid) {
    if (!pid || busy) return;
    revision++;
    busy = pid;
    show(items);
    let found;
    try {
      const r = await fetch('/_api/balance/' + encodeURIComponent(pid), { method: 'POST' });
      found = await r.json();
      if (!r.ok || typeof found?.ok !== 'boolean') throw Error();
    } catch {
      found = { ok: false, detail: "Exo couldn't ask. Try again in a moment." };
    }
    busy = '';
    later(LOOK_AGAIN);
    show({ ...items, [pid]: found });
  }

  const cash = (n, unit) => {
    const text = Math.abs(n).toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 });
    return (n < 0 ? '-' : '') + (unit === 'USD' ? '$' + text : unit === 'CNY' ? '\u00a5' + text : `${text} ${unit}`);
  };

  function until(seconds) {
    const min = Math.round((seconds * 1000 - Date.now()) / 60e3);
    if (min <= 0) return 'Starts again now';
    if (min < 60) return `Starts again in ${min} min`;
    if (min < 48 * 60) return `Starts again in ${Math.floor(min / 60)} h ${min % 60} min`;
    return `Starts again in ${Math.round(min / 1440)} days`;
  }

  /// For the provider list. Nothing when Exo doesn't know.
  function tag(pid) {
    const b = items[pid];
    if (!b?.ok) return '';
    return `<span class="tag bal${b.low ? ' low' : ''}" title="${b.low ? 'Little is left' : 'What is left'}">${esc(b.display)}</span>`;
  }

  function parts(b) {
    const rows = (list) => Array.isArray(list) ? list.filter((row) => Number.isFinite(row?.left)) : [];
    const windows = rows(b.windows);
    const money = windows.length ? [] : rows(b.amounts).map((a) =>
      `<div class="left-part${b.low ? ' low' : ''}"><span>Balance</span><b>${esc(cash(a.left, a.currency))}</b><span>${a.total ? `of ${esc(cash(a.total, a.currency))}` : 'left'}</span></div>`);
    const plan = windows.map((w) => {
      const left = Math.max(0, Math.min(100, Math.round(w.left)));
      return `<div class="left-part${left <= LOW_PERCENT ? ' low' : ''}"><span>${esc(w.name)}</span><b>${left}% left</b>
        <div class="left-bar" aria-hidden="true"><i style="width:${left}%"></i></div><span>${w.resets_at ? until(w.resets_at) : 'No reset time given'}</span></div>`;
    });
    return [...money, ...plan].join('');
  }

  function say(p, b) {
    if (busy === p.id) return 'Asking the provider what is left...';
    if (!b) return known ? "Exo hasn't asked this provider what is left yet." : '';
    const read = b.ok ? `${b.plan ? `Plan: ${b.plan}. ` : ''}Read at ${new Date(b.checked_at * 1000).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}.` : '';
    const stale = b.status === 'unreachable' && b.display
      ? `Last known: ${b.display} at ${new Date(b.checked_at * 1000).toLocaleString()}.` : '';
    const first = b.ok && p.key_count > 1 ? (p.session_only ? ' For your first account.' : ' For your first key.') : '';
    return [read + first, stale, b.detail].filter(Boolean).join(' ');
  }

  /// On the provider's own page.
  function paint(p) {
    const el = byId('detBalance'), b = items[p.id], text = say(p, b);
    el.hidden = !text || !p.key_count;
    setHtml(el, el.hidden ? '' : `${b?.ok ? parts(b) : ''}<div class="left-say"><p role="status">${esc(text)}</p><button class="btn btn-sm" id="btnBalance" onclick="Balance.check(selectedPid)" ${busy ? 'disabled' : ''}>${b?.ok ? 'Check again' : 'Check balance'}</button></div>`);
  }

  return { load, check, tag, paint };
})();
