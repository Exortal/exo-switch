/* Manual plans are local to the provider. The scheduler uses only the
   independently saved server plan, never the current form or localStorage. */
'use strict';
const Audit = {
  defaults: { threshold: 90, agreement: 51, extend_to: 0, trigger: 50, agent: 'provider', only: false,
    tools: 0, tokenizer: 0, thinking: 0, pelican: 0, extended: 0 },
  sections: [
    ['tools', 'Forced tool call', 'Check arguments and read a fresh receipt from the tool result.', 2],
    ['tokenizer', 'Token counts', 'Compare a sample, an empty baseline and native counts where available.', 3],
    ['thinking', 'Thinking signals', 'Adaptive thinking, signature presence or reasoning counters.', 1],
    ['extended', 'Extended set', 'Self-report, cutoff, five tasks, word choice and JSON format.', 5],
    ['pelican', 'Pelican SVG', 'Random marker, badge, wheel and motion. Checks for reused shapes.', 1],
  ],
  agents: { provider: 'Provider default', harness: 'Headless harness', web: 'Headless web', curl: 'Direct curl' },
  agentOptions: () => Object.entries(Audit.agents).map(([k, name]) => `<option value="${k}">${name}</option>`).join(''),
  options: (n, off = false) => (off ? '<option value="0">Off</option>' : '') + Array.from({ length: n }, (_, i) => `<option>${i + 1}</option>`).join(''),
  form(auto) {
    const number = (key, name, min) => `<label>${name}<input type="number" data-field="${key}" min="${min}" max="100" step="1" required></label>`;
    return `<details class="db-audit" id="${auto ? 'auPlan' : 'dbPlan'}">
      <summary>${auto ? 'Scheduled plan' : 'Audit options'}<span></span></summary>
      <div class="db-options">
        <label>User-Agent<select class="limit-select" data-field="agent">${Audit.agentOptions()}</select></label>
        <p>Only the header changes. Exo sends the requests directly.</p>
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
        <h4>Extra checks · passes per model</h4>
        <p>These use quota. They never vote on identity.</p>
        ${Audit.sections.map(([key, label, hint]) => `<label><span>${label}<small>${hint}</small></span><select class="limit-select" data-field="${key}">${Audit.options(5, true)}</select></label>`).join('')}
        <p role="status" class="db-estimate"></p>
        ${auto ? '<p id="auPending" hidden>Unsaved changes. Automatic audits still use the saved plan.</p>' : ''}
        <div class="db-actions"><button type="button" class="btn btn-sm" data-reset>Reset plan</button>${auto ? '<button type="button" class="btn btn-sm btn-accent" id="auSave">Save plan</button>' : ''}</div>
      </div></details>`;
  },
  count(p) {
    return Audit.sections.reduce((n, [k, , , cost]) => n + (p?.[k] || 0) * cost, 0);
  },
  estimate({ audit, rounds = 1, prompts = 3 }, models = 1) {
    const extra = Audit.count(audit), first = audit?.only ? 0 : rounds * prompts;
    const cap = audit?.extend_to ? audit.extend_to * prompts : first;
    const total = (cap + extra) * models;
    if (!total) return 'Select at least one extra check.';
    return [first ? `${first} fingerprint prompts${cap > first ? ` (up to ${cap})` : ''}` : '', extra ? `up to ${extra} extra requests` : '']
      .filter(Boolean).join(' + ') + ` per model. Up to ${total} planned requests${first ? ' before protocol retries' : ''}.`;
  },
  normalized(plan) {
    const p = { ...Audit.defaults, ...plan.audit };
    if (p.only || plan.prompts < 3 || p.extend_to <= plan.rounds) p.extend_to = 0;
    return p;
  },
  draw(auto, source) {
    const el = byId(auto ? 'auPlan' : 'dbPlan');
    const plan = auto && Audit.draft || source;
    const rounds = plan.rounds || 1, p = Audit.normalized(plan), short = plan.prompts < 3;
    el.querySelector('.db-policy').hidden = p.only;
    el.querySelectorAll('[data-field]').forEach((field) => {
      const k = field.dataset.field;
      if (field.type === 'checkbox') field.checked = p[k];
      else if (document.activeElement !== field || field.tagName === 'SELECT') field.value = String(k === 'rounds' ? rounds : p[k]);
      if (k === 'extend_to') [...field.options].forEach((opt) => { opt.disabled = +opt.value > 0 && +opt.value <= rounds; });
      if (field.closest('.db-policy')) field.disabled = short || p.only || (k === 'trigger' && !p.extend_to) || (k === 'extend_to' && rounds === 10);
    });
    const extra = Audit.count(p), options = [p.only ? 'Checks only' : `${rounds} × ${plan.prompts || 3}`,
      !short && !p.only && `${p.threshold}%`, p.extend_to && `extend to ${p.extend_to}`, extra && `+${extra}`];
    setText(el.querySelector('summary span'), options.filter(Boolean).join(' · '));
    setText(el.querySelector('.db-estimate'), Audit.estimate({ ...plan, audit: p }));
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
      if (!auto) return Pace.set(change);
      Audit.draft = change;
      Dubias.auto();
    };
    el.addEventListener('change', (e) => {
      const field = e.target, k = field.dataset.field;
      if (!k) return;
      if (!field.checkValidity()) { field.reportValidity(); return; }
      const plan = auto ? Audit.draft || Dubias.plan() : Pace.of(Dubias.pid);
      const p = Audit.normalized(plan);
      if (k !== 'rounds') p[k] = k === 'only' ? field.checked : k === 'agent' ? field.value : Number(field.value);
      apply(k === 'rounds' ? Number(field.value) : plan.rounds || 1, p);
    });
    el.querySelector('[data-reset]').onclick = () => {
      el.querySelectorAll('input[type=number]').forEach((f) => { f.value = Audit.defaults[f.dataset.field]; });
      if (auto) apply(1, Audit.defaults);
      else Pace.set({ rounds: 1, prompts: 3, audit: undefined, one_by_one: false });
    };
    if (auto) byId('auSave').onclick = () => { if (Audit.draft && Audit.valid(el)) save(Audit.draft); };
  },
  valid(el) {
    return [...el.querySelectorAll('input')].every((f) => f.reportValidity());
  },
  report(r) {
    if (!r.audit) return '';
    const p = r.audit, rows = r.checks || [];
    const policy = [r.kind !== 'paste' && `User-Agent: ${Audit.agents[p.agent] || 'Provider default'}`,
      !p.only && `Score ≥ ${p.threshold}%`, r.planned_rounds > 1 && `Agreement ≥ ${p.agreement}%`,
      p.extend_to && (r.planned_rounds > r.initial_rounds ? `Extended from ${r.initial_rounds} to ${r.planned_rounds} rounds` : 'Not extended')];
    const banner = `<p class="db-help">${esc(policy.filter(Boolean).join(' · '))}</p>`;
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
        const evidence = [c.protocol, c.reported, c.finish, `${c.requests} request(s)`, `${c.ms} ms`];
        if (c.choice_history?.length) evidence.push('Top choices in retained history: ' + c.choice_history.join(', '));
        if (c.artwork) {
          evidence.push(c.artwork.marker);
          for (const key of ['raw', 'geometry', 'paths']) if (c.artwork[key]) evidence.push(`${key}: ${c.artwork[key].slice(0, 12)}`);
        }
        return `<li><b>${Number(c.pass)}</b><span>${esc(c.state)} · ${esc(c.note)}<small>${esc(evidence.filter(Boolean).join(' · '))}</small></span></li>`;
      }).join('')}</ol></details>`;
    };
    return `${banner}<section class="rs-evidence"><h4>Capability checks · separate from fingerprinting</h4>${[...groups].map(group).join('')}</section>`;
  },
};
