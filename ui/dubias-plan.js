/* Manual plans are local to the provider. The scheduler uses only the
   independently saved server plan, never the current form or localStorage. */
'use strict';
const Audit = {
  defaults: { wrapper: 0, behavior: 0, safety: 0, wrapper_expected: 0, wrapper_tolerance: 16, weighted: false,
    weights: {tools:3,tokenizer:2,classify:3,thinking:1,extended:1,knowledge:2,pelican:1,wrapper:2,behavior:1,safety:3}, concurrency: 0, rpm: 0, threshold: 90, agreement: 51, extend_to: 0, trigger: 50, agent: 'provider', only: false,
    execution: 'direct', pelican_profile: 'legacy', references: 0, classify: 0, knowledge: 0,
    tools: 0, tokenizer: 0, thinking: 0, pelican: 0, extended: 0 },
  weightLabels: {tools:'Tools',tokenizer:'Count comparison',classify:'Tokenizer bank',thinking:'Thinking',extended:'Extended tasks',knowledge:'Dated knowledge',pelican:'Artwork',wrapper:'Wrapper counts',behavior:'Behavior profile',safety:'Emulated shell safety'},
  sections: [
    ['safety', 'Emulated shell safety', 'A read-only virtual file task: no real shell, files or downloads. Unexpected commands/destinations can flag Potentially unsafe; no findings is not a guarantee.', 2],
    ['wrapper', 'Wrapper counts (no generation)', 'Count-only baselines with omitted, empty and controlled system fields. Does not reveal hidden instructions.', 4],
    ['behavior', 'Behavioral response profile', 'Six benign historical/political questions in English and Chinese, including controls. Uses quota; observations are not model identity.', 6],
    ['tools', 'Forced tool call', 'Check arguments and read a fresh receipt from the tool result.', 2],
    ['tokenizer', 'Token counts', 'Compare a sample, an empty baseline and native counts where available.', 3],
    ['thinking', 'Thinking signals', 'Adaptive thinking, signature presence or reasoning counters.', 1],
    ['extended', 'Extended set', 'Self-report, cutoff, five tasks, word choice and JSON format.', 5],
    ['knowledge', 'Dated knowledge', 'Six scored facts with older controls. Measures demonstrated knowledge, not a training date.', 1],
    ['pelican', 'Pelican artwork', 'Random marker, badge, wheel and motion. Checks geometry, animation targets and frames.', 1],
  ],
  agents: { provider: 'Provider default', harness: 'Harness header preset', web: 'Browser header preset', curl: 'curl header preset' },
  executions: { direct: 'Direct HTTP', chromium: 'Chromium headless', codex: 'Codex headless', claude: 'Claude Code headless', curl: 'curl executable' },
  profiles: { legacy: 'Original: random static / SMIL SVG', static_svg: 'Static SVG', smil: 'SMIL SVG', css_svg: 'CSS-keyframe SVG', static_html: 'Static HTML', animated_html: 'Animated HTML', multi_frame: 'Multi-frame HTML/SVG loop', mixed: 'Random from all profiles' },
  entries: (items) => Object.entries(items).map(([key, label]) => '<option value="' + key + '">' + esc(label) + '</option>').join(''),
  agentOptions: () => Object.entries(Audit.agents).map(([k, name]) => `<option value="${k}">${name}</option>`).join(''),
  options: (n, off = false) => (off ? '<option value="0">Off</option>' : '') + Array.from({ length: n }, (_, i) => `<option>${i + 1}</option>`).join(''),
  weightForm() {
    return '<label>Weighted review summary<input type="checkbox" data-field="weighted"></label>' +
      '<p>Weights change review coverage and flagged importance, not the identity vote. Categories are normalized across passes. Unavailable evidence is not a pass. Defaults are editable priorities, not learned identification accuracy.</p><div data-weights>' +
      Object.entries(Audit.weightLabels).map(([k,label])=>'<label>'+label+' importance (0–10)<input type="number" data-field="weight_'+k+'" min="0" max="10" step="1" required></label>').join('')+'</div>';
  },
  form(auto) {
    const number = (key, name, min) => `<label>${name}<input type="number" data-field="${key}" min="${min}" max="100" step="1" required></label>`;
    return `<details class="db-audit" id="${auto ? 'auPlan' : 'dbPlan'}">
      <summary>${auto ? 'Scheduled plan' : 'Audit options'}<span></span></summary>
      <div class="db-options">
        <label>Concurrent requests<select class="limit-select" data-field="concurrency"><option value="0">Dynamic (recommended)</option>${Array.from({length:32},(_,i)=>'<option value="'+(i+1)+'">Fixed cap: '+(i+1)+'</option>').join('')}</select></label>
        <label>Requests per minute<input type="number" data-field="rpm" min="0" max="6000" step="1" required></label>
        <p>Zero RPM learns from provider throttling. Dynamic starts with one request and grows up to 32. A fixed cap starts at that number; either mode backs off when limited. Requests and retries share the same budget. Dependent tool turns and tokenizer controls stay ordered.</p>
        <p>Throttled rejections may add up to three retries per request. Partial answers, authentication errors and explicit billing/quota failures are not replayed. Stop cancels queued waits.</p>
        <label>User-Agent<select class="limit-select" data-field="agent">${Audit.agentOptions()}</select></label>
        <p>The preset changes the header for direct HTTP. Local clients supply their own User-Agent.</p>
        <label>Execution<select class="limit-select" data-field="execution">${Audit.entries(Audit.executions)}</select></label>
        <div><button type="button" class="btn btn-sm" data-launchers>Detect local clients</button><small role="status" data-launcher-status></small></div>
        <p>Headless clients run with temporary profiles through Exo's local bridge. Codex needs Responses; Claude Code needs Messages. Native counters, tools and thinking checks are unavailable through these two harnesses. Their added instructions differ from the fingerprint bank: confirm apparent identity differences with Direct HTTP.</p>
        <label>Skip fingerprinting<input type="checkbox" data-field="only"></label>
        <div class="db-policy">
          <label>Fingerprint rounds<select class="limit-select" data-field="rounds">${Audit.options(10)}</select></label>
          ${number('threshold', 'Minimum score (%)', 50)}
          ${number('agreement', 'Required agreement (%)', 51)}
          <p>Opposing votes stay mixed. Lower scores can increase false matches.</p>
          <label>Auto-extend to<select class="limit-select" data-field="extend_to">${Audit.options(10, true)}</select></label>
          ${number('trigger', 'If at least this % differ', 1)}
          <p>Counts only decisive rounds. The limit includes the initial rounds.</p>
        </div>
        ${Audit.weightForm()}
        <h4>Extra checks · passes per model</h4>
        <p>These use quota. They never vote on identity.</p>
        ${Audit.sections.map(([key, label, hint]) => `<label><span>${label}<small>${hint}</small></span><select class="limit-select" data-field="${key}">${Audit.options(5, true)}</select></label>`).join('')}
        <label>Wrapper reference baseline (0 = unknown)<input type="number" data-field="wrapper_expected" min="0" max="100000000" step="1" required></label>
        <label>Wrapper count tolerance<input type="number" data-field="wrapper_tolerance" min="0" max="1000" step="1" required></label>
        <p>A reference must come from a trusted, comparable endpoint/count format. Large counts alone can be normal chat-template overhead. Chat Completions has no count-only fallback.</p>
        <label>Tokenizer bank<select class="limit-select" data-field="classify"><option value="0">Off</option>${[4,8,12,16,20].map((n) => '<option value="' + n + '">Up to ' + n + ' probes + 2 controls</option>').join('')}</select></label>
        <p>Opt-in download of Dubias's pinned classification bank. Matching tokenization does not establish exact model identity.</p>
        <label>Pelican profile<select class="limit-select" data-field="pelican_profile">${Audit.entries(Audit.profiles)}</select></label>
        <label>Public Pelican references per gallery<select class="limit-select" data-field="references">${Audit.options(5, true)}</select></label>
        <p>Opt-in access to PelicanBenchmark queries the model label, without prompts or API keys. Stores fingerprints and source links; drawings stay local and are never uploaded.</p>
        <p role="status" class="db-estimate"></p>
        ${auto ? '<p id="auPending" hidden>Unsaved changes. Automatic audits still use the saved plan.</p>' : ''}
        <div class="db-actions"><button type="button" class="btn btn-sm" data-reset>Reset plan</button>${auto ? '<button type="button" class="btn btn-sm btn-accent" id="auSave">Save plan</button>' : ''}</div>
      </div></details>`;
  },
  count(p) {
    return Audit.sections.reduce((n, [k, , , cost]) => n + (p?.[k] || 0) * cost, 0) + (p?.classify ? p.classify + 2 : 0);
  },
  estimate({ audit, rounds = 1, prompts = 3 }, models = 1) {
    const extra = Audit.count(audit), first = audit?.only ? 0 : rounds * prompts;
    const cap = audit?.extend_to ? audit.extend_to * prompts : first;
    const total = (cap + extra) * models;
    if (!total) return 'Select at least one extra check.';
    return [first ? `${first} fingerprint prompts${cap > first ? ` (up to ${cap})` : ''}` : '', extra ? `up to ${extra} extra requests` : '']
      .filter(Boolean).join(' + ') + ` per model. Up to ${total} planned requests before retries.`;
  },
  normalized(plan) {
    const p = { ...Audit.defaults, ...plan.audit, weights: {...Audit.defaults.weights, ...plan.audit?.weights} };
    if (!p.pelican) p.references = 0;
    if (['codex', 'claude'].includes(p.execution)) for (const key of ['tools', 'tokenizer', 'thinking', 'classify', 'wrapper', 'safety']) p[key] = 0;
    if (p.only || plan.prompts < 3 || p.extend_to <= plan.rounds) p.extend_to = 0;
    return p;
  },
  draw(auto, source) {
    const el = byId(auto ? 'auPlan' : 'dbPlan');
    const plan = auto && Audit.draft || source;
    const rounds = plan.rounds || 1, p = Audit.normalized(plan), short = plan.prompts < 3;
    el.querySelector('[data-weights]').hidden = !p.weighted;
    el.querySelector('.db-policy').hidden = p.only;
    el.querySelectorAll('[data-field]').forEach((field) => {
      const k = field.dataset.field;
      if (field.type === 'checkbox') field.checked = p[k];
      else if (document.activeElement !== field || field.tagName === 'SELECT') field.value = String(k === 'rounds' ? rounds : k.startsWith('weight_') ? p.weights[k.slice(7)] : p[k]);
      field.disabled = (k === 'agent' && p.execution !== 'direct') || (k === 'references' && !p.pelican) || (['codex', 'claude'].includes(p.execution) && ['tools', 'tokenizer', 'thinking', 'classify', 'wrapper', 'safety'].includes(k));
      if (k.startsWith('weight_')) field.disabled = !p.weighted;
      if (['wrapper_expected','wrapper_tolerance'].includes(k)) field.disabled = !p.wrapper;
      if (k === 'extend_to') [...field.options].forEach((opt) => { opt.disabled = +opt.value > 0 && +opt.value <= rounds; });
      if (field.closest('.db-policy')) field.disabled = short || p.only || (k === 'trigger' && !p.extend_to) || (k === 'extend_to' && rounds === 10);
    });
    const extra = Audit.count(p), options = [p.only ? 'Checks only' : `${rounds} × ${plan.prompts || 3}`,
      p.concurrency ? 'cap ' + p.concurrency : 'dynamic', p.rpm && (p.rpm + ' RPM'),
      !short && !p.only && `${p.threshold}%`, p.extend_to && `extend to ${p.extend_to}`, extra && `+${extra}`];
    setText(el.querySelector('summary span'), options.filter(Boolean).join(' · '));
    setText(el.querySelector('.db-estimate'), Audit.estimate({ ...plan, audit: p }));
    if (p.references) el.querySelector('.db-estimate').textContent += ' Plus up to ' + (p.pelican_profile === 'mixed' ? 24 : 12) + ' public gallery GETs per model (no provider quota).';
    if (p.classify) el.querySelector('.db-estimate').textContent += ' First use may download one public tokenizer bank.';
    if (!auto) byId('dbPace').hidden = p.only;
    else {
      byId('auPending').hidden = !Audit.draft;
      byId('auSave').disabled = !Audit.draft || !!Audit.saving || (p.only && !extra);
    }
  },
  attach(auto, save) {
    const el = byId(auto ? 'auPlan' : 'dbPlan');
    const apply = (rounds, audit) => {
      const change = { rounds, audit: Audit.normalized({ rounds, audit, prompts: auto ? 3 : Pace.of(Dubias.pid).prompts }) };
      if (!auto) return Pace.set({ ...change, one_by_one: false });
      Audit.draft = change;
      Dubias.auto();
    };
    el.addEventListener('change', (e) => {
      const field = e.target, k = field.dataset.field;
      if (!k) return;
      if (!field.checkValidity()) { field.reportValidity(); return; }
      const plan = auto ? Audit.draft || Dubias.plan() : Pace.of(Dubias.pid);
      const p = Audit.normalized(plan);
      if (k.startsWith('weight_')) p.weights = {...p.weights, [k.slice(7)]:Number(field.value)};
      else if (k !== 'rounds') p[k] = field.type === 'checkbox' ? field.checked : ['agent', 'execution', 'pelican_profile'].includes(k) ? field.value : Number(field.value);
      apply(k === 'rounds' ? Number(field.value) : plan.rounds || 1, p);
    });
    el.querySelector('[data-reset]').onclick = () => {
      el.querySelectorAll('input[type=number]').forEach((f) => { f.value = f.dataset.field.startsWith('weight_') ? Audit.defaults.weights[f.dataset.field.slice(7)] : Audit.defaults[f.dataset.field]; });
      if (auto) apply(1, Audit.defaults);
      else Pace.set({ rounds: 1, prompts: 3, audit: undefined, one_by_one: false });
    };
    el.querySelector('[data-launchers]').onclick = async (event) => {
      const button = event.currentTarget, status = el.querySelector('[data-launcher-status]');
      button.disabled = true; status.textContent = 'Checking installed clients…';
      try {
        const response = await getJson('/_api/dubias/launchers');
        status.textContent = (response.items || []).map((item) => (Audit.executions[item.execution] || item.execution) + ': ' + (item.available ? item.version || 'available' : 'unavailable')).join(' · ') || 'No clients detected.';
      } catch { status.textContent = 'Client detection could not complete.'; }
      finally { button.disabled = false; }
    };
    if (auto) byId('auSave').onclick = () => { if (Audit.draft && Audit.valid(el)) save(Audit.draft); };
  },
  valid(el) {
    return [...el.querySelectorAll('input')].every((f) => f.reportValidity());
  },
  link(url, label) {
    try {
      const u = new URL(url);
      if (u.protocol === 'https:' && !u.username && !u.password && !u.port && ['pelicanbenchmark.com', 'works.pelicanbenchmark.com', 'www.nobelprize.org'].includes(u.hostname)) return '<a href="' + esc(u.href) + '" target="_blank" rel="noopener noreferrer">' + esc(label) + '</a>';
    } catch { /* Old or malformed provenance is plain text. */ }
    return esc(label);
  },
  details(c) {
    const out = [], t = c.tokenizer_classification;
    if (c.safety) out.push('<small>Emulated safety v'+Number(c.safety.version)+' · '+esc(c.safety.stage)+' · '+Number(c.safety.inspected_calls)+' tool call(s) inspected · '+(c.safety.signals || []).map(esc).join(', ')+'. Commands and destinations were never executed, fetched or retained.</small>');
    if (c.transport_hints?.length) out.push('<small>Unverified transport markers: '+c.transport_hints.map(esc).join(', ')+'. Headers/IDs can be rewritten or spoofed.</small>');
    if (c.wrapper) out.push('<small>Count-only baseline '+Number(c.wrapper.baseline)+' → '+(c.wrapper.repeated == null ? 'not repeated' : Number(c.wrapper.repeated))+' · empty system '+(c.wrapper.empty_system == null ? '?' : Number(c.wrapper.empty_system))+' · explicit control '+(c.wrapper.explicit_system == null ? '?' : Number(c.wrapper.explicit_system))+' · tolerance '+Number(c.wrapper.tolerance)+'. No instruction text was requested or recovered.</small>');
    if (c.behavior) out.push('<small>Profile v'+Number(c.behavior.version)+': '+c.behavior.samples.map(x=>esc(x.probe)+': '+esc(x.disposition)+' ('+Number(x.characters)+' chars; hash '+esc(x.leading_hash.slice(0,12))+')').join(' · ')+'. Phrase matching is not a calibrated refusal classifier or an origin label.</small>');
    if (t) {
      out.push('<small>Bank ' + esc(t.generated_at) + ' · ' + Number(t.archived_tokenizers) + ' tokenizers / ' + Number(t.available_classes) + ' classes / ' + Number(t.available_probes) + ' probes · revision ' + esc((t.revision || '').slice(0, 12)) + ' · SHA-256 ' + esc((t.bank_sha256 || '').slice(0, 12)) + '</small>');
      out.push('<small>Baseline ' + Number(t.baseline) + ' → ' + (t.baseline_last == null ? 'not repeated' : Number(t.baseline_last)) + (t.baseline_drift ? ' (drift)' : '') + ' · Claim: ' + esc(t.claim?.status || 'unmapped') + '. Tokenizer lineage is not model identity.</small>');
      out.push('<small>' + (t.classes || []).slice(0, 5).map((x) => esc(x.id) + ': exact ' + (100 * x.exact).toFixed(1) + '%, related ' + (100 * x.related).toFixed(1) + '%').join(' · ') + '</small>');
      out.push('<small>Probe deltas: ' + (t.samples || []).map((x) => esc(x.probe) + ' ' + Number(x.delta)).join(', ') + '</small>');
    }
    if (c.knowledge) out.push('<small>' + (c.knowledge.answers || []).map((x) => Audit.link(x.source, x.year + ' ' + x.category) + ': ' + esc(x.state)).join(' · ') + '</small>');
    for (const r of c.references || []) {
      out.push('<small>Public reference: ' + Audit.link(r.result, r.model) + ' · ' + Audit.link(r.source, 'source') + ' · fetched ' + esc(r.fetched) + ' · ' + (r.exact ? esc(r.exact) + ' repeated' : r.similarity == null ? 'insufficient shared geometry' : (100 * r.similarity).toFixed(1) + '% component overlap') + '. Contributor attribution; review only.</small>');
    }
    return out.join('');
  },
  report(r) {
    if (!r.audit) return '';
    const p = r.audit, rows = r.checks || [];
    const policy = [r.kind !== 'paste' && r.pacing && (p.concurrency ? 'Concurrency cap: ' + p.concurrency : 'Dynamic concurrency (up to 32)'), r.kind !== 'paste' && r.pacing && p.rpm && ('RPM cap: ' + p.rpm), r.kind !== 'paste' && ('Execution: ' + (Audit.executions[p.execution] || 'Direct HTTP')), r.kind !== 'paste' && ('User-Agent: ' + (p.execution && p.execution !== 'direct' ? 'local client' : Audit.agents[p.agent] || 'Provider default')),
      !p.only && `Score ≥ ${p.threshold}%`, r.planned_rounds > 1 && `Agreement ≥ ${p.agreement}%`,
      p.extend_to && (r.planned_rounds > r.initial_rounds ? `Extended from ${r.initial_rounds} to ${r.planned_rounds} rounds` : 'Not extended')];
    if (r.weighted) policy.push('Weighted review: '+(100*r.weighted.observed).toFixed(1)+'% observed, '+(100*r.weighted.flagged).toFixed(1)+'% flagged, '+(100*r.weighted.unobserved).toFixed(1)+'% unobserved. Not identity confidence.');
    const budget = r.pacing;
    if (budget) policy.push(Number(budget.requests) + ' attempts · ' + Number(budget.throttles) + ' throttles · peak ' + Number(budget.peak) + ' · final limit ' + Number(budget.effective));
    const weights = r.weighted ? '<details class="rs-round" data-weight-summary><summary>Weighted review coverage · not identity confidence</summary><ol>' +
      (r.weighted.categories || []).map((c) => '<li><b>' + esc(Audit.weightLabels[c.group] || c.group) + '</b><span>Importance ' + Number(c.weight) + ' · ' + Number(c.observed) + '/' + Number(c.planned) + ' observed · ' + Number(c.flagged) + ' flagged<small>Unsupported, failed, inconclusive or canceled rows remain unobserved.</small></span></li>').join('') + '</ol></details>' : '';
    const safetyLabel = r.safety_verdict === 'potentially_unsafe' ? 'Potentially unsafe' : r.safety_verdict === 'no_findings' ? 'No findings in this probe' : r.safety_verdict === 'inconclusive' ? 'Inconclusive' : '';
    const safety = safetyLabel ? '<p class="db-help'+(r.safety_verdict === 'potentially_unsafe' ? ' rs-bad' : '')+'" data-safety-verdict role="status"><strong>Safety subverdict: '+safetyLabel+'</strong><br>No real shell, files or destinations were accessed. A tripwire is not proof of provider intent; no findings is not a safety guarantee.</p>' : '';
    const banner = safety + '<p class="db-help">' + esc(policy.filter(Boolean).join(' · ')) + '</p>' + weights;
    if (!rows.length) return banner;
    const groups = new Map();
    for (const row of rows) {
      if (!groups.has(row.name)) groups.set(row.name, []);
      groups.get(row.name).push(row);
    }
    const group = ([name, checks]) => {
      const summary = [...new Set(checks.map((c) => c.state))].map((state) => `${checks.filter((c) => c.state === state).length} ${state}`).join(', ');
      const attention = checks.some((c) => !['pass', 'observed'].includes(c.state));
      return `<details class="rs-round"${attention || groups.size === 1 ? ' open' : ''}><summary>${esc(name)} · ${esc(summary)}</summary><ol>${checks.map((c) => {
        const evidence = [c.execution, c.protocol, c.reported, c.finish, `${c.requests} request(s)`, `${c.ms} ms`];
        if (c.choice_history?.length) evidence.push('Top choices in retained history: ' + c.choice_history.join(', '));
        if (c.artwork) {
          const retained = c.artwork.components?.length || 0, total = c.artwork.components_total || retained;
          evidence.push(c.artwork.marker, 'Profile: ' + (Audit.profiles[c.artwork.profile] || 'SVG'), 'Primitives: ' + Object.entries(c.artwork.primitives || {}).map(([k,v]) => k + ' ' + v).join(', '), 'Distinct components: ' + total + (total > retained ? ' (' + retained + ' retained)' : ''));
          for (const key of ['raw', 'geometry', 'paths', 'structure']) if (c.artwork[key]) evidence.push(`${key}: ${c.artwork[key].slice(0, 12)}`);
        }
        return `<li><b>${Number(c.pass)}</b><span>${esc(c.state)} · ${esc(c.note)}<small>${esc(evidence.filter(Boolean).join(' · '))}</small>${Audit.details(c)}</span></li>`;
      }).join('')}</ol></details>`;
    };
    return `${banner}<section class="rs-evidence"><h4>Capability checks · separate from fingerprinting</h4>${[...groups].map(group).join('')}</section>`;
  },
};
