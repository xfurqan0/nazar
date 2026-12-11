// N-WP28's acceptance: what is remembered, and what ends.
//
// It starts a debug `nazar-desktop.exe` with a throwaway `NAZAR_HOME`, empty Claude Code,
// Codex and Hermes homes, and a PATH with no `claude`, `codex` or `hermes` on it, so nothing
// real is ever started. Both pages are driven over WebView2's DevTools port: every terminal
// comes from the grid's New button, a border is dragged with DevTools pointer events into the
// panes page, the question is answered with its own buttons or Escape sent the same way, and
// what a person would type into a terminal is written through the page's own `pane_write`.
// No input reaches any window from outside its page, and no terminal is sent Ctrl+C.
//
// **The window is shown** for the starts that bring an arrangement back: that is the point —
// a restore happens only when the grid is on screen. A start in the tray stays hidden. A
// quit is asked with a second launch of the debug build carrying `--quit`, which a debug
// build answers exactly as the tray's Quit; the tray's menu itself needs a person.
//
// **Stand-ins, never the real agents.**
//   - the agent switch: a debug build reads NAZAR_PANES_AGENT_COMMAND; here it is a `.cmd`
//     that writes RAN to a log, so anything that started it is counted;
//   - a running agent: a `node` one-liner typed into a pane writes its pid and waits; a
//     session file for that pid in the throwaway CLAUDE_CONFIG_DIR, in the pinned format with
//     made-up values, makes it a card, and the card links to the pane (N-WP27).
//
//   1. an arrangement — a tab of three panes with a dragged border, All with two, two more
//      tabs of one each, four folders, one with a space and a non-ASCII letter — is written to
//      desktop.json, and not while the border is still held;
//   2. a quit with no agent asks nothing and exits; a restart, its window shown, with the agent
//      switch on, brings back All's two panes and nothing else; each other tab comes back
//      when it is shown, with the same tree and ratios, each shell in its folder; a folder
//      that has gone opens at home and says so; no stand-in agent ran and no shell's command
//      line names an agent, while a New terminal does start the stand-in;
//   3. closing a pane with no agent asks nothing; closing one with a linked stand-in asks and
//      names it — Escape keeps it, End ends it; a quit with one asks and names it — kept, the
//      application runs on; ended, it exits and leaves no process behind; the arrangement
//      survives the quit;
//   4. a start in the tray and a start in the canvas view open no shell, until the window is
//      shown or the view shows the grid;
//   5. a corrupted and an oversized arrangement in desktop.json: the start is unbroken, the
//      other settings kept, nothing restored, and the next write drops them.
//
//   npm run build
//   node scripts/build-desktop.mjs --stage --skip-npm-build
//   $env:TAURI_CONFIG = '{"identifier":"io.github.xfurqan0.nazar.dev","productName":"nazar-desktop-dev"}'
//   cargo build -p nazar-desktop --target-dir target-alt
//   node scripts/panes-restore-acceptance.mjs --exe target-alt/debug/nazar-desktop.exe
//
// With `--release`, what a release build can be asked without a hook: an arrangement written,
// a restart that brings it back as plain shells, counted in the process table, with the
// `claude` switch on and no shell's command line naming it.
//
// Prints one JSON document and exits non-zero when any check failed.

import { execFileSync } from 'node:child_process';
import { randomBytes, randomUUID } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';

import {
  call,
  endOwn,
  evaluate,
  exists,
  isCanvas,
  isPanes,
  launch as start,
  processes,
  sleep,
  switchShown,
  waitForPage,
} from './panes-driver.mjs';

const args = process.argv.slice(2);
const option = (name) => {
  const at = args.indexOf(name);
  return at === -1 ? undefined : args[at + 1];
};
const exe = path.resolve(option('--exe') ?? 'target-alt/debug/nazar-desktop.exe');
const releaseMode = args.includes('--release');

if (process.platform !== 'win32') {
  console.error('panes-restore-acceptance: the panes module is Windows-only until N-WP29');
  process.exit(2);
}
if (!existsSync(exe)) {
  console.error(`panes-restore-acceptance: no build at ${exe}`);
  process.exit(2);
}

const scratch = mkdtempSync(path.join(os.tmpdir(), 'nazar-panes-restore-'));
const homeDir = os.homedir();
const tag = `.nazar-panes-restore-${randomBytes(4).toString('hex')}`;
const underHome = path.join(homeDir, tag);
const folders = { proj: path.join(underHome, 'proj ü x'), other: path.join(underHome, 'other'), gone: path.join(underHome, 'gone') };
const results = { exe: path.basename(exe), mode: releaseMode ? 'release' : 'debug', checks: [] };
let failed = 0;
const started = [];
/** Every process this script started, by pid, ended at the end whatever happened. */
const own = new Set();

function check(name, ok, detail) {
  results.checks.push({ name, ok: Boolean(ok), ...(detail === undefined ? {} : { detail }) });
  if (!ok) failed += 1;
}

/* ---- the fixture homes, a PATH with no real agent, and the stand-ins ------- */

const fixture = {};
function fixtureEnv() {
  const env = {};
  for (const [name, dir] of [
    ['CLAUDE_CONFIG_DIR', 'claude'],
    ['CODEX_HOME', 'codex'],
    ['HERMES_HOME', 'hermes'],
  ]) {
    const at = path.join(scratch, 'fixture', dir);
    mkdirSync(at, { recursive: true });
    env[name] = at;
    fixture[dir] = at;
  }
  mkdirSync(path.join(fixture.claude, 'sessions'), { recursive: true });
  const key = Object.keys(process.env).find((k) => k.toLowerCase() === 'path') ?? 'Path';
  const agents = ['claude.exe', 'claude.cmd', 'claude.ps1', 'codex.exe', 'codex.cmd', 'codex.ps1', 'hermes.exe', 'hermes.cmd'];
  env[key] = (process.env[key] ?? '')
    .split(';')
    .filter((dir) => dir.trim() !== '' && !agents.some((name) => existsSync(path.join(dir, name))))
    .join(';');
  return env;
}

/** The agent switch's stand-in: leaves a mark in a log and exits. */
const switchStandIn = path.join(scratch, 'agent-stand-in.cmd');
const switchLog = path.join(scratch, 'agent-stand-in.log');
writeFileSync(switchStandIn, ['@echo off', `echo RAN>> "${switchLog}"`, 'echo STANDIN-AGENT', ''].join('\r\n'));
const ranCount = () => {
  try {
    return readFileSync(switchLog, 'utf8').split(/\r?\n/u).filter((line) => line.trim() === 'RAN').length;
  } catch {
    return 0;
  }
};

/** A running agent's stand-in: says its pid in a file, then waits. */
const nodeStandIn = path.join(scratch, 'stand-in.js');
writeFileSync(nodeStandIn, ["require('node:fs').writeFileSync(process.argv[2], String(process.pid));", 'setInterval(() => {}, 1 << 30);', ''].join('\n'));

function writeSession(pid, { id, cwd, startedAt }) {
  const now = Date.now();
  const doc = { pid, sessionId: id, cwd, startedAt, version: '2.1.263', kind: 'interactive', entrypoint: 'cli', status: 'idle', updatedAt: now, statusUpdatedAt: now };
  writeFileSync(path.join(fixture.claude, 'sessions', `${pid}.json`), JSON.stringify(doc, null, 2));
}

/* ---- the build and its pages --------------------------------------------- */

const homeOf = (name) => path.join(scratch, `home-${name}`);
const desktopJson = (home) => {
  try {
    return JSON.parse(readFileSync(path.join(homeOf(home), 'desktop.json'), 'utf8'));
  } catch {
    return null;
  }
};
const desktopText = (home) => {
  try {
    return readFileSync(path.join(homeOf(home), 'desktop.json'), 'utf8');
  } catch {
    return '';
  }
};
function seed(home, doc) {
  mkdirSync(homeOf(home), { recursive: true });
  writeFileSync(path.join(homeOf(home), 'desktop.json'), JSON.stringify(doc, null, 2));
}
function settings(home, change) {
  const doc = desktopJson(home) ?? { schemaVersion: 1 };
  change(doc);
  seed(home, doc);
}

async function launch(name, { hidden = false, home = name, env = {} } = {}) {
  const app = await start(exe, scratch, name, [], { env: { ...fixtureEnv(), ...env }, hidden, home });
  started.push(app);
  return app;
}

async function run(app, page, expression, awaitPromise = false) {
  return evaluate(app.cdp, page.session, expression, { awaitPromise });
}

async function until(test, ms = 20000, every = 100) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    try {
      const value = await test();
      if (value) return value;
    } catch {}
    await sleep(every);
  }
  return null;
}

const waitForLive = (app, canvas) => until(async () => (await run(app, canvas, `document.getElementById('conn')?.dataset.status`)) === 'live', 40000);
const panesReady = (app, panes) => until(() => run(app, panes, `document.getElementById('status')?.dataset.ready === 'true'`), 30000);
const snap = (app, panes) => run(app, panes, 'window.__nazarPanes.snapshot()');
const click = (app, page, selector) =>
  run(app, page, `(() => { const e = document.querySelector(${JSON.stringify(selector)}); if (!e) return false; e.click(); return true; })()`);
const lines = (app, panes, key, count = 40) => run(app, panes, `window.__nazarPanes.text(${JSON.stringify(key)}, ${count})`);
const write = (app, panes, id, text) => call(app, panes, 'pane_write', { id, data: text });

async function pages(app) {
  const canvas = await waitForPage(app, isCanvas);
  if (canvas === null) return {};
  await waitForLive(app, canvas);
  const panes = await waitForPage(app, isPanes, 30000);
  if (panes !== null) await panesReady(app, panes);
  return { canvas, panes };
}

/** The canvas's tabs, as the canvas stores them, with roots in their redacted form. */
const TABS = {
  v: 2,
  tabs: [
    { id: 't1', name: 'proj', kind: 'project', root: `~\\${tag}\\proj ü x` },
    { id: 't2', name: 'other', kind: 'project', root: `~\\${tag}\\other` },
    { id: 't3', name: 'gone', kind: 'project', root: `~\\${tag}\\gone` },
  ],
  assign: {},
  active: 'all',
  autoProjects: false,
};

async function seedTabs(app, canvas) {
  const has = await run(app, canvas, `localStorage.getItem('nazar.tabs.v1')`);
  if (has === JSON.stringify(TABS)) return canvas;
  await run(app, canvas, `localStorage.setItem('nazar.tabs.v1', ${JSON.stringify(JSON.stringify(TABS))}); location.reload(); true`);
  await sleep(1500);
  const again = await waitForPage(app, isCanvas);
  await waitForLive(app, again);
  return again;
}

/** The shells under the build: the terminals' processes, with their command lines. */
function shells(app, all = processes()) {
  return all.filter((p) => p.ppid === app.pid && /^(pwsh|powershell|cmd)\.exe$/iu.test(p.name));
}
const agentsUnder = (app, all = processes()) => {
  const byParent = new Map();
  for (const p of all) byParent.set(p.ppid, [...(byParent.get(p.ppid) ?? []), p]);
  const found = [];
  const frontier = [app.pid];
  while (frontier.length > 0) {
    for (const child of byParent.get(frontier.pop()) ?? []) {
      if (/^(claude|codex)(\.exe)?$/iu.test(child.name) || /agent-stand-in/iu.test(child.cmd ?? '')) found.push(child);
      frontier.push(child.pid);
    }
  }
  return found;
};

async function prompt(app, panes, key) {
  return until(async () => (await lines(app, panes, key, 30)).some((line) => /^PS [A-Z]:\\/u.test(line)), 30000);
}

async function ask(app, panes, key, id, line, pattern, ms = 20000) {
  await write(app, panes, id, `${line}\r`);
  return until(async () => {
    for (const one of await lines(app, panes, key)) {
      const found = new RegExp(pattern, 'u').exec(one);
      if (found) return found;
    }
    return null;
  }, ms);
}

/** Where a pane's shell is, as the shell itself says. */
async function cwdOf(app, panes, key, id) {
  await prompt(app, panes, key);
  return (await ask(app, panes, key, id, 'Write-Output ("CW" + "D=" + (Get-Location).Path)', 'CWD=([A-Za-z]:\\\\.*)$'))?.[1]?.trim() ?? null;
}

async function newTerminal(app, panes) {
  const before = new Set((await snap(app, panes)).terminals.map((t) => t.key));
  await click(app, panes, '#new');
  const s = await until(async () => {
    const now = await snap(app, panes);
    const made = now.terminals.find((t) => !before.has(t.key));
    return made && made.id !== null ? now : null;
  }, 20000);
  if (s === null) throw new Error('the New button opened no terminal');
  return s.terminals.find((t) => !before.has(t.key));
}

async function showTab(app, panes, id) {
  await click(app, panes, `#tabs [data-tab="${id}"]`);
  return until(async () => ((await snap(app, panes)).shownTab === id ? true : null), 10000, 50);
}

/** The leaves of a stored tree, depth first, and its shape with the leaves blanked. */
function leaves(node, out = []) {
  if (node?.kind === 'leaf') out.push(node.folder ?? node.id);
  else for (const child of node?.children ?? []) leaves(child, out);
  return out;
}
function shape(node) {
  if (node?.kind === 'leaf') return 'L';
  return { dir: node?.dir, ratios: (node?.ratios ?? []).map((r) => Math.round(r * 1e9) / 1e9), children: (node?.children ?? []).map(shape) };
}

/**
 * A second launch, which the single-instance guard hands to the running copy and ends. Its
 * own home is a throwaway one too, should it ever get further than the guard.
 */
function secondLaunch(extra) {
  mkdirSync(homeOf('second'), { recursive: true });
  try {
    execFileSync(exe, extra, { stdio: 'ignore', windowsHide: true, timeout: 30000, env: { ...process.env, ...fixtureEnv(), NAZAR_HOME: homeOf('second') } });
  } catch {}
}
/** `--quit`: the running debug copy asks, or quits, as the tray's Quit does. */
const askToQuit = () => secondLaunch(['--quit']);

async function escape(app, panes) {
  for (const type of ['rawKeyDown', 'keyUp']) {
    await app.cdp.send('Input.dispatchKeyEvent', { type, key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27, nativeVirtualKeyCode: 27 }, panes.session);
  }
}

/** A border of the grid on screen, dragged with DevTools pointer events into the page. */
async function dragBorder(app, panes, by, midway) {
  const s = await snap(app, panes);
  const grip = s.grips.find((g) => g.kind === 'edge');
  if (grip === undefined) return null;
  const vertical = grip.hit.h > grip.hit.w;
  const from = { x: s.gridOnPage.x + grip.hit.x + grip.hit.w / 2, y: s.gridOnPage.y + grip.hit.y + grip.hit.h / 2 };
  const to = vertical ? { x: from.x + by, y: from.y } : { x: from.x, y: from.y + by };
  const mouse = (type, at, held) =>
    app.cdp.send('Input.dispatchMouseEvent', { type, x: at.x, y: at.y, button: type === 'mouseMoved' && !held ? 'none' : 'left', buttons: held || type === 'mousePressed' ? 1 : 0, clickCount: type === 'mouseMoved' ? 0 : 1, pointerType: 'mouse' }, panes.session);
  await mouse('mouseMoved', from, false);
  await mouse('mousePressed', from, false);
  for (let step = 1; step <= 12; step += 1) {
    await mouse('mouseMoved', { x: from.x + (to.x - from.x) * (step / 12), y: from.y + (to.y - from.y) * (step / 12) }, true);
    await sleep(16);
  }
  const seen = await midway();
  await mouse('mouseReleased', to, false);
  return seen;
}

async function waitExit(app, ms = 15000) {
  return until(() => (!exists(app.pid) ? true : null), ms, 100);
}

/* ---- the run ------------------------------------------------------------- */

const HOME = 'kept';

async function arrange() {
  seed(HOME, { schemaVersion: 1, panes: { enabled: true, agent: 'none', view: 'grid' } });
  const app = await launch('arrange', { home: HOME });
  let { canvas, panes } = await pages(app);
  check('1: the canvas and the panes page load', canvas && panes);
  if (!canvas || !panes) return false;
  canvas = await seedTabs(app, canvas);
  await until(async () => ((await snap(app, panes)).tabs.length === 4 ? true : null), 10000);
  const first = await snap(app, panes);
  results.arrange = { shown: first.shown, asked: first.restoreAsked };
  check('1: a fresh start, its window shown: the grid is on screen, nothing to bring back, no shell', first.shown === true && first.restoredTerminals === 0 && shells(app).length === 0, results.arrange);

  // t1: three panes, then a border dragged — and nothing written while it is held.
  await showTab(app, panes, 't1');
  for (let n = 0; n < 3; n += 1) await newTerminal(app, panes);
  await until(async () => ((desktopJson(HOME)?.panesArrangement?.tabs?.t1 && leaves(desktopJson(HOME).panesArrangement.tabs.t1.tree).length === 3) ? true : null), 10000);
  await sleep(600);
  const beforeDrag = desktopText(HOME);
  const midway = await dragBorder(app, panes, 90, async () => {
    await sleep(800);
    return { unchanged: desktopText(HOME) === beforeDrag, dragging: (await snap(app, panes)).dragging };
  });
  const afterDrag = await until(async () => (desktopJson(HOME)?.panesArrangement?.tabs?.t1?.manual === true ? desktopJson(HOME) : null), 10000);
  results.arrange.drag = { midway, manual: afterDrag?.panesArrangement?.tabs?.t1?.manual };
  check('1: a border held mid-drag writes nothing; let go, the tab is written as set by hand', midway?.dragging === true && midway.unchanged === true && afterDrag !== null, results.arrange.drag);

  // All: two; t2 and t3: one each.
  await showTab(app, panes, 'all');
  for (let n = 0; n < 2; n += 1) await newTerminal(app, panes);
  mkdirSync(folders.gone, { recursive: true });
  await showTab(app, panes, 't2');
  await newTerminal(app, panes);
  await showTab(app, panes, 't3');
  await newTerminal(app, panes);
  await showTab(app, panes, 'all');
  const written = await until(async () => {
    const tabs = desktopJson(HOME)?.panesArrangement?.tabs;
    return tabs && ['all', 't1', 't2', 't3'].every((t) => tabs[t]) && leaves(tabs.all.tree).length === 2 ? tabs : null;
  }, 15000);
  const t1 = written?.t1;
  results.arrange.written = written === null ? null : Object.fromEntries(Object.entries(written).map(([id, tab]) => [id, { manual: tab.manual, leaves: leaves(tab.tree).length, shape: shape(tab.tree) }]));
  const folderOk =
    written !== null &&
    leaves(written.t1.tree).every((f) => f === folders.proj) &&
    leaves(written.all.tree).every((f) => f === homeDir) &&
    leaves(written.t2.tree).every((f) => f === folders.other) &&
    leaves(written.t3.tree).every((f) => f === folders.gone);
  check('1: the arrangement is written per tab — 3, 2, 1 and 1 panes, each in its folder, t1 with its dragged ratios', folderOk && t1.manual === true && leaves(t1.tree).length === 3 && JSON.stringify(shape(t1.tree)).includes('ratios'), results.arrange.written);
  const text = desktopText(HOME);
  check('1: desktop.json holds folders and the tree, nothing a terminal printed or ran', !/STANDIN|PS [A-Z]:|Write-Output|pwsh|claude|codex/iu.test(JSON.stringify(desktopJson(HOME)?.panesArrangement ?? {})), text.length);
  results.arrange.t1 = t1;

  // A quit with no agent: nothing to ask, the build exits.
  const recorded = shells(app);
  const q0 = Date.now();
  askToQuit();
  const exited = await waitExit(app);
  await sleep(800);
  const left = recorded.filter((p) => exists(p.pid));
  results.arrange.quit = { ms: exited ? Date.now() - q0 : null, shells: recorded.length, left: left.length };
  check('2: a quit with no agent asks nothing and exits, and no shell is left', exited !== null && recorded.length === 7 && left.length === 0, results.arrange.quit);
  check('2: the quit left the arrangement as it was', JSON.stringify(desktopJson(HOME)?.panesArrangement?.tabs) === JSON.stringify(written), null);
  return true;
}

async function restore() {
  rmSync(folders.gone, { recursive: true, force: true });
  settings(HOME, (doc) => {
    doc.panes.agent = 'claude';
  });
  const stored = desktopJson(HOME)?.panesArrangement?.tabs;
  const app = await launch('restore', { home: HOME, env: { NAZAR_PANES_AGENT_COMMAND: switchStandIn } });
  let { canvas, panes } = await pages(app);
  check('2: the restart loads both pages', canvas && panes);
  if (!canvas || !panes) return null;
  canvas = await seedTabs(app, canvas);
  const ranBefore = ranCount();
  const allBack = await until(async () => {
    const s = await snap(app, panes);
    return s.restoredTerminals >= 2 && s.terminals.every((t) => t.id !== null) ? s : null;
  }, 20000);
  await sleep(1500);
  const s = await snap(app, panes);
  const procs = processes();
  results.restore = { asked: s.restoreAsked, restored: s.restoredTerminals, shells: shells(app, procs).length, agents: agentsUnder(app, procs).map((p) => p.name), ran: ranCount() - ranBefore };
  check('2: the restart, window shown, brings All back — two plain shells — and no other tab yet', allBack !== null && s.restoredTerminals === 2 && shells(app, procs).length === 2 && JSON.stringify(s.restoreAsked) === '["all"]', results.restore);
  check('2: with the claude switch on, no stand-in agent ran and no agent process exists', results.restore.ran === 0 && results.restore.agents.length === 0, results.restore);
  check('2: no restored shell’s command line names an agent', shells(app, procs).every((p) => !/claude|codex|stand-in/iu.test(p.cmd ?? '')), shells(app, procs).map((p) => p.cmd));
  const allPanes = s.terminals.filter((t) => t.tab === 'all');
  const allCwds = [];
  for (const t of allPanes) allCwds.push(await cwdOf(app, panes, t.key, t.id));
  results.restore.allCwds = allCwds.map((c) => (c === homeDir ? 'home' : c));
  check('2: All’s shells are in the home folder', allCwds.length === 2 && allCwds.every((c) => c === homeDir), results.restore.allCwds);

  // t1: the same tree, the same ratios, each shell in "proj ü x".
  await showTab(app, panes, 't1');
  const t1 = await until(async () => {
    const now = await snap(app, panes);
    return now.restoredTerminals >= 5 && now.terminals.filter((t) => t.tab === 't1').every((t) => t.id !== null) ? now : null;
  }, 20000);
  const t1Panes = t1?.terminals.filter((t) => t.tab === 't1') ?? [];
  const t1Cwds = [];
  for (const t of t1Panes) t1Cwds.push(await cwdOf(app, panes, t.key, t.id));
  results.restore.t1 = { manual: t1?.manual, shape: shape(t1?.tree), storedShape: shape(stored?.t1?.tree), cwds: t1Cwds.map((c) => (c === folders.proj ? 'proj ü x' : c)) };
  check('2: t1 comes back when shown: the same tree and ratios, set by hand', t1 !== null && t1.manual === true && JSON.stringify(shape(t1.tree)) === JSON.stringify(shape(stored?.t1?.tree)), results.restore.t1);
  check('2: each of t1’s shells is in its folder — a space and a non-ASCII letter in its name', t1Cwds.length === 3 && t1Cwds.every((c) => c === folders.proj), results.restore.t1.cwds);
  check('2: t2 and t3 are still not back', !(await snap(app, panes)).restoreAsked.includes('t2') && shells(app).length === 5, (await snap(app, panes)).restoreAsked);

  // t3's folder has gone: home, and it says so.
  await showTab(app, panes, 't3');
  const t3 = await until(async () => {
    const now = await snap(app, panes);
    const one = now.terminals.find((t) => t.tab === 't3');
    return one && one.id !== null ? one : null;
  }, 20000);
  const t3Cwd = t3 ? await cwdOf(app, panes, t3.key, t3.id) : null;
  results.restore.t3 = { fellBack: t3?.fellBack, cwd: t3Cwd === homeDir ? 'home' : t3Cwd };
  check('2: a pane whose folder has gone opens at home and says it fell back', t3?.fellBack === true && t3Cwd === homeDir, results.restore.t3);

  await showTab(app, panes, 't2');
  const t2 = await until(async () => {
    const now = await snap(app, panes);
    const one = now.terminals.find((t) => t.tab === 't2');
    return one && one.id !== null ? one : null;
  }, 20000);
  const t2Cwd = t2 ? await cwdOf(app, panes, t2.key, t2.id) : null;
  const procs2 = processes();
  results.restore.t2 = { cwd: t2Cwd === folders.other ? 'other' : t2Cwd, shells: shells(app, procs2).length, agents: agentsUnder(app, procs2).map((p) => `${p.name} ${p.cmd ?? ''}`).length, agentNames: agentsUnder(app, procs2).map((p) => p.name), ran: ranCount() - ranBefore };
  check('2: t2 comes back when shown, in its folder; seven plain shells in all, no agent', t2Cwd === folders.other && results.restore.t2.shells === 7 && results.restore.t2.agents === 0 && results.restore.t2.ran === 0, results.restore.t2);

  // The control: the switch really is on — a New terminal starts the stand-in.
  await showTab(app, panes, 'all');
  const fresh = await newTerminal(app, panes);
  const ranOnNew = await until(() => (ranCount() - ranBefore === 1 ? true : null), 15000);
  check('2: the switch is on: a New terminal does start the stand-in agent', ranOnNew !== null, { ran: ranCount() - ranBefore });
  return { app, canvas, panes, fresh };
}

async function ending({ app, canvas, panes, fresh }) {
  // An agent-less pane closes with no question.
  const plain = (await snap(app, panes)).terminals.find((t) => t.tab === 'all' && t.key !== fresh.key);
  const plainShell = shells(app).length;
  await click(app, panes, `.pane[data-key="${plain.key}"] .pane__close`);
  const gone = await until(async () => {
    const s = await snap(app, panes);
    return !s.terminals.some((t) => t.key === plain.key) ? s : null;
  }, 10000, 50);
  results.ending = { plain: { asked: gone?.asking ?? null, shellsBefore: plainShell, shellsAfter: shells(app).length } };
  check('3: closing a pane with no agent asks nothing and closes it', gone !== null && gone.asking === null && results.ending.plain.shellsAfter === plainShell - 1, results.ending.plain);

  // A pane with a linked stand-in: asked and named; Escape keeps it, End ends it.
  await prompt(app, panes, fresh.key);
  const pidFile = path.join(scratch, 'pid-close.txt');
  await write(app, panes, fresh.id, `& node '${nodeStandIn}' '${pidFile}'\r`);
  const pid = await until(() => {
    try {
      const n = Number(readFileSync(pidFile, 'utf8').trim());
      return n > 0 ? n : null;
    } catch {
      return null;
    }
  }, 20000);
  if (pid) own.add(pid);
  const session = randomUUID();
  writeSession(pid, { id: session, cwd: path.join(scratch, 'closing card'), startedAt: Date.now() });
  const linked = await until(async () => {
    const t = (await snap(app, panes)).terminals.find((x) => x.key === fresh.key);
    return /closing card/u.test(t?.session ?? '') ? t.session : null;
  }, 20000, 100);
  check('3: a stand-in typed into a pane, under a session file, links to it', linked !== null, linked);
  await click(app, panes, `.pane[data-key="${fresh.key}"] .pane__close`);
  const asked = await until(async () => (await snap(app, panes)).asking, 10000, 50);
  const focus = await run(app, panes, `document.activeElement?.id ?? null`);
  results.ending.close = { asked, focus };
  check('3: closing it asks first and names the agent — Claude Code and the card’s name — with the keyboard on keep', asked?.kind === 'close' && asked.agents.length === 1 && /Claude Code/u.test(asked.agents[0]) && /closing card/u.test(asked.agents[0]) && focus === 'ask-keep', results.ending.close);
  await escape(app, panes);
  const kept = await until(async () => ((await snap(app, panes)).asking === null ? true : null), 5000, 50);
  await sleep(500);
  const still = (await snap(app, panes)).terminals.some((t) => t.key === fresh.key);
  results.ending.close.escape = { dismissed: kept, paneKept: still, agentAlive: exists(pid) };
  check('3: Escape keeps it: the pane and its agent run on', kept !== null && still && exists(pid), results.ending.close.escape);
  await click(app, panes, `.pane[data-key="${fresh.key}"] .pane__close`);
  await until(async () => (await snap(app, panes)).asking, 10000, 50);
  await click(app, panes, '#ask-end');
  const ended = await until(async () => (!(await snap(app, panes)).terminals.some((t) => t.key === fresh.key) && !exists(pid) ? true : null), 10000, 50);
  results.ending.close.end = { ended, agentAlive: exists(pid) };
  check('3: End closes it and ends the agent', ended !== null, results.ending.close.end);

  // A quit with a linked stand-in: asked and named; kept, the build runs on; ended, it exits.
  const quitPane = await newTerminal(app, panes);
  await until(() => (ranCount() >= 2 ? true : null), 10000);
  await prompt(app, panes, quitPane.key);
  const pidFile2 = path.join(scratch, 'pid-quit.txt');
  await write(app, panes, quitPane.id, `& node '${nodeStandIn}' '${pidFile2}'\r`);
  const pid2 = await until(() => {
    try {
      const n = Number(readFileSync(pidFile2, 'utf8').trim());
      return n > 0 ? n : null;
    } catch {
      return null;
    }
  }, 20000);
  if (pid2) own.add(pid2);
  writeSession(pid2, { id: randomUUID(), cwd: path.join(scratch, 'quitting card'), startedAt: Date.now() });
  await until(async () => (/quitting card/u.test((await snap(app, panes)).terminals.find((x) => x.key === quitPane.key)?.session ?? '') ? true : null), 20000, 100);
  const arrangementBefore = JSON.stringify(desktopJson(HOME)?.panesArrangement);
  askToQuit();
  const quitAsked = await until(async () => {
    const a = (await snap(app, panes)).asking;
    return a?.kind === 'quit' ? a : null;
  }, 15000, 50);
  results.ending.quit = { asked: quitAsked };
  check('3: a quit with an agent asks first and names it', quitAsked !== null && quitAsked.agents.some((line) => /Claude Code/u.test(line) && /quitting card/u.test(line)), results.ending.quit);
  await sleep(6500);
  check('3: a question on screen is not called off by time', (await snap(app, panes)).asking?.kind === 'quit' && exists(app.pid), null);
  await escape(app, panes);
  await sleep(1500);
  results.ending.quit.kept = { running: exists(app.pid), agentAlive: exists(pid2), asking: (await snap(app, panes)).asking };
  check('3: kept: the application runs on, and the agent with it', results.ending.quit.kept.running && results.ending.quit.kept.agentAlive && results.ending.quit.kept.asking === null, results.ending.quit.kept);
  const recorded = [...shells(app), ...processes().filter((p) => p.ppid === app.pid && /node/iu.test(p.name))];
  askToQuit();
  const again = await until(async () => {
    const a = (await snap(app, panes)).asking;
    return a?.kind === 'quit' ? a : null;
  }, 15000, 50);
  check('3: asked again on the next quit', again !== null && again.serial > quitAsked?.serial, { again });
  await click(app, panes, '#ask-end');
  const exited = await waitExit(app);
  await sleep(1500);
  const left = recorded.filter((p) => exists(p.pid));
  results.ending.quit.ended = { exited: exited !== null, recorded: recorded.length, left: left.map((p) => p.name), agentAlive: exists(pid2) };
  check('3: ended: the application exits, and no shell, agent or server of it is left', exited !== null && left.length === 0 && !exists(pid2), results.ending.quit.ended);
  check('3: the quit left the arrangement as it was last proposed', JSON.stringify(desktopJson(HOME)?.panesArrangement) === arrangementBefore, null);
  void canvas;
}

async function quietStarts() {
  // In the tray: no shell, until the window is shown.
  {
    const app = await launch('hidden', { home: HOME, hidden: true });
    const { panes } = await pages(app);
    await sleep(4000);
    const s = panes ? await snap(app, panes) : null;
    results.hidden = { shown: s?.shown, asked: s?.restoreAsked, shells: shells(app).length };
    check('4: a start in the tray opens no shell and brings nothing back', s !== null && s.shown === false && s.restoreAsked.length === 0 && results.hidden.shells === 0, results.hidden);
    secondLaunch([]);
    const back = await until(async () => ((await snap(app, panes)).restoredTerminals > 0 && shells(app).length > 0 ? true : null), 20000, 200);
    results.hidden.afterShown = { shells: shells(app).length };
    check('4: shown from the tray, the grid brings its tab back', back !== null, results.hidden.afterShown);
    askToQuit();
    await waitExit(app);
  }
  // The canvas view: no shell, until the view shows the grid.
  {
    settings(HOME, (doc) => {
      doc.panes.view = 'canvas';
    });
    const app = await launch('canvasview', { home: HOME });
    // The panes page behind the canvas waits for a frame it is not given while hidden, so
    // what is asked here is the shell and the process table, not the page.
    const canvas = await waitForPage(app, isCanvas);
    if (canvas !== null) await waitForLive(app, canvas);
    const panes = await waitForPage(app, isPanes, 30000);
    const counts = [];
    for (let n = 0; n < 8; n += 1) {
      counts.push(shells(app).length);
      await sleep(500);
    }
    const state = canvas ? await call(app, canvas, 'get_panes') : null;
    results.canvasView = { view: state?.value?.view, shellsOver4s: counts, stored: desktopJson(HOME)?.panes?.view };
    check('4: a start in the canvas view opens no shell', panes !== null && state?.value?.view === 'canvas' && counts.every((n) => n === 0), results.canvasView);
    await click(app, canvas, '#panes-view [data-view="grid"]');
    const back = await until(async () => (shells(app).length > 0 ? true : null), 20000, 200);
    check('4: the grid shown, its tab comes back', back !== null, { shells: shells(app).length });
    askToQuit();
    await waitExit(app);
  }
}

async function damaged() {
  for (const [name, arrangement] of [
    ['corrupt', { v: 1, tabs: { all: { manual: 'yes', tree: { kind: 'leaf', folder: 'not a folder' } }, t1: 'garbage', t2: { tree: { kind: 'split', dir: 'sideways', children: 7 } } } }],
    ['oversized', { v: 1, tabs: Object.fromEntries(Array.from({ length: 40 }, (_, n) => [`t${n}`, { manual: false, tree: { kind: 'leaf', folder: homeDir } }])) }],
  ]) {
    seed(name, { schemaVersion: 1, autostart: false, taskText: 'off', panes: { enabled: true, agent: 'none', view: 'grid' }, panesArrangement: arrangement });
    const app = await launch(name);
    const { canvas, panes } = await pages(app);
    await sleep(2500);
    const s = panes ? await snap(app, panes) : null;
    const state = canvas ? await call(app, canvas, 'get_panes') : null;
    const off = canvas ? await call(app, canvas, 'get_task_text_off') : null;
    results[name] = { live: canvas !== undefined, restored: s?.restoredTerminals, shells: shells(app).length, enabled: state?.value?.enabled, taskTextOff: off?.value };
    check(`5: a ${name} arrangement: the start is unbroken, the other settings kept, nothing brought back`, panes && s.restoredTerminals === 0 && results[name].shells === 0 && state?.value?.enabled === true && off?.value === true, results[name]);
    if (panes) {
      await newTerminal(app, panes);
      const rewritten = await until(() => {
        const tabs = desktopJson(name)?.panesArrangement?.tabs;
        return tabs && Object.keys(tabs).length === 1 && leaves(tabs.all?.tree).length === 1 ? tabs : null;
      }, 10000);
      check(`5: the next write drops the ${name} arrangement and keeps the new terminal alone`, rewritten !== null, desktopJson(name)?.panesArrangement);
    }
    askToQuit();
    await waitExit(app);
  }
}

/** `--only quit`: a quit with one linked stand-in, confirmed, and how long the exit takes. */
async function quitOnly() {
  seed('quit', { schemaVersion: 1, panes: { enabled: true, agent: 'none', view: 'grid' } });
  const app = await launch('quit');
  const { panes } = await pages(app);
  const pane = await newTerminal(app, panes);
  await prompt(app, panes, pane.key);
  const pidFile = path.join(scratch, 'pid-only.txt');
  await write(app, panes, pane.id, `& node '${nodeStandIn}' '${pidFile}'\r`);
  const pid = await until(() => {
    try {
      const n = Number(readFileSync(pidFile, 'utf8').trim());
      return n > 0 ? n : null;
    } catch {
      return null;
    }
  }, 20000);
  if (pid) own.add(pid);
  writeSession(pid, { id: randomUUID(), cwd: path.join(scratch, 'only card'), startedAt: Date.now() });
  await until(async () => (/only card/u.test((await snap(app, panes)).terminals[0]?.session ?? '') ? true : null), 20000, 100);
  askToQuit();
  const asked = await until(async () => (await snap(app, panes)).asking, 15000, 50);
  const t0 = Date.now();
  await click(app, panes, '#ask-end');
  const exited = await waitExit(app, 30000);
  results.quitOnly = { asked: asked?.kind, exitMs: exited ? Date.now() - t0 : null, agentAlive: exists(pid) };
  check('quit only: confirmed, the application exits at once', exited !== null && Date.now() - t0 < 5000 && !exists(pid), results.quitOnly);
}

/* ---- the release build ----------------------------------------------------- */

async function releaseCheck() {
  seed('release', { schemaVersion: 1, panes: { enabled: true, agent: 'none', view: 'grid' } });
  const app = await launch('release', { home: 'release' });
  const { canvas, panes } = await pages(app);
  check('release: both pages load, the window shown', canvas && panes);
  if (!canvas || !panes) return;
  check('release: the panes page has no acceptance hook', (await run(app, panes, 'typeof window.__nazarPanes')) === 'undefined');
  for (let n = 0; n < 2; n += 1) {
    await click(app, panes, '#new');
    await sleep(1500);
  }
  const written = await until(() => (leaves(desktopJson('release')?.panesArrangement?.tabs?.all?.tree).length === 2 ? true : null), 15000);
  check('release: two terminals are remembered', written !== null, desktopJson('release')?.panesArrangement);
  endOwn(app.pid);
  await waitExit(app);
  settings('release', (doc) => {
    doc.panes.agent = 'claude';
  });
  const again = await launch('release-again', { home: 'release' });
  await pages(again);
  const back = await until(() => (shells(again).length === 2 ? true : null), 20000, 300);
  await sleep(1500);
  const procs = processes();
  results.release = { shells: shells(again, procs).length, cmd: shells(again, procs).map((p) => /claude/iu.test(p.cmd ?? '')) };
  check('release: the restart brings both back as plain shells, the claude switch on and named by no shell', back !== null && results.release.shells === 2 && results.release.cmd.every((named) => !named), results.release);
}

try {
  mkdirSync(folders.proj, { recursive: true });
  mkdirSync(folders.other, { recursive: true });
  if (releaseMode) {
    await releaseCheck();
  } else if (option('--only') === 'quit') {
    await quitOnly();
  } else if (option('--only') === 'quiet') {
    seed(HOME, {
      schemaVersion: 1,
      panes: { enabled: true, agent: 'none', view: 'grid' },
      panesArrangement: { v: 1, tabs: { all: { manual: false, tree: { kind: 'split', dir: 'row', ratios: [0.5, 0.5], children: [{ kind: 'leaf', folder: homeDir }, { kind: 'leaf', folder: folders.proj }] } } } },
    });
    await quietStarts();
  } else if (await arrange()) {
    const live = await restore();
    if (live) await ending(live);
    await quietStarts();
    await damaged();
  }
} catch (error) {
  check('the script ran to the end', false, String(error?.stack ?? error));
} finally {
  for (const app of started) {
    try {
      app.cdp.close();
    } catch {}
    if (exists(app.pid)) endOwn(app.pid);
  }
  for (const pid of own) if (exists(pid)) endOwn(pid);
  await sleep(1200);
  results.leftRunning = [...own, ...started.map((app) => app.pid)].filter((pid) => exists(pid));
  rmSync(underHome, { recursive: true, force: true });
  results.cleanedUp = !existsSync(underHome);
  if (args.includes('--keep-scratch')) {
    results.scratch = scratch;
  } else {
    try {
      rmSync(scratch, { recursive: true, force: true });
    } catch {}
    results.scratchRemoved = !existsSync(scratch);
  }
}

results.passed = results.checks.length - failed;
results.failed = failed;
console.log(JSON.stringify(results, null, 2));
process.exit(failed === 0 ? 0 : 1);
