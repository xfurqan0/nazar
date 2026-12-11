// The keyboard's acceptance: what a person types into a terminal reaches its shell.
//
// Every earlier panes script wrote into a terminal through the page's own `pane_write`, so the
// path a keystroke takes — Windows, WebView2's window, xterm.js's text area, `onData`, the
// shell — was never walked, and it was broken: with the grid's webview in the window, Tauri
// reported the grid taking the keyboard as the window being focused, the shell answered by
// focusing the grid again, and WebView2 reported a loss and a gain — about 290 focus and blur
// events a second in the grid's page, a focus report written to the shell with each, and
// every key typed lost (`docs/PROJECT.md` §8, the typing fix).
//
// It starts a debug `nazar-desktop.exe` **with its window shown** and the module on from the
// start — the state the loop needed — with a throwaway `NAZAR_HOME`, empty Claude Code,
// Codex and Hermes homes, and a PATH with no `claude`, `codex` or `hermes` on it.
//
// **Two ways to type, and how close each is to a person.**
//   - By default, DevTools: `Input.dispatchMouseEvent` clicks the pane inside its page and
//     `Input.dispatchKeyEvent` types — a trusted keydown, keypress and input in the renderer,
//     through xterm.js and the shell. It skips Windows and WebView2's own window, so it cannot
//     see the keyboard's focus; the loop is caught instead by counting the grid page's focus
//     and blur events, and the writes made while nothing is typed, which DevTools can read.
//   - With `--os-input`, real input: `SendInput` clicks the build's own window and types on the
//     keyboard queue in the machine's layout (`osInput` in `panes-driver.mjs`), the
//     foreground window checked to be the build's before every key. This is a person's
//     keystroke but for the hand. It moves the real pointer and needs the window on top, so it
//     is for a machine nobody is using at that moment.
//
//   1. no churn: with one terminal open and nothing typed, the grid's page sees no focus
//      loop and the shell is written nothing;
//   2. split: a click in a pane gives it the keyboard, typing echoes; a click in another pane
//      moves it there; a click on the canvas moves it back (with `--os-input`, a key typed
//      then reaches the canvas and no terminal);
//   3. the grid alone, and back to split from the canvas's own view control;
//   4. a tab of the canvas's shown in the grid, a terminal opened there, and back to All;
//   5. the question before an agent ends (a stand-in named `claude.exe`): shown, kept, and
//      typing works in another pane;
//   6. *show this pane* from a card: the keyboard is in the pane with no click (the stand-in
//      reads a line and says it got it);
//   7. a restart, the window shown: the arrangement comes back as plain shells, and typing
//      works in them;
//   8. with `--os-input` only, what a person hits in the first minute: Backspace, the arrow
//      keys, Turkish letters, AltGr characters, and Ctrl+C reaching the program.
//
//   npm run build
//   node scripts/build-desktop.mjs --stage --skip-npm-build
//   $env:TAURI_CONFIG = '{"identifier":"io.github.xfurqan0.nazar.dev","productName":"nazar-desktop-dev"}'
//   cargo build -p nazar-desktop --target-dir target-alt
//   node scripts/panes-keyboard-acceptance.mjs --exe target-alt/debug/nazar-desktop.exe [--os-input]
//
// A debug build only: it reads terminal text through the debug hook.
//
// Prints one JSON document and exits non-zero when any check failed.

import { randomUUID } from 'node:crypto';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';

import { call, endOwn, evaluate, isCanvas, isPanes, launch as start, osInput, sleep, waitForPage } from './panes-driver.mjs';

const args = process.argv.slice(2);
const option = (name) => {
  const at = args.indexOf(name);
  return at === -1 ? undefined : args[at + 1];
};
const exe = path.resolve(option('--exe') ?? 'target-alt/debug/nazar-desktop.exe');
const real = args.includes('--os-input');

if (process.platform !== 'win32') {
  console.error('panes-keyboard-acceptance: the panes module is Windows-only until N-WP29');
  process.exit(2);
}
if (!existsSync(exe)) {
  console.error(`panes-keyboard-acceptance: no build at ${exe}`);
  process.exit(2);
}
if (args.includes('--release')) {
  console.error('panes-keyboard-acceptance: a debug build only — it reads terminal text through the debug hook');
  process.exit(2);
}

const scratch = mkdtempSync(path.join(os.tmpdir(), 'nazar-panes-keyboard-'));
const results = { exe: path.basename(exe), typing: real ? 'SendInput (--os-input)' : 'DevTools Input.dispatch*', checks: [], input: [] };
let failed = 0;
const started = [];
const own = new Set();

function check(name, ok, detail) {
  results.checks.push({ name, ok: Boolean(ok), ...(detail === undefined ? {} : { detail }) });
  if (!ok) failed += 1;
}

/* ---- fixture homes, a PATH with no real agent, the stand-ins ---------------- */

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

// A stand-in that says its pid in a file, then answers every line it reads with GOT:<line>.
const standInScript = path.join(scratch, 'stand-in.js');
writeFileSync(
  standInScript,
  [
    "require('node:fs').writeFileSync(process.argv[2], String(process.pid));",
    "process.stdin.on('data', (data) => process.stdout.write('GOT:' + String(data).trim() + '\\n'));",
    '',
  ].join('\n'),
);
// `PING.EXE` under the name the question looks for: no card needed, and nothing real runs.
const fakeClaude = path.join(scratch, 'claude.exe');
copyFileSync(path.join(process.env.SystemRoot ?? 'C:\\Windows', 'System32', 'PING.EXE'), fakeClaude);

function writeSession(pid, id) {
  const now = Date.now();
  const doc = { pid, sessionId: id, cwd: path.join(scratch, 'kappa'), startedAt: now, version: '2.1.263', kind: 'interactive', entrypoint: 'cli', status: 'idle', updatedAt: now, statusUpdatedAt: now };
  writeFileSync(path.join(fixture.claude, 'sessions', `${pid}.json`), JSON.stringify(doc, null, 2));
}

/* ---- the build and its pages ------------------------------------------------ */

const HOME = 'keyboard';
async function launch(name) {
  mkdirSync(path.join(scratch, `home-${HOME}`), { recursive: true });
  const app = await start(exe, scratch, name, [], { env: fixtureEnv(), hidden: false, home: HOME });
  started.push(app);
  return app;
}

const run = (app, page, expression, awaitPromise = false) => evaluate(app.cdp, page.session, expression, { awaitPromise });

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

const snap = (app, panes) => run(app, panes, 'window.__nazarPanes.snapshot()');
const lines = (app, panes, key, count = 40) => run(app, panes, `window.__nazarPanes.text(${JSON.stringify(key)}, ${count})`);
const writesSince = async (app, panes, from) => (await run(app, panes, `window.__nazarPanes.calls(${from})`)).calls.filter((c) => c.cmd === 'pane_write' || c.cmd === 'pane_write_bytes');
const callTotal = async (app, panes) => (await run(app, panes, 'window.__nazarPanes.calls(0)')).total;
const click = (app, page, selector) => run(app, page, `(() => { const e = document.querySelector(${JSON.stringify(selector)}); if (!e) return false; e.click(); return true; })()`);

async function prompt(app, panes, key) {
  return until(async () => (await lines(app, panes, key, 30)).some((line) => /^PS [A-Z]:\\/u.test(line)), 30000);
}

async function newTerminal(app, panes) {
  const before = new Set((await snap(app, panes)).terminals.map((t) => t.key));
  await click(app, panes, '#new');
  const s = await until(async () => {
    const now = await snap(app, panes);
    const made = now.terminals.find((t) => !before.has(t.key));
    return made && made.id !== null ? now : null;
  });
  if (s === null) throw new Error('the New button opened no terminal');
  const made = s.terminals.find((t) => !before.has(t.key));
  await prompt(app, panes, made.key);
  return made;
}

/** Install the focus counters and the canvas's key counter, once per page load. */
async function counters(app, canvas, panes) {
  await run(app, panes, `window.__kb ??= (() => { const c = { focus: 0, keys: 0 }; addEventListener('focus', () => c.focus++); addEventListener('blur', () => c.focus++); addEventListener('keydown', () => c.keys++, true); return c; })(); true`);
  await run(app, canvas, `window.__kb ??= (() => { const c = { focus: 0, keys: 0 }; addEventListener('focus', () => c.focus++); addEventListener('blur', () => c.focus++); addEventListener('keydown', () => c.keys++, true); return c; })(); true`);
}

/** Where a pane's terminal is: in its page (CSS pixels) and in the window (physical pixels). */
async function paneAt(app, canvas, panes, key) {
  const css = await run(app, panes, `(() => { const r = document.querySelector('.pane[data-key="${key}"] .xterm-screen').getBoundingClientRect(); return { x: r.left + Math.min(r.width / 2, 120), y: r.top + Math.min(r.height / 2, 60) }; })()`);
  const view = (await snap(app, panes)).view;
  const dpr = await run(app, panes, 'devicePixelRatio');
  const left = view === 'split' ? Math.round((await run(app, canvas, 'innerWidth')) * dpr) : 0;
  return { css, client: { x: Math.round(left + css.x * dpr), y: Math.round(css.y * dpr) } };
}

/** Click a point of a page: a real click with `--os-input`, a DevTools one otherwise. */
async function clickAt(app, page, css, client) {
  if (real) {
    const answer = osInput(app.pid, { click: client });
    results.input.push({ click: client, ...answer });
    return answer.aborted === undefined;
  }
  for (const type of ['mousePressed', 'mouseReleased']) {
    await app.cdp.send('Input.dispatchMouseEvent', { type, x: css.x, y: css.y, button: 'left', clickCount: 1 }, page.session);
  }
  return true;
}

/** Type letters into whatever has the keyboard: real keys, or DevTools keys into `page`. */
async function typeKeys(app, page, tokens) {
  if (real) {
    const answer = osInput(app.pid, { keys: tokens });
    results.input.push({ keys: tokens, ...answer });
    return answer.aborted === undefined;
  }
  for (const token of tokens) {
    const named = { 'vk:RETURN': ['Enter', 'Enter', 13, '\r'], 'vk:BACK': ['Backspace', 'Backspace', 8, undefined] }[token];
    const [key, code, vk, text] = named ?? [token.slice(3), `Key${token.slice(3).toUpperCase()}`, token.slice(3).toUpperCase().charCodeAt(0), token.slice(3)];
    await app.cdp.send('Input.dispatchKeyEvent', { type: text === undefined ? 'rawKeyDown' : 'keyDown', key, code, windowsVirtualKeyCode: vk, ...(text === undefined ? {} : { text, unmodifiedText: text }) }, page.session);
    await app.cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', key, code, windowsVirtualKeyCode: vk }, page.session);
  }
  return true;
}

const letters = (word) => [...word].map((c) => `ch:${c}`);

/** The last line of a terminal ends with `text`. */
async function echoed(app, panes, key, text, ms = 5000) {
  return until(async () => (await lines(app, panes, key, 3)).some((line) => line.trimEnd().endsWith(text)), ms, 50);
}

/** Empty the prompt line after a check, through the page, so the next check starts clean. */
async function clear(app, panes, id, count) {
  await call(app, panes, 'pane_write', { id, data: '\x7f'.repeat(count) });
  await sleep(150);
}

/**
 * Click into a pane and type a word: the pane must take the keyboard, and the word must
 * echo in its shell and in no other terminal.
 */
async function typeInPane(app, canvas, panes, terminal, word, label) {
  const at = await paneAt(app, canvas, panes, terminal.key);
  const clicked = await clickAt(app, panes, at.css, at.client);
  await sleep(250);
  const s = await snap(app, panes);
  const focused = s.terminals.find((t) => t.key === terminal.key)?.focused === true;
  const pageHas = await run(app, panes, 'document.hasFocus()');
  const typed = await typeKeys(app, panes, letters(word));
  const echo = typed ? await echoed(app, panes, terminal.key, word) : null;
  const elsewhere = [];
  for (const other of s.terminals.filter((t) => t.key !== terminal.key && t.id !== null)) {
    if ((await lines(app, panes, other.key, 3)).some((line) => line.trimEnd().endsWith(word))) elsewhere.push(other.key);
  }
  check(`${label}: a click gives the pane the keyboard and "${word}" echoes in its shell`, clicked && focused && pageHas && echo !== null && elsewhere.length === 0, { clicked, focused, pageHas, typed, echo: echo !== null, elsewhere });
  if (echo !== null) await clear(app, panes, terminal.id, word.length);
}

/* ---- the run ----------------------------------------------------------------- */

async function first() {
  // The module on from the start, as a person who turned it on once has it.
  mkdirSync(path.join(scratch, `home-${HOME}`), { recursive: true });
  writeFileSync(path.join(scratch, `home-${HOME}`, 'desktop.json'), JSON.stringify({ panes: { enabled: true, agent: 'none', view: 'split' } }));
  const app = await launch('keyboard-1');
  own.add(app.pid);
  results.first = { pid: app.pid };
  try {
    let canvas = await waitForPage(app, isCanvas);
    const panes = await waitForPage(app, isPanes, 30000);
    check('the canvas and the grid are both there at start', canvas !== null && panes !== null);
    if (canvas === null || panes === null) return;
    await until(async () => (await run(app, canvas, `document.getElementById('conn')?.dataset.status`)) === 'live', 40000);
    await until(() => run(app, panes, `document.getElementById('status')?.dataset.ready === 'true'`), 30000);
    const t1 = await newTerminal(app, panes);
    await counters(app, canvas, panes);

    /* -- 1. no churn ------------------------------------------------------------ */
    {
      const before = { panes: await run(app, panes, '__kb.focus'), canvas: await run(app, canvas, '__kb.focus'), calls: await callTotal(app, panes) };
      await sleep(2000);
      const panesFocus = (await run(app, panes, '__kb.focus')) - before.panes;
      const canvasFocus = (await run(app, canvas, '__kb.focus')) - before.canvas;
      const writes = (await writesSince(app, panes, before.calls)).length;
      results.first.churn = { panesFocusEvents2s: panesFocus, canvasFocusEvents2s: canvasFocus, writesWithNothingTyped: writes };
      check('no focus loop: over 2 s with nothing touched, the pages see at most two focus changes and the shell is written nothing', panesFocus <= 2 && canvasFocus <= 2 && writes === 0, results.first.churn);
    }

    /* -- 2. split --------------------------------------------------------------- */
    await typeInPane(app, canvas, panes, t1, 'zq', 'split');
    const t2 = await newTerminal(app, panes);
    await typeInPane(app, canvas, panes, t2, 'xw', 'split, a second pane');
    await typeInPane(app, canvas, panes, t1, 'kv', 'split, back to the first pane');
    {
      // A click on the canvas takes the keyboard back to it.
      const dpr = await run(app, canvas, 'devicePixelRatio');
      const css = { x: Math.round((await run(app, canvas, 'innerWidth')) / 2), y: 300 };
      await clickAt(app, canvas, css, { x: Math.round(css.x * dpr), y: Math.round(css.y * dpr) });
      await sleep(300);
      const where = { canvas: await run(app, canvas, 'document.hasFocus()'), panes: await run(app, panes, 'document.hasFocus()') };
      let reached = null;
      if (real) {
        const keysBefore = await run(app, canvas, '__kb.keys');
        const callsBefore = await callTotal(app, panes);
        await typeKeys(app, canvas, ['vk:RIGHT']);
        await sleep(300);
        reached = { canvasKeys: (await run(app, canvas, '__kb.keys')) - keysBefore, paneWrites: (await writesSince(app, panes, callsBefore)).length };
      }
      results.first.canvasClick = { ...where, reached };
      // DevTools clicks focus each page on its own, so only a real click can show the grid losing it.
      check('a click on the canvas moves the keyboard back to it' + (real ? ', and a key typed reaches the canvas and no terminal' : ''), where.canvas === true && (!real || (where.panes === false && reached.canvasKeys === 1 && reached.paneWrites === 0)), results.first.canvasClick);
    }

    /* -- 3. views --------------------------------------------------------------- */
    await click(app, panes, '#views [data-view="grid"]');
    await until(async () => (await snap(app, panes)).view === 'grid', 10000);
    await sleep(600);
    await typeInPane(app, canvas, panes, t1, 'gr', 'the grid alone');
    await click(app, canvas, '#panes-view [data-view="split"]');
    await until(async () => (await snap(app, panes)).view === 'split', 10000);
    await sleep(600);
    await typeInPane(app, canvas, panes, t2, 'sp', 'back to split from the canvas');

    /* -- 4. tabs ---------------------------------------------------------------- */
    const tabsDoc = { v: 2, tabs: [{ id: 't9', name: 'notes', kind: 'manual' }], assign: {}, active: 'all', autoProjects: false };
    await run(app, canvas, `localStorage.setItem('nazar.tabs.v1', ${JSON.stringify(JSON.stringify(tabsDoc))}); location.reload(); true`);
    await sleep(1500);
    canvas = await waitForPage(app, isCanvas);
    await until(async () => (await run(app, canvas, `document.getElementById('conn')?.dataset.status`)) === 'live', 40000);
    await counters(app, canvas, panes);
    await until(async () => (await snap(app, panes)).tabs.some((t) => t.id === 't9'), 10000);
    await click(app, panes, '#tabs [data-tab="t9"]');
    await sleep(300);
    const t3 = await newTerminal(app, panes);
    await typeInPane(app, canvas, panes, t3, 'tb', 'a canvas tab in the grid');
    await click(app, panes, '#tabs [data-tab="all"]');
    await sleep(300);
    await typeInPane(app, canvas, panes, t1, 'al', 'back on All');

    /* -- 5. the question -------------------------------------------------------- */
    {
      const t4 = await newTerminal(app, panes);
      await call(app, panes, 'pane_write', { id: t4.id, data: `& '${fakeClaude}' -n 120 127.0.0.1\r` });
      await sleep(1500);
      await run(app, panes, `document.querySelector('.pane[data-key="${t4.key}"] .pane__close').click(); true`);
      const asked = await until(async () => (await snap(app, panes)).asking, 10000);
      await click(app, panes, '#ask-keep');
      const gone = await until(async () => ((await snap(app, panes)).asking === null ? true : null), 5000);
      check('the question is asked for a claude.exe under a pane, and kept', asked !== null && gone === true, { asked });
      await typeInPane(app, canvas, panes, t2, 'qs', 'after the question was kept');
      results.first.questionPane = t4.key;
    }

    /* -- 6. show this pane ------------------------------------------------------ */
    {
      const t5 = await newTerminal(app, panes);
      const pidFile = path.join(scratch, 'pid.txt');
      await call(app, panes, 'pane_write', { id: t5.id, data: `& node '${standInScript}' '${pidFile}'\r` });
      const pid = await until(() => {
        try {
          const n = Number(readFileSync(pidFile, 'utf8').trim());
          return n > 0 ? n : null;
        } catch {
          return null;
        }
      });
      if (pid !== null) own.add(pid);
      const id = randomUUID();
      writeSession(pid, id);
      const linked = await until(async () => /Claude/u.test((await snap(app, panes)).terminals.find((t) => t.key === t5.key)?.session ?? ''), 20000);
      // The person is in another pane, then jumps from the card.
      const at = await paneAt(app, canvas, panes, t1.key);
      await clickAt(app, panes, at.css, at.client);
      await sleep(250);
      const revealedBefore = (await snap(app, panes)).revealed;
      await run(app, canvas, `(() => { const g = document.querySelector('.nz-session[data-session-id="${id}"]'); if (!g) return false; g.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, cancelable: true })); return true; })()`);
      const shown = await until(async () => ((await snap(app, panes)).revealed > revealedBefore ? true : null), 10000);
      await sleep(400);
      const s = await snap(app, panes);
      const t = s.terminals.find((x) => x.key === t5.key);
      // No click: the keyboard must already be in the pane.
      await typeKeys(app, panes, [...letters('sh'), 'vk:RETURN']);
      const got = await until(async () => (await lines(app, panes, t5.key, 6)).some((line) => line.includes('GOT:sh')), 5000);
      results.first.show = { linked, shown, focused: t?.focused, marked: t?.marked, got: got !== null };
      check('show this pane: the pane has the keyboard with no click, and a line typed reaches the program in it', linked !== null && shown !== null && t?.focused === true && got !== null, results.first.show);
    }

    /* -- 8. the first minute, with real keys only ------------------------------- */
    if (real) {
      const at = await paneAt(app, canvas, panes, t2.key);
      await clickAt(app, panes, at.css, at.client);
      await sleep(250);
      const lastLine = async () => (await lines(app, panes, t2.key, 1))[0]?.trimEnd() ?? '';
      const steps = {};
      await typeKeys(app, panes, [...letters('abx'), 'vk:BACK']);
      steps.backspace = await until(async () => ((await lastLine()).endsWith('ab') ? await lastLine() : null), 3000);
      await typeKeys(app, panes, ['vk:LEFT', 'ch:c']);
      steps.arrows = await until(async () => ((await lastLine()).endsWith('acb') ? await lastLine() : null), 3000);
      await typeKeys(app, panes, ['vk:END']);
      await clear(app, panes, t2.id, 3);
      await typeKeys(app, panes, letters('şğıİüöç'));
      steps.turkish = (await until(async () => ((await lastLine()).endsWith('şğıİüöç') ? await lastLine() : null), 3000)) ?? { failed: await lastLine() };
      await clear(app, panes, t2.id, 7);
      await typeKeys(app, panes, letters('@\\#'));
      steps.altGr = (await until(async () => ((await lastLine()).endsWith('@\\#') ? await lastLine() : null), 3000)) ?? { failed: await lastLine() };
      await clear(app, panes, t2.id, 3);
      // Ctrl+C reaches the program: a long ping, stopped by the key, gives the prompt back.
      await call(app, panes, 'pane_write', { id: t2.id, data: 'ping -n 60 127.0.0.1\r' });
      await until(async () => (await lines(app, panes, t2.key, 4)).some((line) => /Reply from|Yanıt|127\.0\.0\.1/u.test(line) && !/^PS /u.test(line)), 8000);
      const c0 = Date.now();
      await typeKeys(app, panes, ['ctrl:c']);
      steps.ctrlC = await until(async () => (/^PS [A-Z]:\\.*>$/u.test(await lastLine()) ? Date.now() - c0 : null), 5000);
      results.first.firstMinute = steps;
      check('Backspace deletes, Left moves the cursor', steps.backspace !== null && steps.arrows !== null, steps);
      check('Turkish letters ş ğ ı İ ü ö ç type as themselves', typeof steps.turkish === 'string', steps.turkish);
      check('AltGr characters @ \\ # type as themselves', typeof steps.altGr === 'string', steps.altGr);
      check('Ctrl+C reaches the program in the terminal: a running ping stops and the prompt comes back', steps.ctrlC !== null, steps.ctrlC);
    }

    /* -- the arrangement, for the restart ---------------------------------------- */
    await until(() => {
      try {
        const doc = JSON.parse(readFileSync(path.join(app.home, 'desktop.json'), 'utf8'));
        return doc.panesArrangement !== undefined;
      } catch {
        return false;
      }
    }, 10000);
    await sleep(1500);
  } finally {
    app.cdp.close();
    endOwn(app.pid);
    await sleep(1200);
  }
}

async function restart() {
  const app = await launch('keyboard-2');
  own.add(app.pid);
  try {
    const canvas = await waitForPage(app, isCanvas);
    const panes = await waitForPage(app, isPanes, 30000);
    if (canvas === null || panes === null) {
      check('restart: both pages come back', false);
      return;
    }
    await until(() => run(app, panes, `document.getElementById('status')?.dataset.ready === 'true'`), 30000);
    const restored = await until(async () => {
      const s = await snap(app, panes);
      return s.terminals.length > 0 && s.terminals.every((t) => t.id !== null) ? s : null;
    }, 30000);
    const terminal = restored?.terminals[0];
    if (terminal) await prompt(app, panes, terminal.key);
    await counters(app, canvas, panes);
    check('restart: the arrangement comes back as plain shells', restored !== null && restored.restoredTerminals > 0, { terminals: restored?.terminals.length, restored: restored?.restoredTerminals });
    if (terminal) await typeInPane(app, canvas, panes, terminal, 'rs', 'a restored terminal');
  } finally {
    app.cdp.close();
    endOwn(app.pid);
    await sleep(1200);
  }
}

try {
  await first();
  await restart();
} catch (error) {
  check('the run finished', false, String(error?.stack ?? error));
} finally {
  for (const pid of own) endOwn(pid);
  await sleep(500);
  try {
    rmSync(scratch, { recursive: true, force: true });
  } catch {}
}
results.failed = failed;
results.passed = results.checks.length - failed;
console.log(JSON.stringify(results, null, 2));
process.exit(failed === 0 ? 0 : 1);
