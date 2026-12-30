// Build the cfg(test) router, never a release binary that can access real profiles.
import { execFileSync } from 'node:child_process';
import { noGitPrompts, testProcess } from './test-process.mjs';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { setTimeout as sleep } from 'node:timers/promises';

const root = fileURLToPath(new URL('../', import.meta.url));
const windows = process.platform === 'win32';

export async function build(demo) {
  console.log('Building…');
  const out = execFileSync('cargo', ['test', '--locked', '--no-run', '--message-format=json'], { ...testProcess(), cwd: root, encoding: 'utf8', maxBuffer: 1 << 28, stdio: ['ignore', 'pipe', 'inherit'] });
  const made = out.split('\n').filter((l) => l.startsWith('{')).map((l) => JSON.parse(l));
  const program = made.find((m) => m.executable && m.profile?.test && m.target.name === 'exo-switch')?.executable;
  if (!program) throw new Error('The build made no test program.');
  // A copy, so that later builds aren't blocked while the demo runs.
  const copy = path.join(demo, windows ? 'demo.exe' : 'demo');
  // Windows keeps a program locked for a moment after it ends or was built.
  for (let left = 20; ; left--) {
    try { fs.copyFileSync(program, copy); return copy; } catch (error) {
      if (!left || !['EBUSY', 'EPERM', 'EACCES'].includes(error.code)) throw error;
      await sleep(500);
    }
  }
}

export function environment(demo, port) {
  const home = path.join(demo, 'home'), bin = path.join(demo, 'bin');
  // Only what a program needs to start. Everything personal points into the demo.
  const keep = ['SystemRoot', 'windir', 'ComSpec', 'PATHEXT', 'NUMBER_OF_PROCESSORS', 'LANG'];
  const env = Object.fromEntries(keep.filter((k) => process.env[k]).map((k) => [k, process.env[k]]));
  const system = windows ? [path.join(process.env.SystemRoot, 'System32')] : ['/usr/bin', '/bin'];
  const temp = path.join(demo, 'temp');
  fs.mkdirSync(temp, { recursive: true });
  return { ...env, ...noGitPrompts, PATH: [bin, ...system].join(path.delimiter), HOME: home, USERPROFILE: home, TEMP: temp, TMP: temp, TMPDIR: temp,
    APPDATA: path.join(home, 'AppData', 'Roaming'), LOCALAPPDATA: path.join(home, 'AppData', 'Local'), XDG_CONFIG_HOME: path.join(home, '.config'),
    CODEX_HOME: path.join(home, '.codex'), EXO_TEST_PROFILE: home, EXO_DEMO_PORT: String(port), EXO_SWITCH_PORT: String(port), NO_PROXY: '127.0.0.1,localhost' };
}
