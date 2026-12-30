// Dashboard pairing never uses cookies: localhost cookies would reach other ports.
// Keep the key in this tab, remove it from the address bar, and never add it to
// inference, third-party or redirected requests.
(() => {
  const storage = 'exo.management';
  const fragment = /^#exo=([a-f0-9]{64})$/.exec(location.hash);
  if (fragment) history.replaceState(null, '', location.pathname + location.search);
  let key = fragment?.[1];
  try {
    if (key) sessionStorage.setItem(storage, key);
    else key = sessionStorage.getItem(storage);
  } catch { /* A private webview may only support the current navigation. */ }

  let locked = false;
  function unpaired() {
    if (locked) return;
    locked = true;
    if (location.pathname === '/_ui/exa') return;
    const box = document.createElement('dialog');
    box.setAttribute('aria-label', 'Pair Exo Switch');
    const title = document.createElement('h2');
    title.textContent = 'Open the paired dashboard';
    const help = document.createElement('p');
    help.textContent = 'Reopen Exo Switch from the tray, or open the listener HTML file in your ExoProxy folder. Management is only available on a loopback listener.';
    box.append(title, help);
    box.addEventListener('cancel', (event) => event.preventDefault());
    document.body.append(box);
    box.showModal();
  }

  const send = window.fetch.bind(window);
  window.fetch = async (input, options) => {
    const url = new URL(input instanceof Request ? input.url : input, document.baseURI);
    if (url.origin !== location.origin || !url.pathname.startsWith('/_api/')) return send(input, options);
    const headers = new Headers(options?.headers ?? (input instanceof Request ? input.headers : {}));
    if (key) headers.set('X-Exo-Session', key);
    const response = await send(input, { ...options, headers, cache: 'no-store', redirect: 'error' });
    if (response.status === 401 || (response.status === 403 && url.pathname === '/_api/state')) unpaired();
    return response;
  };

  // Native EventSource cannot attach a session header. Axum emits text events
  // and heartbeat comments. Reassemble lines across arbitrary UTF-8 chunks.
  window.ExoEvents = class {
    constructor() { this.connect(); }
    async connect() {
      try {
        const response = await fetch('/_api/events');
        if (!response.ok) throw Error('Could not subscribe to dashboard events.');
        this.onopen?.();
        const reader = response.body.getReader();
        const decoder = new TextDecoder();
        let pending = '';
        try {
          for (;;) {
            const { value, done } = await reader.read();
            if (done) break;
            pending += decoder.decode(value, { stream: true });
            const frames = pending.split(/\r?\n\r?\n/);
            pending = frames.pop();
            if (pending.length > 4194304) throw Error('Dashboard event too large.');
            for (const frame of frames) {
              const data = frame.split(/\r?\n/).filter(line => line.startsWith('data:'))
                .map(line => line.slice(5).replace(/^ /, '')).join('\n');
              if (data) this.onmessage?.({ data });
            }
          }
        } finally { await reader.cancel(); }
      } catch { /* A backend restart also closes the socket. */ }
      if (!locked) {
        this.onerror?.();
        setTimeout(() => this.connect(), 3000);
      }
    }
  };
})();
