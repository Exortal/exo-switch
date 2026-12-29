// The apps on the right of the Providers page. A click opens an app in the middle, to
// choose its models (wire-board.js).
const AppRail = {
  // Icons are in apps.svg, or in brands.svg when the maker's own mark is used.
  APPS: [
    ['claude', 'Claude Code & Desktop', 'claude', '#d97757'], ['opencode', 'OpenCode'], ['agy', 'Antigravity', 'antigravity'],
    ['zcode', 'ZCode'], ['codex', 'Codex', 'openai'], ['gemini', 'Gemini CLI', 'gemini', '#6ea2ff'], ['grok', 'Grok Build', 'grok'],
    ['openclaw', 'OpenClaw'], ['hermes', 'Hermes'], ['pi', 'Pi'], ['mcode', 'MiniMax Code', 'minimax', '#f0467a'],
    ['kimi', 'Kimi Code', 'kimi', '#4aa3ff'], ['deepseek', 'DeepSeek Harness', 'deepseek', '#6f8cff'], ['omp', 'Oh My Pi'],
    ['copilot', 'Copilot CLI'], ['workbuddy', 'WorkBuddy'], ['codebuddy', 'CodeBuddy CLI'], ['qoder', 'Qoder CLI'], ['b3code', 'b3 code', 'b3code', '#e5484d'], ['cli', 'Other command lines', 'terminal'],
  ],
  OURS: ['antigravity', 'opencode', 'openclaw', 'copilot', 'qoder', 'codebuddy', 'workbuddy', 'pi', 'omp', 'hermes', 'zcode', 'b3code'],

  name(id) { return this.APPS.find(([app]) => app === id)?.[1]; },
  mark(id, size = 18) {
    const [, , own, color] = this.APPS.find(([app]) => app === id) || [null, null, 'terminal'], art = own || id;
    if (art === 'terminal') return `<svg viewBox="0 0 24 24" width="${size}" height="${size}" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m5 7 5 5-5 5M13 17h6"/></svg>`;
    const file = this.OURS.includes(art) ? 'apps' : 'brands';
    return `<svg width="${size}" height="${size}" fill="currentColor"${color ? ` style="color:${color}"` : ''} aria-hidden="true"><use href="/_ui/${file}.svg#${art}"/></svg>`;
  },

  attach() {
    byId('appRows').innerHTML = this.APPS.map(([id, name]) => `<button type="button" class="app-row" data-app="${id}" aria-pressed="false" title="${esc(name)}">
      <span class="app-mark">${this.mark(id)}<i class="hdot"></i></span><span class="hname">${esc(name)}</span><span class="hstate"></span></button>`).join('');
    byId('appRows').addEventListener('click', (e) => {
      const app = e.target.closest('[data-app]')?.dataset.app;
      if (app) app === Board.app ? Board.close() : Board.open(app);
    });
  },

  /* What an app uses now: its providers, its models if they were picked, and their level. */
  uses(id) {
    const svc = Context.data[id], models = (AppSettings.apps.find((a) => a.id === id)?.models || []).map((m) => Thinking.split(m));
    let pids = [...new Set(models.map((m) => m.provider))];
    if (!pids.length && svc?.wired && svc.pid) pids = [svc.pid];
    if (!pids.length && id === 'codex') pids = S.providers.filter((p) => p.is_codex_active).map((p) => p.id);
    return { pids, models };
  },
  /* Why an app may not work, or nothing. */
  fault(id) {
    const { problem } = AppSettings.apps.find((a) => a.id === id) || {};
    return problem || this.uses(id).pids.map((pid) => {
      const p = S.providers.find((x) => x.id === pid);
      return !p ? `${pid} was removed from Exo.` : wiringProblem(p, id);
    }).find(Boolean) || '';
  },

  paint() {
    for (const row of byId('appRows').children) {
      const id = row.dataset.app, { pids } = this.uses(id), open = id === Board.app, fault = this.fault(id);
      const who = pids.map((pid) => S.providers.find((p) => p.id === pid)?.name || pid).join(', ');
      row.classList.toggle('on', pids.length > 0);
      row.classList.toggle('bad', !!fault);
      row.classList.toggle('open', open);
      row.setAttribute('aria-pressed', String(open));
      row.title = `${this.name(id)}: ${fault || (who ? `uses ${who}` : 'not connected')}`;
      if (!row.classList.contains('busy')) setText(row.querySelector('.hstate'), fault ? 'Problem' : '');
    }
  },
};
