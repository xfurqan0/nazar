// N-WP26's acceptance: one window, two views, three switches — and a terminal opened in a
// project tab starts in that project's folder.
//
// It starts a debug `nazar-desktop.exe` twice, hidden, with a throwaway `NAZAR_HOME` and
// empty Claude Code, Codex and Hermes homes, and drives both pages over WebView2's DevTools
// port. Every switch is the canvas's own control and every terminal is opened by the grid's
// own New button, clicked inside the page; no input reaches any window, the window is never
// shown, and no terminal is sent Ctrl+C.
//
//   1. a fresh configuration: the module is off, no panes page exists, the canvas fills the
//      window and its original commands are reached; the canvas's switch turns the module
//      on without a restart, desktop.json carries it, and a restart keeps it;
//   2. the three views, from the canvas's top bar and from the grid's own bar, with both
//      webviews' sizes at 1920 x 1080; the canvas alone causes no pane_resize, and the
//      shells are still alive after the round trip;
//   3. tabs: a project tab under the home folder whose name has a space and a non-ASCII
//      letter, a cut root and a missing one, All; each terminal's shell says where it is;
//      each tab shows only its own, All shows all with their tabs' names, a tab switch
//      resizes nothing, and a tab closed in the canvas leaves its terminal alive on All;
//   4. the agent switches, with a harmless stand-in for the agent's command (a debug build
//      reads NAZAR_PANES_AGENT_COMMAND): on, the stand-in runs in the new terminal in the
//      tab's folder and the shell stays; codex on then claude on leaves codex off; off,
//      nothing but the shell starts;
//   5. the module off: refused with a terminal open, and why; done once none is.
//
// **What it creates under the real home folder.** One folder, `.nazar-panes-acc-<random>`,
// holding `proj ü x` — a project tab's root is a redacted path, `~\…`, and a `~` means the
// home folder the shell resolves, which no environment variable moves. It is removed at the
// end. Nothing else outside the scratch folder is written, and the real `desktop.json` and
// `~/.claude` are never opened.
//
//   npm run build
//   node scripts/build-desktop.mjs --stage --skip-npm-build
//   $env:TAURI_CONFIG = '{"identifier":"io.github.xfurqan0.nazar.dev","productName":"nazar-desktop-dev"}'
//   cargo build -p nazar-desktop --target-dir target-alt
//   node scripts/panes-switches-acceptance.mjs --exe target-alt/debug/nazar-desktop.exe
//
// With `--release`, it runs the part a release build can be asked: the flags are ignored,
// the test hook is absent, and the module's switch works (see `releaseCheck`).
//
// Prints one JSON document and exits non-zero when any check failed.

import { randomBytes } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';

import {
  below,
  call,
  endOwn,
  evaluate,
  isCanvas,
  isPanes,
  launch as start,
  pages,
  processes,
  reached,
  refused,
  setClientSize,
  sleep,
  survivors,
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
  console.error('panes-switches-acceptance: the panes module is Windows-only until N-WP29');
  process.exit(2);
}
if (!existsSync(exe)) {
  console.error(`panes-switches-acceptance: no build at ${exe}`);
  process.exit(2);
}

const SCREEN = { w: 1920, h: 1080 };

/** The refusal's sentence in each of the six catalogues: the canvas speaks the machine's language. */
const refusals = ['en', 'es', 'ko', 'ru', 'tr', 'zh'].map(
  (locale) => JSON.parse(readFileSync(path.join(import.meta.dirname, '..', 'packages', 'ui', 'locales', `${locale}.json`), 'utf8'))['hint.panesTerminalsOpen'],
);
const saysTerminalsOpen = (text) => refusals.includes(String(text ?? '').trim());
const scratch = mkdtempSync(path.join(os.tmpdir(), 'nazar-panes-switches-'));
const homeDir = os.homedir();
const tag = `.nazar-panes-acc-${randomBytes(4).toString('hex')}`;
const underHome = path.join(homeDir, tag);
const project = path.join(underHome, 'proj ü x');
const results = { exe: path.basename(exe), mode: releaseMode ? 'release' : 'debug', checks: [] };
let failed = 0;
const started = [];

function check(name, ok, detail) {
  results.checks.push({ name, ok: Boolean(ok), ...(detail === undefined ? {} : { detail }) });
  if (!ok) failed += 1;
}

/** Empty homes for every reader, so the canvas reads nothing of the machine's own. */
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
  }
  return env;
}

/** The harmless stand-in for an agent: says where it is, leaves a mark, waits, exits. */
function standIn() {
  const script = path.join(scratch, 'stand-in.cmd');
  const log = path.join(scratch, 'stand-in.log');
  writeFileSync(
    script,
    ['@echo off', 'echo STANDIN-AGENT cwd=%CD%', `echo RAN>> "${log}"`, 'ping -n 4 127.0.0.1 >nul', 'echo STANDIN-AGENT done', ''].join('\r\n'),
  );
  return { script, log };
}

function ranCount(log) {
  try {
    return readFileSync(log, 'utf8').split(/\r?\n/u).filter((line) => line.trim() === 'RAN').length;
  } catch {
    return 0;
  }
}

async function launch(name, extra = [], env = {}) {
  const app = await start(exe, scratch, name, extra, { env: { ...fixtureEnv(), ...env } });
  started.push(app);
  return app;
}

function desktopJson(app) {
  try {
    return JSON.parse(readFileSync(path.join(app.home, 'desktop.json'), 'utf8'));
  } catch {
    return null;
  }
}

async function run(app, page, expression, awaitPromise = false) {
  return evaluate(app.cdp, page.session, expression, { awaitPromise });
}

async function until(test, ms = 20000, every = 100) {
  const end = Date.now() + ms;
  let last;
  while (Date.now() < end) {
    try {
      last = await test();
      if (last) return last;
    } catch {}
    await sleep(every);
  }
  return null;
}

async function waitForLive(app, canvas) {
  return until(async () => (await run(app, canvas, `document.getElementById('conn')?.dataset.status`)) === 'live', 40000);
}

async function geometry(app, page) {
  return run(app, page, `({ w: innerWidth, h: innerHeight, visibility: document.visibilityState })`);
}

/** The panes page's acceptance hook, once the page is ready. */
async function panesReady(app, panes) {
  return until(() => run(app, panes, `document.getElementById('status')?.dataset.ready === 'true'`), 30000);
}

const snap = async (app, panes) => run(app, panes, 'window.__nazarPanes.snapshot()');
const callsSince = async (app, panes, from) => run(app, panes, `window.__nazarPanes.calls(${from})`);
const callCount = async (app, panes) => (await callsSince(app, panes, 0)).total;

function consoleLines(app, offset) {
  let text = '';
  try {
    text = readFileSync(app.errFile, 'utf8');
  } catch {}
  return { lines: text.slice(offset.at).split(/\r?\n/u).filter(Boolean), end: text.length };
}

/** Lines a terminal shows, through the debug hook. */
async function lines(app, panes, key, count = 60) {
  return run(app, panes, `window.__nazarPanes.text(${JSON.stringify(key)}, ${count})`);
}

async function ask(app, panes, key, line, pattern, ms = 20000) {
  const s = await snap(app, panes);
  const id = s.terminals.find((t) => t.key === key)?.id;
  await call(app, { session: panes.session }, 'pane_write', { id, data: `${line}\r` });
  return until(async () => {
    for (const one of await lines(app, panes, key)) {
      const found = new RegExp(pattern, 'u').exec(one);
      if (found) return found;
    }
    return null;
  }, ms);
}

async function prompt(app, panes, key) {
  return until(async () => (await lines(app, panes, key, 30)).some((line) => /^PS [A-Z]:\\/u.test(line)), 30000);
}

/** Press the grid's New button and return the new terminal's key once the shell answered. */
async function newTerminal(app, panes) {
  const before = new Set((await snap(app, panes)).terminals.map((t) => t.key));
  await run(app, panes, `document.getElementById('new').click(); true`);
  const s = await until(async () => {
    const now = await snap(app, panes);
    const made = now.terminals.find((t) => !before.has(t.key));
    return made && made.id !== null ? now : null;
  }, 20000);
  if (s === null) throw new Error('the New button opened no terminal');
  return s.terminals.find((t) => !before.has(t.key));
}

async function cwdOf(app, panes, key) {
  await prompt(app, panes, key);
  const found = await ask(app, panes, key, 'Write-Output ("CW" + "D=" + (Get-Location).Path)', 'CWD=([A-Za-z]:\\\\.*)$');
  return found === null ? null : found[1].trim();
}

/* ---- the canvas's controls ----------------------------------------- */

const click = (app, page, selector) =>
  run(app, page, `(() => { const e = document.querySelector(${JSON.stringify(selector)}); if (!e) return false; e.click(); return true; })()`);

const ariaChecked = (app, canvas, id) => run(app, canvas, `document.getElementById(${JSON.stringify(id)})?.getAttribute('aria-checked')`);

async function canvasPanes(app, canvas) {
  return call(app, canvas, 'get_panes');
}

/* ---- 1. fresh, on, restart ------------------------------------------ */

async function fresh() {
  const app = await launch('switches');
  results.fresh = { pid: app.pid };
  try {
    const canvas = await waitForPage(app, isCanvas);
    check('fresh: the canvas loads', canvas !== null);
    if (canvas === null) return false;
    check('fresh: the canvas goes live', (await waitForLive(app, canvas)) !== null);
    const info = await call(app, canvas, 'shell_info');
    check('fresh: shell_info says the terminals are supported here', info.ok && info.value.panesSupported === true, info);
    for (const [cmd, payload] of [
      ['get_autostart', {}],
      ['get_task_text_off', {}],
      ['get_remotes', {}],
      ['jump_to_session', { pid: 4294967 }],
      ['set_autostart', {}],
      ['set_task_text_off', {}],
      ['set_remotes', {}],
    ]) {
      check(`fresh: the canvas still reaches ${cmd}`, reached(await call(app, canvas, cmd, payload)));
    }
    const state = await canvasPanes(app, canvas);
    results.fresh.state = state;
    check('fresh: the module is off, no agent, split view', state.ok && state.value.enabled === false && state.value.agent === 'none' && state.value.view === 'split' && state.value.supported === true, state);
    check('fresh: no panes page exists', !(await pages(app)).some((t) => isPanes(t.url)));
    const config = desktopJson(app);
    results.fresh.desktopJson = config;
    check('fresh: desktop.json carries no panes key', config === null || config.panes === undefined, config);
    const shown = await run(app, canvas, `({ group: document.getElementById('panes-group').hidden, view: document.getElementById('panes-view').hidden, toggle: document.getElementById('panes-toggle').getAttribute('aria-checked') })`);
    check("fresh: the canvas shows the module's switch, off, and no view control", shown.group === false && shown.view === true && shown.toggle === 'false', shown);
    const box = await geometry(app, canvas);
    check('fresh: the canvas fills the window (1240 x 820)', box.w === 1240 && box.h === 820, box);
    for (const cmd of ['pane_open', 'pane_context', 'pane_set_view', 'pane_write']) {
      check(`fresh: ${cmd} from the canvas is refused`, refused(await call(app, canvas, cmd, { id: 1, tab: 'all', view: 'grid', cols: 80, rows: 24, data: 'x' })));
    }

    // On, through the canvas's own switch.
    const t0 = Date.now();
    await click(app, canvas, '#panes-toggle');
    const panes = await waitForPage(app, isPanes, 20000);
    results.fresh.onMs = Date.now() - t0;
    check('on: the switch creates the panes page without a restart', panes !== null, { ms: results.fresh.onMs });
    if (panes === null) return false;
    await panesReady(app, panes);
    const after = await until(async () => {
      const toggle = await ariaChecked(app, canvas, 'panes-toggle');
      const view = await run(app, canvas, `document.getElementById('panes-view').hidden`);
      return toggle === 'true' && view === false ? { toggle, view } : null;
    });
    check('on: the switch is painted on and the top bar shows the view control', after !== null, after);
    const onConfig = desktopJson(app);
    results.fresh.desktopJsonOn = onConfig;
    check('on: desktop.json carries it', onConfig?.panes?.enabled === true && onConfig.panes.agent === 'none' && onConfig.panes.view === 'split', onConfig?.panes);
    const split = { canvas: await geometry(app, canvas), panes: await geometry(app, panes) };
    results.fresh.split = split;
    check('on: the two split the window, 620 + 620', split.canvas.w === 620 && split.panes.w === 620 && split.panes.h === 820, split);
    for (const cmd of ['get_panes', 'set_panes', 'set_tabs', 'shell_info']) {
      check(`on: ${cmd} from the panes page is refused`, refused(await call(app, panes, cmd, { active: 'all', tabs: [] })));
    }
    const opened = await panesReady(app, panes);
    const none = await snap(app, panes);
    check('on: the grid opens no terminal by itself', opened !== null && none.terminals.length === 0, { terminals: none.terminals.length });
  } finally {
    app.cdp.close();
    endOwn(app.pid);
    await sleep(800);
  }
  return true;
}

/* ---- 2 – 5. the rest, after a restart -------------------------------- */

async function viewSwitch(app, canvas, panes, from, view, expect) {
  const before = await callCount(app, panes);
  const offset = { at: consoleLines(app, { at: 0 }).end };
  const selector = from === 'canvas' ? `#panes-view [data-view="${view}"]` : `#views [data-view="${view}"]`;
  await click(app, from === 'canvas' ? canvas : panes, selector);
  const geometryNow = await until(async () => {
    const g = { canvas: await geometry(app, canvas), panes: await geometry(app, panes) };
    return expect(g) ? g : null;
  }, 10000, 50);
  // The grid commits a box change after 120 ms of stillness; wait well past it.
  await sleep(700);
  const resizes = (await callsSince(app, panes, before)).calls.filter((c) => c.cmd === 'pane_resize');
  const printed = consoleLines(app, offset).lines.filter((line) => /resized to/u.test(line));
  const config = desktopJson(app);
  return {
    from,
    view,
    geometry: geometryNow ?? { canvas: await geometry(app, canvas), panes: await geometry(app, panes) },
    placed: geometryNow !== null,
    pageResizes: resizes.length,
    consoleResizes: printed.length,
    stored: config?.panes?.view,
  };
}

async function rest() {
  const stand = standIn();
  const app = await launch('switches', [], { NAZAR_PANES_AGENT_COMMAND: stand.script });
  results.restart = { pid: app.pid };
  let canvas;
  let panes;
  try {
    canvas = await waitForPage(app, isCanvas);
    panes = await waitForPage(app, isPanes, 30000);
    check('restart: the module is still on, and the panes page is there', canvas !== null && panes !== null);
    if (canvas === null || panes === null) return;
    await waitForLive(app, canvas);
    await panesReady(app, panes);
    const client = setClientSize(app.pid, SCREEN.w, SCREEN.h);
    results.restart.client = client;
    check('the build window stays hidden, with a 1920 x 1080 client', client.clientWidth === SCREEN.w && client.clientHeight === SCREEN.h && client.visible === false, client);
    await sleep(800);

    /* -- 3. tabs and folders, seeded as the canvas stores them ----------- */
    mkdirSync(project, { recursive: true });
    const rootOf = (rest) => `~\\${tag}\\${rest}`;
    const cut = `~\\${tag}\\${'a-folder-name-long-enough-to-be-cut-by-the-server'.padEnd(70, 'x')}…`;
    const tabsDoc = {
      v: 2,
      tabs: [
        { id: 't1', name: 'proj', kind: 'project', root: rootOf('proj ü x') },
        { id: 't2', name: 'cut', kind: 'project', root: cut },
        { id: 't3', name: 'gone', kind: 'project', root: rootOf('no such folder') },
        { id: 't4', name: 'notes', kind: 'manual' },
      ],
      assign: {},
      active: 'all',
      autoProjects: false,
    };
    await run(app, canvas, `localStorage.setItem('nazar.tabs.v1', ${JSON.stringify(JSON.stringify(tabsDoc))}); location.reload(); true`);
    await sleep(1500);
    canvas = await waitForPage(app, isCanvas);
    await waitForLive(app, canvas);
    const known = await until(async () => {
      const s = await snap(app, panes);
      return s.tabs.length === 5 ? s : null;
    });
    results.tabs = { known: known?.tabs?.map((t) => ({ id: t.id, name: t.name, kind: t.kind, fellBack: t.fellBack })) };
    check('tabs: the grid knows the canvas tabs by id and name, and which roots fell back', known !== null && known.tabs.map((t) => `${t.id}:${t.kind}:${t.fellBack}`).join(' ') === 'all:all:false t1:project:false t2:project:true t3:project:true t4:manual:false', results.tabs.known);
    const contextText = JSON.stringify(await call(app, panes, 'pane_context'));
    check('tabs: the panes page is never given a folder', !contextText.includes(tag) && !contextText.includes('proj ü x') && !contextText.includes(homeDir), contextText.slice(0, 400));

    // Views need terminals to count resizes against: two on All, for now.
    const v1 = await newTerminal(app, panes);
    const v2 = await newTerminal(app, panes);
    await prompt(app, panes, v1.key);
    await prompt(app, panes, v2.key);
    const pidOf = async (key) => Number((await ask(app, panes, key, 'Write-Output ("PI" + "D=" + $PID)', 'PID=(\\d+)'))?.[1]);
    const shellPids = [await pidOf(v1.key), await pidOf(v2.key)];

    /* -- 2. the three views from both controls --------------------------- */
    const half = SCREEN.w / 2;
    const isSplit = (g) => g.canvas.w === half && g.panes.w === half && g.canvas.h === SCREEN.h && g.panes.h === SCREEN.h && g.canvas.visibility === 'visible' && g.panes.visibility === 'visible';
    const isCanvasOnly = (g) => g.canvas.w === SCREEN.w && g.canvas.h === SCREEN.h && g.canvas.visibility === 'visible' && g.panes.visibility === 'hidden';
    const isGridOnly = (g) => g.panes.w === SCREEN.w && g.panes.h === SCREEN.h && g.panes.visibility === 'visible' && g.canvas.visibility === 'hidden';
    const steps = [];
    steps.push(await viewSwitch(app, canvas, panes, 'canvas', 'canvas', isCanvasOnly));
    steps.push(await viewSwitch(app, canvas, panes, 'canvas', 'grid', isGridOnly));
    steps.push(await viewSwitch(app, canvas, panes, 'panes', 'split', isSplit));
    steps.push(await viewSwitch(app, canvas, panes, 'panes', 'canvas', isCanvasOnly));
    steps.push(await viewSwitch(app, canvas, panes, 'canvas', 'split', isSplit));
    steps.push(await viewSwitch(app, canvas, panes, 'panes', 'grid', isGridOnly));
    results.views = steps;
    for (const step of steps) {
      check(`views: ${step.view} from the ${step.from === 'canvas' ? "canvas's top bar" : "grid's bar"} lays both webviews out and is stored`, step.placed && step.stored === step.view, step);
    }
    const canvasOnly = steps.filter((s) => s.view === 'canvas');
    check('views: the canvas alone causes zero pane_resize, in the page and in the build', canvasOnly.every((s) => s.pageResizes === 0 && s.consoleResizes === 0), canvasOnly.map((s) => ({ from: s.from, page: s.pageResizes, console: s.consoleResizes })));
    check('views: every other switch resizes each terminal at most once', steps.every((s) => s.pageResizes <= 2 && s.consoleResizes === s.pageResizes), steps.map((s) => `${s.view}:${s.pageResizes}/${s.consoleResizes}`));
    const canvasPaint = await run(app, canvas, `[...document.querySelectorAll('#panes-view [data-view]')].filter((b) => b.classList.contains('is-current')).map((b) => b.dataset.view)`);
    const panesPaint = await run(app, panes, `[...document.querySelectorAll('#views [data-view]')].filter((b) => b.classList.contains('is-current')).map((b) => b.dataset.view)`);
    check('views: both controls show the view now in force', canvasPaint.join() === 'grid' && panesPaint.join() === 'grid', { canvas: canvasPaint, panes: panesPaint });
    const alive = [];
    for (const key of [v1.key, v2.key]) {
      alive.push(Boolean(await ask(app, panes, key, 'Write-Output ("ALI" + "VE=" + $PID)', 'ALIVE=(\\d+)')));
    }
    check('views: both shells are still alive after the round trip', alive.every(Boolean) && survivors(processes().filter((p) => shellPids.includes(p.pid))).length === 2, { alive, shellPids });

    // How a hidden grid keeps up: 3,000 lines printed while the canvas is alone.
    {
      await viewSwitch(app, canvas, panes, 'canvas', 'canvas', isCanvasOnly);
      results.output = {};
      const t0 = Date.now();
      await call(app, panes, 'pane_write', { id: v1.id, data: '1..3000 | ForEach-Object { "hid-$_-end" }\r' });
      const done = await until(async () => (await lines(app, panes, v1.key, 5)).some((l) => l.includes('hid-3000-end')), 120000, 200);
      results.output.hidden = { lines: 3000, ms: Date.now() - t0, finished: done !== null };
      await viewSwitch(app, canvas, panes, 'canvas', 'split', isSplit);
      const t1 = Date.now();
      await call(app, panes, 'pane_write', { id: v1.id, data: '1..3000 | ForEach-Object { "shown-$_-end" }\r' });
      const shownDone = await until(async () => (await lines(app, panes, v1.key, 5)).some((l) => l.includes('shown-3000-end')), 120000, 200);
      results.output.shown = { lines: 3000, ms: Date.now() - t1, finished: shownDone !== null };
      check('views: a hidden grid still takes its terminals\u2019 output (3,000 lines while the canvas is alone)', done !== null, { hidden: results.output.hidden, shown: results.output.shown });
    }

    /* -- 3. a terminal per tab, each where its tab says ------------------- */
    const goTo = async (id) => {
      await click(app, canvas, `.nz-tab[data-tab-id="${id}"]`);
      return until(async () => ((await snap(app, panes)).shownTab === id ? true : null), 10000);
    };
    const opened = {};
    for (const id of ['t1', 't2', 't3', 'all']) {
      const moved = await goTo(id);
      const made = await newTerminal(app, panes);
      opened[id] = { key: made.key, id: made.id, followed: moved === true, fellBack: (await snap(app, panes)).terminals.find((t) => t.key === made.key)?.fellBack, cwd: await cwdOf(app, panes, made.key) };
    }
    results.tabs.opened = opened;
    check('tabs: the grid follows the canvas to the tab it makes active', Object.values(opened).every((o) => o.followed), opened);
    check('tabs: a terminal opened in a project tab starts in that project\u2019s folder (a space and \u00fc in its name, under home)', opened.t1.cwd === project && opened.t1.fellBack === false, { want: project, got: opened.t1.cwd });
    check('tabs: a cut root opens at home and the page says it fell back', opened.t2.cwd?.toLowerCase() === homeDir.toLowerCase() && opened.t2.fellBack === true, opened.t2);
    check('tabs: a missing folder opens at home and the page says it fell back', opened.t3.cwd?.toLowerCase() === homeDir.toLowerCase() && opened.t3.fellBack === true, opened.t3);
    check('tabs: a terminal opened on All opens at home', opened.all.cwd?.toLowerCase() === homeDir.toLowerCase() && opened.all.fellBack === false, opened.all);
    {
      await goTo('t3');
      const s = await snap(app, panes);
      const pane = s.panes.find((p) => p.key === opened.t3.key);
      const tabButton = await run(app, panes, `document.querySelector('#tabs [data-tab="t3"]')?.className`);
      results.tabs.fellBackShown = { title: pane?.title, status: await run(app, panes, `document.getElementById('status').textContent`), tabButton };
      check('tabs: the page shows the fall-back in the pane, the bar and the tab', /folder was not found/u.test(pane?.title ?? '') && /folder not found/u.test(results.tabs.fellBackShown.status) && /fell-back/u.test(tabButton ?? ''), results.tabs.fellBackShown);
    }

    // Membership, and no resize on a tab switch — the canvas's tabs and the grid's own strip.
    {
      const before = await callCount(app, panes);
      const offset = { at: consoleLines(app, { at: 0 }).end };
      const seen = {};
      for (const id of ['t1', 't2', 'all', 't3']) {
        await goTo(id);
        const s = await snap(app, panes);
        seen[id] = s.panes.map((p) => ({ key: p.key, label: p.label, foreign: p.foreign, scale: p.drawnScale, visible: p.visible }));
      }
      for (const id of ['t1', 'all']) {
        await click(app, panes, `#tabs [data-tab="${id}"]`);
        await sleep(300);
        const s = await snap(app, panes);
        seen[`strip:${id}`] = { shown: s.shownTab, panes: s.panes.map((p) => p.key) };
      }
      await sleep(500);
      const resizes = (await callsSince(app, panes, before)).calls.filter((c) => c.cmd === 'pane_resize').length;
      const printed = consoleLines(app, offset).lines.filter((l) => /resized to/u.test(l)).length;
      results.tabs.membership = { seen, resizes, printed };
      check('tabs: a project tab shows only its own terminal', seen.t1.map((p) => p.key).join() === opened.t1.key && seen.t2.map((p) => p.key).join() === opened.t2.key, seen);
      const allKeys = new Set(seen.all.map((p) => p.key));
      const everyKey = [v1.key, v2.key, ...Object.values(opened).map((o) => o.key)];
      check('tabs: All shows every terminal, each titled with its tab', everyKey.every((k) => allKeys.has(k)) && seen.all.find((p) => p.key === opened.t1.key)?.label === 'proj' && seen.all.find((p) => p.key === opened.t2.key)?.label === 'cut' && seen.all.find((p) => p.key === opened.all.key)?.label === 'All', seen.all);
      check('tabs: on All another tab\u2019s terminal is drawn scaled, not reflowed', seen.all.filter((p) => p.foreign).length === 3 && seen.all.filter((p) => p.foreign).every((p) => p.scale <= 1), seen.all);
      check('tabs: the grid\u2019s own strip shows a tab without telling the canvas', seen['strip:t1'].shown === 't1' && seen['strip:all'].shown === 'all', seen);
      check('tabs: no tab switch resized a pseudo-terminal', resizes === 0 && printed === 0, { page: resizes, console: printed });
    }

    // A tab closed in the canvas: its terminal lives on, on All, with the tab's name.
    {
      await click(app, canvas, `.nz-tab[data-tab-id="t3"] ~ .nz-tab__close`);
      const s = await until(async () => {
        const now = await snap(app, panes);
        return now.tabs.every((t) => t.id !== 't3') ? now : null;
      });
      const kept = s?.terminals.find((t) => t.key === opened.t3.key);
      const answered = await ask(app, panes, opened.t3.key, 'Write-Output ("STI" + "LL=" + $PID)', 'STILL=(\\d+)');
      results.tabs.closedTab = { kept, answered: answered !== null };
      check('tabs: a tab closed in the canvas leaves its terminal alive, on All, titled with the tab\u2019s last name', s !== null && kept?.tab === 'all' && kept.orphaned === true && kept.label === 'gone' && answered !== null, results.tabs.closedTab);
    }

    /* -- 4. the agent switches ------------------------------------------- */
    {
      await click(app, canvas, '#panes-codex-toggle');
      await until(async () => (await canvasPanes(app, canvas)).value?.agent === 'codex');
      const codexOn = { config: desktopJson(app)?.panes?.agent, claude: await ariaChecked(app, canvas, 'panes-claude-toggle'), codex: await ariaChecked(app, canvas, 'panes-codex-toggle') };
      await click(app, canvas, '#panes-claude-toggle');
      await until(async () => (await canvasPanes(app, canvas)).value?.agent === 'claude');
      await sleep(300);
      const claudeOn = { config: desktopJson(app)?.panes?.agent, claude: await ariaChecked(app, canvas, 'panes-claude-toggle'), codex: await ariaChecked(app, canvas, 'panes-codex-toggle'), grid: await run(app, panes, `document.getElementById('status').textContent`) };
      results.agents = { codexOn, claudeOn };
      check('agents: codex on is stored and painted', codexOn.config === 'codex' && codexOn.codex === 'true' && codexOn.claude === 'false', codexOn);
      check('agents: turning claude on turns codex off, in the config and on screen', claudeOn.config === 'claude' && claudeOn.claude === 'true' && claudeOn.codex === 'false' && /start claude/u.test(claudeOn.grid), claudeOn);

      await goTo('t1');
      const ranBefore = ranCount(stand.log);
      const offset = { at: consoleLines(app, { at: 0 }).end };
      const made = await newTerminal(app, panes);
      const said = await until(async () => (await lines(app, panes, made.key, 40)).find((l) => /STANDIN-AGENT cwd=/u.test(l)) ?? null, 20000);
      const finished = await until(async () => (await lines(app, panes, made.key, 40)).some((l) => /STANDIN-AGENT done/u.test(l)), 20000);
      const cwd = await cwdOf(app, panes, made.key);
      const printed = consoleLines(app, offset).lines.filter((l) => /starts a/u.test(l));
      results.agents.on = { said, finished: finished !== null, cwdAfter: cwd, ran: ranCount(stand.log) - ranBefore, printed };
      check('agents: with the switch on, the stand-in runs first in the new terminal, in the tab\u2019s folder', said !== null && said.includes(project) && ranCount(stand.log) - ranBefore === 1, results.agents.on);
      check('agents: the shell stays when the agent exits, in the same folder', finished !== null && cwd === project, results.agents.on);

      await click(app, canvas, '#panes-claude-toggle');
      await until(async () => (await canvasPanes(app, canvas)).value?.agent === 'none');
      const ranOff = ranCount(stand.log);
      const offsetOff = { at: consoleLines(app, { at: 0 }).end };
      const plain = await newTerminal(app, panes);
      await prompt(app, panes, plain.key);
      const pid = Number((await ask(app, panes, plain.key, 'Write-Output ("PI" + "D=" + $PID)', 'PID=(\\d+)'))?.[1]);
      await sleep(2500);
      const tree = below(processes(), pid).map((p) => `${p.name} ${p.cmd ?? ''}`);
      const printedOff = consoleLines(app, offsetOff).lines.filter((l) => /starts a/u.test(l));
      results.agents.off = { config: desktopJson(app)?.panes?.agent, ran: ranCount(stand.log) - ranOff, tree, printed: printedOff };
      check('agents: with the switch off, nothing but the shell starts', results.agents.off.config === 'none' && results.agents.off.ran === 0 && !tree.some((line) => /stand-in|cmd\.exe/iu.test(line)) && printedOff.some((l) => /starts a shell$/u.test(l)), results.agents.off);
    }

    /* -- 5. the module off --------------------------------------------- */
    {
      const open = (await snap(app, panes)).terminals.length;
      await click(app, canvas, '#panes-toggle');
      await sleep(800);
      const hint = await run(app, canvas, `({ text: document.getElementById('hint').textContent, hidden: document.getElementById('hint').hidden })`);
      const stillOn = { toggle: await ariaChecked(app, canvas, 'panes-toggle'), config: desktopJson(app)?.panes?.enabled, page: (await pages(app)).some((t) => isPanes(t.url)) };
      results.off = { open, hint, stillOn };
      check('off: refused with a terminal open, and the canvas says why', open > 0 && stillOn.toggle === 'true' && stillOn.config === true && stillOn.page && hint.hidden === false && saysTerminalsOpen(hint.text), results.off);

      const keys = (await snap(app, panes)).terminals.map((t) => t.key);
      for (const key of keys) await click(app, panes, `.pane[data-key="${key}"] .pane__close`);
      const empty = await until(async () => ((await snap(app, panes)).terminals.length === 0 ? true : null));
      await sleep(600);
      await click(app, canvas, '#panes-toggle');
      const gone = await until(async () => (!(await pages(app)).some((t) => isPanes(t.url)) ? true : null), 10000);
      await sleep(500);
      const box = await geometry(app, canvas);
      // Off, with the default agent and view, is the defaults: the key is not written at all.
      const stored = desktopJson(app);
      const after = { closed: keys.length, empty: empty !== null, gone: gone !== null, stored: stored?.panes ?? 'absent', toggle: await ariaChecked(app, canvas, 'panes-toggle'), viewControl: await run(app, canvas, `document.getElementById('panes-view').hidden`), canvas: box };
      results.off.after = after;
      check('off: with none open it goes off, and the panes webview is gone', after.empty && after.gone && stored !== null && stored.panes?.enabled !== true && after.toggle === 'false' && after.viewControl === true, after);
      check('off: the canvas fills the window again', box.w === SCREEN.w && box.h === SCREEN.h && box.visibility === 'visible', box);
    }
  } finally {
    app.cdp.close();
    endOwn(app.pid);
  }
}

/* ---- the release build ---------------------------------------------- */

/**
 * What can be proved of a release build over DevTools: it ignores `--panes-alone`, its
 * panes page has no acceptance hook, and the module's switch creates and removes the page.
 * The release binary has no console, so nothing it prints can be read.
 */
async function releaseCheck() {
  const app = await launch('release', ['--panes-alone', '--panes']);
  results.release = { pid: app.pid };
  try {
    const canvas = await waitForPage(app, isCanvas);
    check('release: the canvas loads', canvas !== null);
    if (canvas === null) return;
    await waitForLive(app, canvas);
    await sleep(1500);
    check('release: --panes and --panes-alone open nothing', !(await pages(app)).some((t) => isPanes(t.url)));
    const box = await geometry(app, canvas);
    check('release: the canvas fills the window', box.w === 1240 && box.h === 820 && box.visibility === 'visible', box);
    const state = await canvasPanes(app, canvas);
    check('release: the module is off on a fresh configuration', state.ok && state.value.enabled === false, state);
    await click(app, canvas, '#panes-toggle');
    const panes = await waitForPage(app, isPanes, 20000);
    check('release: the switch creates the panes page', panes !== null);
    if (panes === null) return;
    await panesReady(app, panes);
    const surface = await run(app, panes, `({ hook: typeof window.__nazarPanes, debug: null })`);
    const context = await call(app, panes, 'pane_context');
    results.release.surface = { ...surface, debug: context.value?.debug };
    check('release: the panes page has no acceptance hook, and the shell says it is not a debug build', surface.hook === 'undefined' && context.ok && context.value.debug === false, results.release.surface);
    const named = await run(
      app,
      panes,
      `window.__TAURI__.core.invoke('pane_open', { cwd: 'C:\\\\', cols: 80, rows: 24, generation: ${Number(context.value?.generation ?? 0)}, channel: new window.__TAURI__.core.Channel() }).then((v) => ({ ok: true, v }), (e) => ({ ok: false, e: String(e) }))`,
      true,
    );
    check('release: pane_open refuses a folder named by the page', named.ok === false && /tab's folder/u.test(named.e), named);
    await run(app, panes, `document.getElementById('new').click(); true`);
    const opened = await until(async () => (await run(app, panes, `document.querySelectorAll('.pane').length`)) === 1, 15000);
    check('release: the New button opens a terminal', opened !== null);
    await click(app, canvas, '#panes-toggle');
    await sleep(800);
    const hint = await run(app, canvas, `document.getElementById('hint').textContent`);
    check('release: off is refused with a terminal open', (await pages(app)).some((t) => isPanes(t.url)) && saysTerminalsOpen(hint), hint);
    await run(app, panes, `document.querySelector('.pane__close').click(); true`);
    await sleep(800);
    await click(app, canvas, '#panes-toggle');
    const gone = await until(async () => (!(await pages(app)).some((t) => isPanes(t.url)) ? true : null), 10000);
    check('release: with none open the switch removes the panes page', gone !== null);
  } finally {
    app.cdp.close();
    endOwn(app.pid);
  }
}

try {
  if (releaseMode) {
    await releaseCheck();
  } else {
    if (await fresh()) await rest();
  }
} catch (error) {
  check('the script ran to the end', false, String(error?.stack ?? error));
} finally {
  for (const app of started) {
    try {
      app.cdp.close();
    } catch {}
    endOwn(app.pid);
  }
  await sleep(1000);
  rmSync(underHome, { recursive: true, force: true });
  results.cleanedUp = !existsSync(underHome);
  try {
    rmSync(scratch, { recursive: true, force: true });
  } catch {}
}

results.passed = results.checks.length - failed;
results.failed = failed;
console.log(JSON.stringify(results, null, 2));
process.exit(failed === 0 ? 0 : 1);
