import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import net from 'node:net';
import { spawnSync } from 'node:child_process';
import { testProcess } from '../../scripts/test-process.mjs';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import * as codex from './adapters/codex.mjs';
import * as opencode from './adapters/opencode.mjs';

const require = createRequire(import.meta.url);
const here = path.dirname(fileURLToPath(import.meta.url));
const theme = require('./theme.cjs');
const runtime = require('./claude-desktop-patch.js');
const THEMER = path.join(here, 'themer.mjs');

const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function tempDir(prefix) {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

test('normalizes defaults and derives a dark palette', () => {
  const { theme: normalized, warnings } = theme.describeTheme({});
  assert.deepEqual(warnings, []);
  assert.equal(normalized.foreground, '#E7EDF7');
  assert.equal(normalized.background, '#0C1320');
  assert.equal(normalized.accent, '#D97757');
  assert.equal(normalized.effectiveMode, 'dark');
  assert.equal(normalized.borderThickness, '1px');
  assert.equal(normalized.cornerRadius, '14px');
  assert.notEqual(normalized.sidebarBackground, normalized.background);
  assert.ok(theme.contrastRatio(theme.parseHex(normalized.accentForeground), theme.parseHex(normalized.accent)) >= 4.5);
});

test('normalizes overrides, accepts borderRadius as an alias and clamps invalid values', () => {
  const first = theme.describeTheme({
    foreground: '#101010', background: '#FFFFFF', sidebarBackground: '#F2F2F2', panelBackground: '#EFEFEF',
    popoverBackground: '#EEEEEE', userMessageBackground: '#E8E8E8', accent: '#1E6BFF', borderColor: '#445566',
    borderThickness: 2, cornerRadius: 6, mode: 'auto'
  });
  assert.deepEqual(first.warnings, []);
  assert.equal(first.theme.effectiveMode, 'light');
  assert.equal(first.theme.sidebarBackground, '#F2F2F2');
  assert.equal(first.theme.borderThickness, '2px');
  assert.equal(theme.describeTheme({ borderRadius: '9px' }).theme.cornerRadius, '9px');
  const clamped = theme.describeTheme({ borderThickness: 99, cornerRadius: -3, foreground: 'red' });
  assert.equal(clamped.theme.borderThickness, '4px');
  assert.equal(clamped.theme.cornerRadius, '0px');
  assert.equal(clamped.theme.foreground, '#E7EDF7');
  assert.equal(clamped.warnings.length, 3);
});

test('generates Claude Desktop CSS for background, sidebar, accent, border and radius', () => {
  const css = theme.buildThemeCss({
    foreground: '#101010', background: '#FFFFFF', sidebarBackground: '#F2F2F2', accent: '#1E6BFF',
    borderColor: '#445566', borderThickness: 2, cornerRadius: 6
  });
  assert.ok(css.includes('--cds-surface-0: #FFFFFF !important;'));
  assert.ok(css.includes('--cds-surface-sidebar: #F2F2F2 !important;'));
  assert.ok(css.includes('--cds-fill-accent: #1E6BFF !important;'));
  assert.ok(css.includes('--cds-role-accent-fill: #1E6BFF !important;'));
  assert.ok(css.includes('--cds-orange-400: #1E6BFF !important;'));
  assert.ok(css.includes('--cds-border: #445566 !important;'));
  assert.ok(css.includes('--cds-ring-inner: 2px !important;'));
  assert.ok(css.includes('--cds-radius: 6px !important;'));
  assert.ok(css.includes('color-scheme: light !important;'));
});

test('patched Claude Desktop runtime builds CSS and injects into dom-ready windows', () => {
  assert.equal(runtime.themeCss({ theme: { enabled: false } }), '');
  assert.ok(runtime.themeCss({ theme: { cornerRadius: '11px' } }).includes('--cds-radius: 11px !important;'));
  const resolved = runtime.resolveClaudeBinary('/nonexistent');
  assert.ok(resolved === null || fs.existsSync(resolved));
  const temp = tempDir('exo-runtime-test-');
  try {
    fs.writeFileSync(path.join(temp, 'claude-desktop-patch.json'), JSON.stringify({
      cli: { usePath: false },
      theme: { enabled: true, foreground: '#E7EDF7', background: '#0C1320', cornerRadius: '11px' }
    }));
    const inserted = [];
    let createdHandler = null;
    let domReady = null;
    const contents = { isDestroyed: () => false, isLoading: () => true, on: (event, cb) => { if (event === 'dom-ready') domReady = cb; }, insertCSS: async (value) => { inserted.push(value); } };
    const electron = {
      nativeTheme: { themeSource: 'system' },
      app: { on: (event, handler) => { if (event === 'web-contents-created') createdHandler = handler; }, whenReady: () => Promise.resolve() },
      webContents: { getAllWebContents: () => [] }
    };
    assert.equal(runtime.installTheme(electron, temp), true);
    assert.equal(runtime.resolveClaudeBinary(temp), null);
    assert.equal(electron.nativeTheme.themeSource, 'dark');
    createdHandler(null, contents);
    domReady();
    assert.equal(inserted.length, 1);
    assert.ok(inserted[0].includes('--cds-surface-sidebar:'));
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

test('Codex tmTheme is a complete plist with theme colors and syntax scopes', () => {
  const xml = codex.buildTmTheme({ foreground: '#E7EDF7', background: '#0C1320', accent: '#D97756' });
  assert.ok(xml.startsWith('<?xml version="1.0" encoding="UTF-8"?>'));
  assert.ok(xml.includes('<key>background</key><string>#0C1320</string>'));
  assert.ok(xml.includes('<key>foreground</key><string>#E7EDF7</string>'));
  assert.ok(xml.includes('<key>caret</key><string>#D97756</string>'));
  assert.ok(xml.includes('<key>selection</key><string>#'));
  assert.ok(xml.includes('entity.name.function'));
  assert.ok(xml.includes('markup.heading'));
  assert.ok(xml.trimEnd().endsWith('</plist>'));
});

test('Codex TOML editor updates [tui] in place, preserves comments/tables and restores exactly', () => {
  const original = 'model = "gpt-5"\n\n# user section\n[tui]\ntheme = "old" # keep this\nanimations = false\n\n[mcp_servers.foo]\ncommand = "node"\n';
  const entries = codex.buildTuiKeys({}, { contentMaxWidth: 110, sidebarWidthPercent: 34, animations: true, effects: { starfield: false }, statusLineColors: true }, 'exo-switch');
  const applied = codex.applyTuiKeys(original, entries);
  assert.equal(applied.ok, true);
  assert.ok(applied.text.includes('theme = "exo-switch" # keep this'));
  assert.ok(applied.text.includes('max_conversation_width = 110'));
  assert.ok(applied.text.includes('sidebar_width_percent = 34'));
  assert.ok(applied.text.includes('animations = true'));
  assert.ok(applied.text.includes('effects.starfield = false'));
  assert.ok(applied.text.includes('status_line_use_colors = true'));
  assert.ok(applied.text.includes('[mcp_servers.foo]\ncommand = "node"'));
  assert.equal(codex.readTuiValue(applied.text, 'max_conversation_width'), '110');
  const restored = codex.restoreTuiKeys(applied.text, applied.changes);
  assert.equal(restored.ok, true);
  assert.equal(restored.text, original);

  const created = codex.applyTuiKeys('model = "gpt-5"\n', [['theme', '"exo-switch"']]);
  assert.equal(created.ok, true);
  assert.ok(created.text.includes('[tui]\ntheme = "exo-switch"'));
  assert.equal(codex.restoreTuiKeys(created.text, created.changes).text, 'model = "gpt-5"\n');

  assert.equal(codex.applyTuiKeys('tui = { theme = "old" }\n', [['theme', '"x"']]).ok, false);
  assert.equal(codex.applyTuiKeys('tui.theme = "old"\n', [['theme', '"x"']]).ok, false);
});

test('Codex adapter applies native files and restores the previous state', () => {
  const temp = tempDir('exo-codex-adapter-');
  const home = path.join(temp, 'codex');
  const stateDir = path.join(temp, 'state');
  fs.mkdirSync(home, { recursive: true });
  const configPath = path.join(home, 'config.toml');
  const original = 'model = "gpt-5"\n\n[tui]\ntheme = "old"\nanimations = false\n';
  fs.writeFileSync(configPath, original);
  try {
    const applied = codex.apply({
      theme: { foreground: '#E7EDF7', background: '#0C1320', accent: '#D97756', borderThickness: '2px', cornerRadius: '12px' },
      layout: { contentMaxWidth: 100, sidebarWidthPercent: 33, animations: true, effects: { shimmer: false } },
      input: { home }, env: {}, stateDir
    });
    assert.equal(applied.ok, true);
    assert.equal(applied.method, 'native-config');
    assert.ok(applied.applied.layout.includes('contentMaxWidth'));
    assert.ok(applied.unsupported.includes('borderThickness'));
    assert.ok(fs.existsSync(path.join(home, 'themes', 'exo-switch.tmTheme')));
    assert.equal(codex.readTuiValue(fs.readFileSync(configPath, 'utf8'), 'theme'), '"exo-switch"');
    const status = codex.status({ input: { home }, env: {}, stateDir });
    assert.equal(status.managedTheme, true);
    assert.equal(status.themeFileExists, true);
    assert.equal(status.layout.maxConversationWidth, 100);
    assert.equal(status.layout.animations, true);
    const reset = codex.reset({ input: { home }, env: {}, stateDir });
    assert.equal(reset.restored, true);
    assert.equal(fs.readFileSync(configPath, 'utf8'), original);
    assert.equal(fs.existsSync(path.join(home, 'themes', 'exo-switch.tmTheme')), false);
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

test('OpenCode theme JSON follows its schema and maps accent, borders and syntax tokens', () => {
  const built = opencode.buildOpenCodeTheme({ foreground: '#E7EDF7', background: '#0C1320', accent: '#D97756', borderColor: '#334155' });
  assert.equal(built.$schema, 'https://opencode.ai/theme.json');
  assert.equal(built.theme.background, '#0C1320');
  assert.equal(built.theme.text, '#E7EDF7');
  assert.equal(built.theme.accent, '#D97756');
  assert.equal(built.theme.border, '#334155');
  assert.equal(built.theme.borderActive, '#D97756');
  assert.ok(Object.keys(built.theme).length >= 45);
  assert.ok('syntaxKeyword' in built.theme && 'markdownHeading' in built.theme && 'diffAdded' in built.theme);
});

test('OpenCode cli patch sets native layout keys and reverts them', () => {
  const existing = { $schema: 'https://opencode.ai/v2/cli.json', theme: 'tokyonight', prompt: { max_width: 80 }, session: { verbosity: 'high' } };
  const plan = opencode.buildCliPatch(existing, 'exo-switch', { promptMaxHeight: 12, promptMaxWidth: 100, diffStyle: 'stacked', scrollSpeed: 1.5, scrollAcceleration: true, mouse: false });
  assert.equal(plan.next.theme, 'exo-switch');
  assert.deepEqual(plan.next.prompt, { max_width: 100, max_height: 12 });
  assert.equal(plan.next.diff_style, 'stacked');
  assert.equal(plan.next.scroll_speed, 1.5);
  assert.deepEqual(plan.next.scroll_acceleration, { enabled: true });
  assert.equal(plan.next.mouse, false);
  assert.equal(plan.next.session.verbosity, 'high');
});

test('OpenCode adapter applies and restores cli.json and custom theme file', () => {
  const temp = tempDir('exo-opencode-adapter-');
  const configDir = path.join(temp, 'opencode');
  const stateDir = path.join(temp, 'state');
  fs.mkdirSync(configDir, { recursive: true });
  const cliPath = path.join(configDir, 'cli.json');
  const original = { $schema: 'https://opencode.ai/v2/cli.json', theme: 'tokyonight', prompt: { max_width: 80 }, session: { verbosity: 'high' } };
  fs.writeFileSync(cliPath, `${JSON.stringify(original, null, 2)}\n`);
  try {
    const applied = opencode.apply({
      theme: { foreground: '#E7EDF7', background: '#0C1320', accent: '#D97756', borderColor: '#334155', borderThickness: '2px' },
      layout: { promptMaxHeight: 12, promptMaxWidth: 100, diffStyle: 'stacked', scrollSpeed: 1.25, scrollAcceleration: true, mouse: false },
      input: { configDir }, env: {}, stateDir
    });
    assert.equal(applied.ok, true);
    assert.equal(applied.method, 'native-config');
    assert.ok(applied.unsupported.includes('borderThickness'));
    const cli = JSON.parse(fs.readFileSync(cliPath, 'utf8'));
    assert.equal(cli.theme, 'exo-switch');
    assert.equal(cli.prompt.max_height, 12);
    assert.equal(cli.prompt.max_width, 100);
    assert.equal(cli.diff_style, 'stacked');
    assert.equal(cli.session.verbosity, 'high');
    const themePath = path.join(configDir, 'themes', 'exo-switch.json');
    assert.equal(JSON.parse(fs.readFileSync(themePath, 'utf8')).$schema, 'https://opencode.ai/theme.json');
    const status = opencode.status({ input: { configDir }, env: {}, stateDir });
    assert.equal(status.managedTheme, true);
    assert.equal(status.themeFileExists, true);
    assert.equal(status.layout.promptMaxHeight, 12);
    const reset = opencode.reset({ input: { configDir }, env: {}, stateDir });
    assert.equal(reset.restored, true);
    assert.deepEqual(JSON.parse(fs.readFileSync(cliPath, 'utf8')), original);
    assert.equal(fs.existsSync(themePath), false);

    fs.writeFileSync(cliPath, '{ not json');
    const broken = opencode.apply({ theme: {}, layout: {}, input: { configDir }, env: {}, stateDir });
    assert.equal(broken.ok, false);
    assert.equal(fs.readFileSync(cliPath, 'utf8'), '{ not json');
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

function runThemer(stateDir, payload) {
  const result = spawnSync(process.execPath, [THEMER, '--state-dir', stateDir], {
    ...testProcess(), input: JSON.stringify(payload), encoding: 'utf8', timeout: 14000
  });
  assert.equal(result.status, 0, result.stderr || result.stdout);
  return JSON.parse(result.stdout);
}

test('preview is side-effect free and explain documents native-first adapters', () => {
  const temp = tempDir('exo-themer-preview-');
  const stateDir = path.join(temp, 'state');
  const codexHome = path.join(temp, 'codex');
  const opencodeDir = path.join(temp, 'opencode');
  const patchedDir = path.join(temp, 'patched');
  fs.mkdirSync(path.join(patchedDir, 'resources'), { recursive: true });
  try {
    const preview = runThemer(stateDir, {
      action: 'preview',
      input: {
        harness: 'all', includeCss: true,
        theme: { foreground: '#E7EDF7', background: '#0C1320', accent: '#D97756', borderThickness: 2 },
        layout: { contentMaxWidth: 110, promptMaxHeight: 12, diffStyle: 'stacked' },
        harnessOptions: {
          codex: { home: codexHome }, opencode: { configDir: opencodeDir },
          'claude-desktop': { target: 'patched', instanceDir: patchedDir }
        }
      }
    });
    assert.equal(preview.ok, true);
    assert.equal(preview.dryRun, true);
    assert.equal(preview.results.length, 5);
    assert.equal(preview.results.find((r) => r.harness === 'codex').method, 'native-config');
    assert.equal(preview.results.find((r) => r.harness === 'codex-gui').method, 'native-config');
    assert.equal(preview.results.find((r) => r.harness === 'codex-gui').dryRun, true);
    assert.equal(preview.results.find((r) => r.harness === 'opencode').method, 'native-config');
    assert.equal(preview.results.find((r) => r.harness === 'opencode-gui').method, 'native-theme-plugin');
    assert.equal(preview.results.find((r) => r.harness === 'opencode-gui').dryRun, true);
    assert.equal(preview.results.find((r) => r.harness === 'claude-desktop').method, 'patched-config');
    assert.equal(preview.results.find((r) => r.harness === 'claude-desktop').dryRun, true);
    assert.ok(preview.claudeDesktopCss.includes('--cds-role-accent-fill: #D97756'));
    assert.equal(preview.layout.contentMaxWidth, 110);
    assert.equal(fs.existsSync(codexHome), false, 'preview must not create Codex files');
    assert.equal(fs.existsSync(opencodeDir), false, 'preview must not create OpenCode files');
    assert.equal(fs.existsSync(stateDir), false, 'preview must not write state');
    assert.equal(fs.existsSync(path.join(patchedDir, 'resources', 'claude-desktop-patch.json')), false, 'preview must not write the patched Claude config');
    assert.equal(fs.existsSync(path.join(patchedDir, 'resources', 'claude-desktop-patch.js')), false, 'preview must not copy the Claude runtime');

    const explain = runThemer(stateDir, { action: 'explain', input: {} });
    assert.equal(explain.ok, true);
    assert.equal(explain.harnesses.codex.method, 'native-config');
    assert.equal(explain.harnesses.opencode.method, 'native-config');
    assert.ok(explain.harnesses['claude-desktop'].method.includes('style-injection'));
    assert.ok(explain.harnesses.codex.native.includes('contentMaxWidth'));
    assert.ok(explain.harnesses.codex.native.includes('animations'));
    assert.equal(explain.harnesses['codex-gui'].method, 'native-config');
    assert.equal(explain.harnesses['opencode-gui'].method, 'native-theme-plugin');
    assert.ok(explain.harnesses['codex-gui'].native.includes('sansFontSize'));
    assert.ok(explain.layoutFields.contrast);
    assert.ok(explain.layoutFields.contentMaxWidth);
    assert.ok(explain.examples.length >= 4);
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

test('themer applies all five harnesses (native Codex/OpenCode TUI + GUI, patched Claude) and resets', () => {
  const temp = tempDir('exo-themer-all-');
  const stateDir = path.join(temp, 'state');
  const codexHome = path.join(temp, 'codex');
  const opencodeDir = path.join(temp, 'opencode');
  const patchedDir = path.join(temp, 'patched');
  fs.mkdirSync(codexHome, { recursive: true });
  fs.mkdirSync(opencodeDir, { recursive: true });
  fs.mkdirSync(path.join(patchedDir, 'resources'), { recursive: true });
  const codexConfig = path.join(codexHome, 'config.toml');
  const opencodeCli = path.join(opencodeDir, 'cli.json');
  const patchConfig = path.join(patchedDir, 'resources', 'claude-desktop-patch.json');
  const codexOriginal = [
    'model = "gpt-5"',
    '',
    '[tui]',
    'theme = "old"',
    '',
    '[desktop]',
    'followUpQueueMode = "queue"',
    '',
    '[desktop.appearanceDarkChromeTheme]',
    'accent = "#afafaf"',
    'surface = "#000000"',
    ''
  ].join('\n');
  fs.writeFileSync(codexConfig, codexOriginal);
  fs.writeFileSync(opencodeCli, `${JSON.stringify({ $schema: 'https://opencode.ai/v2/cli.json', theme: 'tokyonight', session: { verbosity: 'high' } }, null, 2)}\n`);
  fs.writeFileSync(patchConfig, JSON.stringify({ cli: { usePath: true }, theme: { enabled: true, foreground: '#DFDFDF', background: '#000000', borderRadius: '2px' } }));
  const options = { codex: { home: codexHome }, opencode: { configDir: opencodeDir }, 'claude-desktop': { target: 'patched', instanceDir: patchedDir } };
  try {
    const applied = runThemer(stateDir, {
      action: 'apply',
      input: {
        harness: 'all',
        theme: { foreground: '#E7EDF7', background: '#0C1320', sidebarBackground: '#101A2A', accent: '#D97756', borderColor: '#334155', borderThickness: 2, cornerRadius: 12 },
        layout: { contentMaxWidth: 110, sidebarWidthPercent: 34, promptMaxHeight: 12, promptMaxWidth: 96, animations: true, effects: { starfield: false }, diffStyle: 'stacked', scrollSpeed: 1.25, mouse: false, opaqueWindows: false, sansFontSize: 14, codeFontSize: 13, contrast: 58, diffMarkerStyle: 'symbols', useFontSmoothing: false, usePointerCursors: true },
        harnessOptions: options
      }
    });
    assert.equal(applied.ok, true, JSON.stringify(applied.results.map((r) => r.message)));
    assert.deepEqual(applied.results.map((r) => `${r.harness}:${r.method}`), ['codex:native-config', 'codex-gui:native-config', 'opencode:native-config', 'opencode-gui:native-theme-plugin', 'claude-desktop:patched-config']);

    const codexText = fs.readFileSync(codexConfig, 'utf8');
    assert.ok(codexText.includes('theme = "exo-switch"'));
    assert.ok(codexText.includes('max_conversation_width = 110'));
    assert.ok(codexText.includes('sidebar_width_percent = 34'));
    assert.ok(codexText.includes('effects.starfield = false'));
    assert.ok(fs.existsSync(path.join(codexHome, 'themes', 'exo-switch.tmTheme')));
    assert.ok(codexText.includes('appearanceTheme = "dark"'));
    assert.ok(codexText.includes('sansFontSize = 14'));
    assert.ok(codexText.includes('opaqueWindows = false'));
    assert.ok(codexText.includes('surface = "#0c1320"'));
    assert.ok(codexText.includes('reduced-motion-preference = "off"'));
    assert.ok(codexText.includes('[desktop.appearanceDarkChromeTheme.semanticColors]'));

    const cli = JSON.parse(fs.readFileSync(opencodeCli, 'utf8'));
    assert.equal(cli.theme, 'exo-switch');
    assert.equal(cli.prompt.max_height, 12);
    assert.equal(cli.prompt.max_width, 96);
    assert.equal(cli.diff_style, 'stacked');
    assert.equal(cli.scroll_speed, 1.25);
    assert.equal(cli.session.verbosity, 'high');
    assert.equal(JSON.parse(fs.readFileSync(path.join(opencodeDir, 'themes', 'exo-switch.json'), 'utf8')).$schema, 'https://opencode.ai/theme.json');
    assert.ok(fs.existsSync(path.join(opencodeDir, 'plugins', 'exo-switch-theme', 'plugin.toml')));
    const guiInit = fs.readFileSync(path.join(opencodeDir, 'plugins', 'exo-switch-theme', 'init.js'), 'utf8');
    assert.ok(guiInit.includes('AddTheme'));
    assert.ok(guiInit.includes('exo-switch-theme:exo-switch'));

    const patched = JSON.parse(fs.readFileSync(patchConfig, 'utf8'));
    assert.equal(patched.theme.sidebarBackground, '#101A2A');
    assert.equal(patched.theme.borderThickness, '2px');
    assert.equal(patched.theme.cornerRadius, '12px');
    assert.equal(patched.theme.borderRadius, '12px');
    assert.equal(patched.cli.usePath, true);
    assert.ok(fs.existsSync(path.join(patchedDir, 'resources', 'claude-desktop-patch.js')));
    assert.ok(fs.existsSync(path.join(patchedDir, 'resources', 'claude-desktop-theme.cjs')));

    const status = runThemer(stateDir, { action: 'status', input: { harness: 'all', harnessOptions: options } });
    assert.equal(status.harnesses.codex.managedTheme, true);
    assert.equal(status.harnesses.opencode.managedTheme, true);
    assert.equal(status.harnesses['codex-gui'].appearanceTheme, 'dark');
    assert.equal(status.harnesses['opencode-gui'].installed, true);
    assert.equal(status.harnesses['claude-desktop'].patched.themeEnabled, true);

    const reset = runThemer(stateDir, { action: 'reset', input: { harness: 'all', harnessOptions: options } });
    assert.equal(reset.ok, true);
    assert.equal(fs.readFileSync(codexConfig, 'utf8'), codexOriginal);
    assert.equal(JSON.parse(fs.readFileSync(opencodeCli, 'utf8')).theme, 'tokyonight');
    assert.equal(JSON.parse(fs.readFileSync(patchConfig, 'utf8')).theme.enabled, false);
    assert.equal(fs.existsSync(path.join(codexHome, 'themes', 'exo-switch.tmTheme')), false);
    assert.equal(fs.existsSync(path.join(opencodeDir, 'themes', 'exo-switch.json')), false);
    assert.equal(fs.existsSync(path.join(opencodeDir, 'plugins', 'exo-switch-theme')), false);
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }
});
