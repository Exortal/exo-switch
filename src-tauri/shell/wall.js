/* Runs inside the pelican wall window. The page is the website's own, live; this
   only hides what is around the results, the way a reader view does. If the page
   changes and no results are found, it is shown as it is. */
(() => {
  const NAMES = { hot: '最热门', official: '官方画的', new: '全部' };
  const style = document.createElement('style');
  style.textContent = `[data-exo-hide]{display:none!important}
    [data-exo-path]{display:block!important;width:auto!important;max-width:none!important;min-width:0!important;margin:0!important;padding:0!important;border:0!important;background:none!important;box-shadow:none!important}
    html[data-exo],html[data-exo] body{background:#0a0a0a!important}
    [data-exo-list]{width:auto!important;max-width:none!important;margin:0!important;padding:16px!important;gap:16px!important;display:grid!important;grid-template-columns:repeat(auto-fill,minmax(280px,1fr))!important}
    [data-exo-list]>:not(article,[role=article]){grid-column:1/-1;color:#a3a3a3}`;
  let done = 'new', tries = 0, before = '', timer = 0;
  const words = (e) => (e.textContent || '').replace(/\s+/g, '');

  function clear() {
    for (const a of ['hide', 'path', 'list']) document.querySelectorAll(`[data-exo-${a}]`).forEach((e) => e.removeAttribute(`data-exo-${a}`));
    document.documentElement.removeAttribute('data-exo');
  }
  /* Presses the site's own filter. Before the site is ready a press does nothing,
     so it counts only once the first result is another one. */
  function pick(card) {
    const want = /exo=(\w+)/.exec(location.hash)?.[1] || 'new', now = card.querySelector('a')?.href + words(card);
    if (!NAMES[want] || want === done) return;
    if (tries && now !== before) { done = want; tries = 0; return; }
    if (tries >= 6) { done = want; tries = 0; return; }
    const b = [...document.querySelectorAll('button')].find((x) => words(x) === NAMES[want]);
    if (!b) return;
    before = now;
    tries++;
    b.click();
    setTimeout(strip, 900);
  }
  function strip() {
    // One drawing's own page is left as it is.
    if (!/^\/pelican\/?$/.test(location.pathname)) { clear(); return; }
    const cards = document.querySelectorAll('main article, main [role=article]');
    if (!cards.length) return;
    pick(cards[0]);
    let list = cards[0].parentElement;
    while (list && !list.contains(cards[cards.length - 1])) list = list.parentElement;
    if (!list || list === document.body) return;
    if (!style.isConnected) document.head.append(style);
    document.documentElement.setAttribute('data-exo', '');
    document.querySelectorAll('[data-exo-list]').forEach((e) => { if (e !== list) e.removeAttribute('data-exo-list'); });
    list.removeAttribute('data-exo-hide');
    list.setAttribute('data-exo-list', '');
    for (let e = list; e !== document.body; e = e.parentElement) {
      if (e !== list) e.setAttribute('data-exo-path', '');
      for (const s of e.parentElement.children) {
        // Keep "load more", messages and dialogs, such as the one for signing in.
        const keep = s === e || /^(SCRIPT|STYLE|LINK)$/.test(s.tagName) || s.matches('[role=dialog],[role=alert],dialog') || s.querySelector('[role=dialog],dialog[open]') || (words(s).length < 24 && /加载/.test(words(s)));
        s.toggleAttribute('data-exo-hide', !keep);
      }
    }
  }
  const soon = () => { clearTimeout(timer); timer = setTimeout(strip, 60); };
  const start = () => { new MutationObserver(soon).observe(document.body, { childList: true, subtree: true }); strip(); };
  addEventListener('hashchange', () => { tries = 0; scrollTo(0, 0); soon(); });
  document.body ? start() : addEventListener('DOMContentLoaded', start);
})();
