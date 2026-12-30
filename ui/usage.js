// The Usage page: what every app used, from Exo's own log and the apps' logs.
const UA = {
  range: 'today', start: '', end: '',
  source: '', provider: '', model: '', status: '',
  metric: 'tokens', tab: 'logs', page: 0, open: '',
  data: null, turn: 0, lastFetchAt: 0, pickStep: 0,
  calYear: new Date().getFullYear(), calMonth: new Date().getMonth(),
};
const UA_FILTERS = ['source', 'provider', 'model', 'status'];
const UA_RANGES = { today: 'Today', '24h': 'Last 24 hours', '7d': 'Last 7 days', '14d': 'Last 14 days', '30d': 'Last 30 days', all: 'All Time' };

function fmtTokSmart(n) {
  n = Number(n) || 0;
  if (n >= 1e9) return (n / 1e9).toFixed(2) + 'B';
  if (n >= 1e6) return (n / 1e6).toFixed(2) + 'M';
  if (n >= 1e3) return (n / 1e3).toFixed(1) + 'K';
  return String(Math.round(n));
}

function fmtUsd(v) {
  v = Number(v) || 0;
  if (v === 0) return '$0.00';
  if (v < 0.01) return '$' + v.toFixed(4);
  if (v >= 1000) return '$' + v.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 });
  return '$' + v.toFixed(2);
}

/* ---------- Period ---------- */
function toggleUaPop(id, ev) {
  ev?.stopPropagation();
  const wasOpen = byId(id).classList.contains('open');
  closeUaPops();
  if (wasOpen) return;
  byId(id).classList.add('open');
  renderUaCalendar();
}

function closeUaPops() { byId('uaRangeDd')?.classList.remove('open'); }

document.addEventListener('click', (e) => {
  // The calendar redraws its days on a click, so the day itself may be gone by now.
  if (!e.composedPath().includes(byId('uaRangeDd'))) closeUaPops();
});

function setUaRange(range, start = '', end = '') {
  Object.assign(UA, { range, start, end, pickStep: 0, page: 0, open: '' });
  document.querySelectorAll('#uaPresets .ua-preset-btn').forEach((b) => b.classList.toggle('active', b.dataset.range === range));
  setText(byId('uaRangeLabel'), UA_RANGES[range] || (start === end ? start : `${start} – ${end}`));
  closeUaPops();
  return fetchUsageAnalytics(true);
}

const selectUaRange = (range) => setUaRange(range);
const drillUaDay = (day) => setUaRange('custom', day, day);

function applyUaCustomRange() {
  if (!UA.start) return;
  const [start, end] = [UA.start, UA.end || UA.start].sort();
  setUaRange('custom', start, end);
}

function shiftUaCal(delta) {
  UA.calMonth += delta;
  if (UA.calMonth < 0) { UA.calMonth = 11; UA.calYear--; }
  if (UA.calMonth > 11) { UA.calMonth = 0; UA.calYear++; }
  renderUaCalendar();
}

function pad2(n) { return String(n).padStart(2, '0'); }
function isoDate(y, m, d) { return `${y}-${pad2(m + 1)}-${pad2(d)}`; }

function renderUaCalendar() {
  const names = ['January','February','March','April','May','June','July','August','September','October','November','December'];
  document.getElementById('uaCalTitle').textContent = `${names[UA.calMonth]} ${UA.calYear}`;
  const first = new Date(UA.calYear, UA.calMonth, 1);
  const startDow = first.getDay();
  const daysInMonth = new Date(UA.calYear, UA.calMonth + 1, 0).getDate();
  const prevDays = new Date(UA.calYear, UA.calMonth, 0).getDate();
  const sEl = document.getElementById('uaStartDate');
  const eEl = document.getElementById('uaEndDate');
  if (!UA.start && UA.data?.start_date) UA.start = UA.data.start_date;
  if (!UA.end && UA.data?.end_date) UA.end = UA.data.end_date;
  if (sEl) sEl.value = UA.start || '';
  if (eEl) eEl.value = UA.end || '';

  let html = '';
  for (let i = startDow - 1; i >= 0; i--) {
    html += `<button class="ua-day muted" type="button" disabled>${prevDays - i}</button>`;
  }
  for (let d = 1; d <= daysInMonth; d++) {
    const iso = isoDate(UA.calYear, UA.calMonth, d);
    const isSel = iso === UA.start || iso === UA.end;
    const inRng = UA.start && UA.end && iso > UA.start && iso < UA.end;
    html += `<button class="ua-day ${isSel ? 'sel' : (inRng ? 'in-range' : '')}" type="button" onclick="pickUaDay('${iso}')">${d}</button>`;
  }
  document.getElementById('uaCalDays').innerHTML = html;
}

function pickUaDay(iso) {
  if (UA.pickStep === 0 || !UA.start || iso < UA.start) {
    UA.start = iso; UA.end = iso; UA.pickStep = 1;
  } else {
    UA.end = iso; UA.pickStep = 0;
  }
  renderUaCalendar();
}

function onUaDateInputChange() {
  UA.start = document.getElementById('uaStartDate').value;
  UA.end = document.getElementById('uaEndDate').value || UA.start;
  renderUaCalendar();
}

/* ---------- Filters ---------- */
function setUaFilter(name, value) {
  UA[name] = value;
  // Each choice only offers what the ones before it left.
  UA_FILTERS.slice(UA_FILTERS.indexOf(name) + 1).forEach((later) => { UA[later] = ''; });
  Object.assign(UA, { page: 0, open: '' });
  return fetchUsageAnalytics(true);
}

const clearUaFilters = () => setUaFilter('source', '');

function setUaPage(page) {
  Object.assign(UA, { page, open: '' });
  return fetchUsageAnalytics(true);
}

function usageParams() {
  const chosen = UA_FILTERS.filter((name) => UA[name]).map((name) => [name, UA[name]]);
  const days = UA.range === 'custom' ? [['start', UA.start], ['end', UA.end]] : [];
  return new URLSearchParams([['range', UA.range], ...days, ...chosen]);
}

function renderUaFilters(options) {
  const withChosen = (rows, name) => (!UA[name] || rows.some((r) => r.name === UA[name]) ? rows : [...rows, { name: UA[name], requests: 0 }]);
  const apps = withChosen(options.sources || [], 'source');
  setHtml(byId('uaApps'), [{ name: '' }, ...apps].map((app) =>
    `<button type="button" data-app="${esc(app.name)}" aria-pressed="${app.name === UA.source}">${esc(app.name || 'All apps')}${app.name ? `<small>${fmtTokSmart(app.requests)}</small>` : ''}</button>`).join(''));
  const select = (id, all, rows, name) => setHtml(byId(id), `<option value="">${all}</option>` + rows.map((r) =>
    `<option value="${esc(r.name)}"${r.name === UA[name] ? ' selected' : ''}>${esc(r.label || r.name)} (${fmtTokExact(r.requests)})</option>`).join(''));
  select('uaProvFilter', 'All providers', withChosen(options.providers || [], 'provider'), 'provider');
  select('uaModelFilter', 'All models', withChosen(options.models || [], 'model'), 'model');
  const codes = options.statuses || [];
  const count = (test) => codes.filter(test).reduce((sum, c) => sum + c.requests, 0);
  const groups = [
    { name: 'ok', label: 'Successful', requests: count((c) => c.code < 400) },
    { name: 'failed', label: 'Failed', requests: count((c) => c.code >= 400) },
    ...codes.filter((c) => c.code >= 400).map((c) => ({ name: String(c.code), label: `Error ${c.code}`, requests: c.requests })),
  ];
  select('uaStatusFilter', 'Any status', withChosen(groups, 'status'), 'status');
  UA_FILTERS.slice(1).forEach((name, i) => { byId(['uaProvFilter', 'uaModelFilter', 'uaStatusFilter'][i]).value = UA[name]; });
  byId('uaClear').hidden = !UA_FILTERS.some((name) => UA[name]);
}

/* ---------- Loading ---------- */
async function fetchUsageAnalytics(force = false) {
  const now = Date.now();
  if (!force && now - UA.lastFetchAt < 2500) return;
  UA.lastFetchAt = now;
  const turn = ++UA.turn;
  const params = usageParams();
  params.set('page', UA.page);
  let data = null;
  try {
    const answer = await fetch('/_api/usage-analytics?' + params);
    data = await answer.json();
  } catch { /* told below */ }
  // A slower, older answer must not replace a newer one.
  if (turn !== UA.turn) return;
  if (!data?.ok) {
    setText(byId('uaProblem'), 'Exo couldn\'t load your usage. It tries again with the next request, or press the sync button.');
    return;
  }
  setText(byId('uaProblem'), '');
  UA.data = data;
  UA.page = data.log_page || 0;
  renderTokens();
}

async function forceUaSync() {
  const button = byId('uaSyncBtn');
  button.classList.add('ua-spinning');
  button.disabled = true;
  setText(byId('uaSyncLabel'), 'Reading logs…');
  try {
    const d = await (await fetch('/_api/usage-sync', { method: 'POST' })).json();
    toast(`Read ${fmtTokExact(d.files_scanned)} log files (${fmtTokExact(d.total_events)} requests)`);
  } catch {
    toast('Exo couldn\'t read the logs.');
  }
  button.classList.remove('ua-spinning');
  button.disabled = false;
  await fetchUsageAnalytics(true);
}

async function exportUsage() {
  const button = byId('uaExport');
  button.disabled = true;
  try {
    const answer = await fetch('/_api/usage-export?' + usageParams());
    if (!answer.ok) throw new Error();
    const url = URL.createObjectURL(await answer.blob());
    const link = document.createElement('a');
    link.href = url;
    link.download = `exo-usage-${UA.data?.start_date || 'all'}-to-${UA.data?.end_date || 'now'}.csv`;
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 10000);
    toast('Saved as ' + link.download);
  } catch {
    toast('Exo couldn\'t export your usage.');
  }
  button.disabled = false;
}

/* ---------- Totals and chart ---------- */
function setUaMetric(metric) {
  UA.metric = metric;
  document.querySelectorAll('.ua-kpi-tab').forEach((b) => {
    b.classList.toggle('active', b.dataset.metric === metric);
    b.setAttribute('aria-pressed', String(b.dataset.metric === metric));
  });
  renderUaViz();
}

const fmtWait = (ms) => (!ms ? '–' : ms >= 1000 ? (ms / 1000).toFixed(1) + ' s' : ms + ' ms');

function renderTokens() {
  const d = UA.data;
  if (!d) return;
  const s = d.summary || {};
  const show = (id, text) => setText(byId(id), text);
  show('uaKpiCost', fmtUsd(s.total_cost));
  show('uaKpiCostSub', s.unpriced_tokens ? `${fmtTokSmart(s.unpriced_tokens)} tokens have no price` : 'At list API prices');
  show('uaKpiReqs', fmtTokExact(s.total_requests));
  show('uaKpiReqsSub', `${s.success_rate ?? 100}% successful${s.avg_ttft_ms ? `, first token in ${fmtWait(s.avg_ttft_ms)}` : ''}`);
  show('uaKpiTok', fmtTokSmart(s.total_tokens));
  show('uaKpiTokSub', `${fmtTokSmart(s.fresh_input)} new input, ${fmtTokSmart(s.output_tokens)} output`);
  show('uaKpiCache', `${Number(s.cache_hit_rate || 0).toFixed(1)}%`);
  show('uaKpiCacheSub', `${fmtTokSmart(s.cached_input)} cached tokens`);
  if (d.sync?.synced_at) show('uaSyncLabel', `Read at ${d.sync.synced_at}`);
  show('uaCntLogs', fmtTokExact(d.log_total));
  show('uaCntSources', String((d.sources || []).length));
  show('uaCntProvs', String((d.providers || []).length));
  show('uaCntModels', String((d.models || []).length));
  renderUaFilters(d.filter_options || {});
  renderUaViz();
  renderUaTable();
}

function metricValueOf(b, metric) {
  if (metric === 'cost') return Number(b.cost || 0);
  if (metric === 'requests') return Number(b.requests || 0);
  if (metric === 'cache') return Number(b.cache_hit_rate || 0);
  return Number(b.tokens || 0);
}

function renderUaViz() {
  const d = UA.data;
  if (!d) return;
  const buckets = d.buckets || [];
  const metric = UA.metric;
  const mode = d.chart_mode || 'hourly';
  const mTitle = { cost: 'Estimated cost', requests: 'Requests', tokens: 'Tokens', cache: 'Cache hit rate' }[metric] || 'Tokens';
  document.getElementById('useGrid').classList.toggle('year', mode === 'heatmap');
  document.getElementById('uaStageTitle').textContent = `${mTitle} ${mode === 'heatmap' && d.range === 'all' ? 'over the last year' : mode === 'hourly' ? 'per hour' : 'per day'}`;
  renderUaArt(d);
  document.getElementById('uaStageMeta').textContent = mode === 'heatmap'
    ? `${d.start_date} – ${d.end_date} · ${fmtTokSmart(d.summary?.total_tokens || 0)} tokens · Select a day to open it`
    : `${d.start_date}${d.end_date && d.end_date !== d.start_date ? ' – ' + d.end_date : ''} · ${d.sync?.files_scanned || 0} log files synced`;

  const el = document.getElementById('uaVizContainer');
  if (mode === 'heatmap') {
    const vals = buckets.map(b => metricValueOf(b, metric));
    const maxV = Math.max(0.0001, ...vals);
    const pal = ['#222', '#4a4a4a', '#7d7d7d', '#b8b8b8', '#fafafa'];
    const months = ['<span></span>'];
    for (let w = 0; w < 53; w++) {
      const idx = w * 7;
      const b = buckets[idx];
      months.push(`<span>${b && b.month ? esc(b.month) : ''}</span>`);
    }
    const cells = buckets.map(b => {
      const v = metricValueOf(b, metric);
      let lvl = 0;
      if (v > 0) {
        const r = v / maxV;
        lvl = r > 0.72 ? 4 : r > 0.42 ? 3 : r > 0.16 ? 2 : 1;
      }
      const tip = `${b.label} · ${fmtTokSmart(b.tokens)} tokens · ${fmtTokExact(b.requests)} reqs · ${fmtUsd(b.cost)} · ${Number(b.cache_hit_rate||0).toFixed(1)}% cache`;
      return `<div class="ua-hm-cell" style="background:${pal[lvl]}" title="${esc(tip)}" onclick="drillUaDay('${esc(b.key)}')"></div>`;
    }).join('');
    el.innerHTML = `<div class="ua-hm-wrap">
      <div class="ua-hm-months">${months.join('')}</div>
      <div class="ua-hm-body">
        <div class="ua-hm-dows"><span>Mon</span><span></span><span>Wed</span><span></span><span>Fri</span><span></span><span>Sun</span></div>
        <div class="ua-hm-grid">${cells}</div>
      </div>
      <div class="ua-hm-legend">
        <span>Less</span>
        ${pal.map(c => `<span class="ua-hm-sw" style="background:${c}"></span>`).join('')}
        <span>More</span>
      </div>
    </div>`;
    return;
  }

  const fmt = metric === 'cost' ? fmtUsd : metric === 'cache' ? (v => `${Math.round(v * 10) / 10}%`) : metric === 'requests' ? fmtTokExact : fmtTokSmart;
  Ribbon.update(buckets.map(b => ({
    key: b.key, label: b.label, value: metricValueOf(b, metric),
    note: metric === 'tokens' ? `${fmtTokSmart(b.output_tokens)} out, ${Math.round(b.cache_hit_rate || 0)}% cached` : `${fmtTokSmart(b.tokens)} tokens, ${fmtTokExact(b.requests)} requests`,
  })), fmt, mode === 'daily' ? drillUaDay : null, `${metric}|${d.start_date}|${d.end_date}`);
}

// Small pictures inside the usage tiles
function renderUaArt(d) {
  const s = d.summary || {}, el = id => document.getElementById(id);
  const buckets = (d.buckets || []).slice(-53);
  const bars = key => {
    const v = buckets.map(b => Number(b[key]) || 0), max = Math.max(...v, 0);
    return `<span class="art-bars">${v.map(x => `<i style="height:${max ? Math.max(4, x / max * 100) : 4}%" ${x && x === max ? 'class="hi"' : ''}></i>`).join('')}</span>`;
  };
  const split = parts => {
    const sum = parts.reduce((a, p) => a + p[1], 0) || 1;
    return `<span class="art-split">${parts.filter(p => p[1]).map(p => `<i style="flex:${p[1] / sum};background:${p[2]}"></i>`).join('') || '<i style="flex:1;background:#2a2a2a"></i>'}</span>
      <span class="art-key">${parts.map(p => `<span><i style="background:${p[2]}"></i>${p[0]}</span>`).join('')}</span>`;
  };
  setHtml(el('artCost'), bars('cost'));
  setHtml(el('artReqs'), split([['OK', (s.total_requests || 0) - (s.failed_requests || 0), '#fafafa'], ['Failed', s.failed_requests || 0, '#f87171']]));
  setHtml(el('artTok'), split([['New input', s.fresh_input || 0, '#fafafa'], ['Cached', s.cached_input || 0, '#8a8a8a'], ['Output', s.output_tokens || 0, '#4f4f4f']]));
  setHtml(el('artCache'), bars('cache_hit_rate'));
  const rank = (rows, name) => {
    const max = rows[0]?.tokens || 1;
    return rows.slice(0, 5).map(r => `<div class="rank-row"><span title="${esc(r[name])}">${name === 'model' ? modelLabel(r[name], 15) : esc(r[name])}</span><span>${fmtTokSmart(r.tokens)} · ${fmtUsd(r.cost)}</span><div class="bar"><i style="transform:scaleX(${r.tokens / max})"></i></div></div>`).join('')
      || '<div class="card-sub">Nothing in this period.</div>';
  };
  setHtml(el('rankModels'), rank(d.models || [], 'model'));
  setHtml(el('rankProviders'), rank(d.providers || [], 'provider'));
}

/* ---------- Tables ---------- */
function setUaTab(tab) {
  UA.tab = tab;
  document.querySelectorAll('.ua-tab').forEach((b) => b.classList.toggle('active', b.dataset.uatab === tab));
  byId('uaTable').parentElement.scrollTop = 0;
  renderUaTable();
}

const uaHead = (texts, numbers) => `<tr>${texts.map((x) => `<th>${x}</th>`).join('')}${numbers.map((x) => `<th class="num">${x}</th>`).join('')}</tr>`;
const uaNone = (columns) => `<tr><td colspan="${columns}" class="none">Nothing in this period.</td></tr>`;
const uaTokens = (n) => `<td class="num" title="${fmtTokExact(n)}">${n ? fmtTokSmart(n) : '–'}</td>`;

function renderUaTable() {
  if (!UA.data) return;
  const [head, body] = UA.tab === 'logs' ? uaLogs(UA.data) : uaGroups(UA.data);
  setHtml(byId('uaThead'), head);
  setHtml(byId('uaTbody'), body);
  const { log_page: page = 0, log_pages: pages = 1 } = UA.data;
  byId('uaPages').hidden = UA.tab !== 'logs' || pages < 2;
  setHtml(byId('uaPages'), `<button class="btn btn-sm" type="button" onclick="setUaPage(${page - 1})"${page ? '' : ' disabled'}>Newer</button>
    <span>Page ${page + 1} of ${fmtTokExact(pages)}</span>
    <button class="btn btn-sm" type="button" onclick="setUaPage(${page + 1})"${page + 1 < pages ? '' : ' disabled'}>Older</button>`);
}

function uaLogs(d) {
  const head = uaHead(['Time', 'App', 'Provider', 'Model', 'Status'], ['Cost', 'New input', 'Cached', 'Output', 'First token']);
  const seen = {};
  const rows = (d.logs || []).map((r) => {
    // Rows move down as new requests come in, so an open one is known by what it is.
    const what = [r.ts, r.source, r.model, r.fresh_input, r.cached_input, r.output_tokens].join('|');
    seen[what] = (seen[what] || 0) + 1;
    const key = `${what}|${seen[what]}`, open = key === UA.open, failed = r.status >= 400;
    return `<tr class="us-row" data-key="${esc(key)}">
      <td><button type="button" class="us-open" aria-expanded="${open}">${UA.data.start_date === UA.data.end_date ? '' : esc(r.date) + ' '}${esc(r.time)}</button></td>
      <td>${esc(r.source)}</td><td class="soft">${esc(r.provider)}</td><td>${esc(r.model)}</td>
      <td class="${failed ? 'us-failed' : 'soft'}">${failed ? `Error ${esc(r.status)}` : 'OK'}</td>
      <td class="num">${r.cost_parts ? fmtUsd(r.cost) : '<span class="soft">No price</span>'}</td>
      ${uaTokens(r.fresh_input)}${uaTokens(r.cached_input)}${uaTokens(r.output_tokens)}
      <td class="num soft">${fmtWait(r.ttft_ms)}</td></tr>${open ? uaDetails(r) : ''}`;
  });
  return [head, rows.join('') || uaNone(10)];
}

function uaDetails(r) {
  const [fresh, written, cached, output] = r.cost_parts || [];
  const item = (name, tokens, cost) => `<div><dt>${name}</dt><dd>${fmtTokExact(tokens)} tokens${r.cost_parts ? ` · ${fmtUsd(cost)}` : ''}</dd></div>`;
  return `<tr class="us-more"><td colspan="10"><dl>
    <div><dt>Date</dt><dd>${esc(r.date)} ${esc(r.time)}</dd></div>
    ${item('New input', r.fresh_input - r.cache_written, fresh)}
    ${r.cache_written ? item('Written to the cache', r.cache_written, written) : ''}
    ${item('Read from the cache', r.cached_input, cached)}
    ${item('Output', r.output_tokens, output)}
    <div><dt>Total</dt><dd>${fmtTokExact(r.fresh_input + r.cached_input + r.output_tokens)} tokens${r.cost_parts ? ` · ${fmtUsd(r.cost)}` : ''}</dd></div>
  </dl></td></tr>`;
}

function uaGroups(d) {
  const models = UA.tab === 'models', what = { sources: 'source', providers: 'provider', models: 'model' }[UA.tab];
  const names = { source: ['App'], provider: ['Provider'], model: ['Model', 'Provider'] }[what];
  const head = uaHead(names, ['Requests', 'Failed', 'Cost', 'New input', 'Cached', 'Output', 'All tokens', 'Cache hits', ...(models ? ['Price per 1M'] : [])]);
  const rows = (d[UA.tab] || []).map((r) => `<tr>
    <td>${esc(r[what])}</td>${models ? `<td class="soft">${esc(r.provider)}</td>` : ''}
    <td class="num">${fmtTokExact(r.requests)}</td><td class="num ${r.failed ? 'us-failed' : 'soft'}">${fmtTokExact(r.failed)}</td>
    <td class="num">${fmtUsd(r.cost)}</td>${uaTokens(r.fresh_input)}${uaTokens(r.cached_input)}${uaTokens(r.output_tokens)}${uaTokens(r.tokens)}
    <td class="num">${Number(r.cache_hit_rate || 0).toFixed(1)}%</td>${models ? `<td class="num">${uaPrice(r)}</td>` : ''}</tr>`);
  return [head, rows.join('') || uaNone(names.length + 9)];
}

const uaPrice = (r) => `<button class="btn btn-sm" type="button" data-model="${esc(r.model)}" onclick="Prices.open(this.dataset.model)" title="Change the price of ${esc(r.model)}">${r.price
  ? `$${r.price[0]} in, $${r.price[1]} out${r.own_price ? ' (yours)' : ''}` : 'Set price'}</button>`;

function attachUsage() {
  byId('uaApps').addEventListener('click', (e) => {
    const button = e.target.closest('button');
    if (button) setUaFilter('source', button.dataset.app);
  });
  byId('uaTbody').addEventListener('click', (e) => {
    const key = e.target.closest('.us-row')?.dataset.key;
    if (!key || String(getSelection())) return;
    UA.open = UA.open === key ? '' : key;
    renderUaTable();
    [...document.querySelectorAll('.us-row')].find((row) => row.dataset.key === key)?.querySelector('.us-open').focus({ preventScroll: true });
  });
}

const Prices = {
  model: '',
  open(model) {
    const row = (UA.data?.models || []).find(m => m.model === model) || {};
    this.model = model;
    byId('priceTitle').textContent = 'Price of ' + model;
    byId('priceStatus').textContent = '';
    byId('priceReset').hidden = !row.own_price;
    for (let i = 0; i < 4; i++) byId('price' + i).value = row.price ? row.price[i] : '';
    byId('priceDialog').showModal();
  },
  close() { byId('priceDialog').close(); },
  save() { return this.send([0, 1, 2, 3].map(i => Number(byId('price' + i).value) || 0)); },
  async send(price) {
    try {
      const r = await fetch('/_api/usage-prices', {
        method: 'POST', headers: {'Content-Type':'application/json'}, body: JSON.stringify({ model: this.model, price })
      });
      const d = await r.json();
      if (!d.ok) throw new Error(d.message);
    } catch (e) {
      byId('priceStatus').textContent = e.message || 'Could not save the price.';
      return;
    }
    this.close();
    toast(price ? 'Price saved' : 'Using the built-in price');
    await fetchUsageAnalytics(true);
  }
};
