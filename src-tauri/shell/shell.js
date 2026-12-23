const $ = (id) => document.getElementById(id);
const VIEWS = {
  starting: ['Starting Exo Switch…', ''],
  updating: ['Updating Exo Switch…', 'It will be back in a few seconds.'],
  stopped: ["Exo Switch isn't running", "Tools that use the proxy can't connect until it's started."],
};

function render(name, error = '') {
  const [title, text] = VIEWS[name] || VIEWS.starting;
  $('title').textContent = title;
  $('text').textContent = text;
  $('error').textContent = error;
  $('error').hidden = !error;
  $('start').hidden = name !== 'stopped';
  document.body.classList.toggle('idle', name === 'stopped');
  if (name === 'stopped') $('start').focus();
}

const fromHash = () => render(location.hash.slice(1));
addEventListener('hashchange', fromHash);
fromHash();

// On success the window opens the dashboard by itself.
$('start').addEventListener('click', async () => {
  render('starting');
  try {
    await window.__TAURI__.core.invoke('start_backend');
  } catch (e) {
    render('stopped', String(e));
  }
});

const win = window.__TAURI__.window.getCurrentWindow();
$('min').addEventListener('click', () => win.minimize());
$('close').addEventListener('click', () => win.close());
