// How hard models think: the choices when giving a model to an app. A level is kept in
// the model's ID, as in exo/provider@high/model.
const Thinking = {
  LEVELS: { none: 'Off', low: 'Low', medium: 'Medium', high: 'High', xhigh: 'Extra high', max: 'Max' },
  // Levels in the open model list, by ID without a level.
  picked: new Map(),

  split(id) {
    const [, provider, level, model] = /^exo\/([^/]*?)(?:@(none|low|medium|high|xhigh|max))?\/(.*)$/.exec(id) || [];
    return provider === undefined ? { id, level: '' } : { id: `exo/${provider}/${model}`, level: level || '', provider };
  },
  join(id) {
    const level = this.picked.get(id);
    return level ? id.replace(/^exo\/([^/]*)/, `exo/$1@${level}`) : id;
  },
  options(first) {
    return [new Option(first, ''), ...Object.entries(this.LEVELS).map(([value, name]) => new Option(name, value))];
  },

  open(ids) {
    this.picked = new Map(ids.map((id) => this.split(id)).filter((m) => m.level).map((m) => [m.id, m.level]));
    byId('catalogThinking').value = '';
  },
  /* The choice beside one model. It only matters once the model is ticked. */
  field(id, on) {
    const select = document.createElement('select');
    select.className = 'think-pick';
    select.setAttribute('aria-label', 'Thinking for ' + id.replace(/^exo\//, ''));
    select.append(...this.options('App decides'));
    select.value = this.picked.get(id) || '';
    select.hidden = !on;
    select.onchange = () => this.pick(id, select.value);
    return select;
  },
  pick(id, level) {
    if (level) this.picked.set(id, level); else this.picked.delete(id);
  },
  /* Gives every ticked model the same level. */
  all(select) {
    if (select.value === '') return;
    for (const id of catalogSelection) this.pick(id, select.value === 'app' ? '' : select.value);
    select.value = '';
    filterCatalog();
  },

  attach() {
    byId('catalogThinking').append(...this.options('Choose a level'));
    byId('catalogThinking').options[0].after(new Option('App decides', 'app'));
  },
};
Thinking.attach();
