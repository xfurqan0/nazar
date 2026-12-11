// N-WP27's acceptance: card and pane, linked — and the jump becomes "show this pane".
//
// It starts a debug `nazar-desktop.exe` hidden, with a throwaway `NAZAR_HOME`, empty Claude
// Code, Codex and Hermes homes, and a PATH with no `claude`, `codex` or `hermes` on it, so
// nothing real is ever started — not even the server's `claude agents --json`. Both pages
// are driven over WebView2's DevTools port: every switch is the canvas's own control, every
// terminal comes from the grid's New button, and what a person would type into a terminal is
// written to it through the page's own `pane_write`. No input reaches any window, the window
// is never shown, and no terminal is sent Ctrl+C.
//
// **Stand-ins, never the real agents.**
//   - Claude: a node one-liner typed into a pane writes its own pid to a file and waits; the
//     script then writes a session file for that pid into the throwaway CLAUDE_CONFIG_DIR, in
//     the pinned format (`docs/pinned-internal-formats.md`) with made-up values only.
//   - Codex: `PING.EXE` copied into the scratch folder as `codex.exe` and typed into a pane
//     opened in a project tab's folder; the script writes a one-line rollout (`session_meta`)
//     and its thread lock into the throwaway CODEX_HOME, with the folder and a start time
//     chosen against the stand-in's creation time.
//
//   1. a `node` typed by hand into a plain shell, under a session file → its card, and the
//      pane wears the card's name within a measured time; a rename in the canvas reaches the
//      pane; a waiting session rings it; a second session typed through `cmd /c` into a
//      second pane links to that pane and not the first; a session outside every pane is not
//      linked and its jump takes the old path; killing a stand-in and closing a pane drop
//      their links;
//   2. show this pane: from the canvas alone the grid becomes visible (for this run — the
//      stored view is unchanged), the pane's tab comes forward, a zoom on another pane is
//      undone, the pane is marked and the keyboard goes into it; from split and grid, no view
//      change; webview bounds and pane_resize counts recorded; the card menu's go-to-
//      terminal item takes the same path, the pane glows in the accent with two pulses in
//      1.5 s and then not at all, holds a still highlight instead when less motion is asked
//      for (`prefers-reduced-motion`, emulated), and on a session in no pane the menu's
//      item takes the old jump;
//   3. Codex: the right folder and start → linked; a card in another folder, one started
//      outside the window → not linked; a second card that matches too → neither is;
//   4. the cost of one link pass, from the build's own console (counts and durations only).
//
// **What it creates under the real home folder.** One folder, `.nazar-panes-link-<random>`,
// holding `proj a` and `other`: a Codex card's folder reaches the canvas redacted (`~\…`),
// and `~` is the home folder the shell resolves. Removed at the end, with the scratch folder.
//
//   npm run build
//   node scripts/build-desktop.mjs --stage --skip-npm-build
//   $env:TAURI_CONFIG = '{"identifier":"io.github.xfurqan0.nazar.dev","productName":"nazar-desktop-dev"}'
//   cargo build -p nazar-desktop --target-dir target-alt
//   node scripts/panes-link-acceptance.mjs --exe target-alt/debug/nazar-desktop.exe
//
// With `--release`, the part a release build can be asked: the link works, *show this pane*
// answers, and the panes page has no acceptance hook (see `releaseCheck`).
//
// Prints one JSON document and exits non-zero when any check failed.

import { randomBytes, randomUUID } from 'node:crypto';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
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
  pwsh,
  refused,
  setClientSize,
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
  console.error('panes-link-acceptance: the panes module is Windows-only until N-WP29');
  process.exit(2);
}
if (!existsSync(exe)) {
  console.error(`panes-link-acceptance: no build at ${exe}`);
  process.exit(2);
}

const SCREEN = { w: 1920, h: 1080 };
const FILETIME_UNIX_MS = 11_644_473_600_000;

const shownSentence = JSON.parse(readFileSync(path.join(import.meta.dirname, '..', 'packages', 'ui', 'strings.json'), 'utf8'))['hint.shownInPane'];
const saysShown = (text) => String(text ?? '').trim() === shownSentence;

const scratch = mkdtempSync(path.join(os.tmpdir(), 'nazar-panes-link-'));
const homeDir = os.homedir();
const tag = `.nazar-panes-link-${randomBytes(4).toString('hex')}`;
const underHome = path.join(homeDir, tag);
const project = path.join(underHome, 'proj a');
const otherFolder = path.join(underHome, 'other');
const results = { exe: path.basename(exe), mode: releaseMode ? 'release' : 'debug', checks: [] };
let failed = 0;
const started = [];
/** Every process this script started, by pid, ended at the end whatever happened. */
const own = new Set();

function check(name, ok, detail) {
  results.checks.push({ name, ok: Boolean(ok), ...(detail === undefined ? {} : { detail }) });
  if (!ok) failed += 1;
}

/* ---- the fixture homes and a PATH with no real agent on it ---------------- */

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
  mkdirSync(path.join(fixture.codex, 'sessions'), { recursive: true });
  mkdirSync(path.join(fixture.codex, 'thread-writer-locks'), { recursive: true });
  // The PATH the build and its terminals get: every folder holding a `claude`, `codex` or
  // `hermes` taken out, so the server's `claude agents --json` finds nothing to run and a
  // terminal cannot start one by accident. Node stays: the server is a Node program.
  const key = Object.keys(process.env).find((k) => k.toLowerCase() === 'path') ?? 'Path';
  const agents = ['claude.exe', 'claude.cmd', 'claude.ps1', 'codex.exe', 'codex.cmd', 'codex.ps1', 'hermes.exe', 'hermes.cmd'];
  const kept = (process.env[key] ?? '')
    .split(';')
    .filter((dir) => dir.trim() !== '' && !agents.some((name) => existsSync(path.join(dir, name))));
  env[key] = kept.join(';');
  results.pathWithoutAgents = { removed: (process.env[key] ?? '').split(';').filter((d) => d && !kept.includes(d)).length };
  return env;
}

/* ---- the stand-ins ------------------------------------------------------- */

const standInScript = path.join(scratch, 'stand-in.js');
writeFileSync(
  standInScript,
  [
    "// A harmless stand-in for an agent typed into a pane: says its pid in a file, then waits.",
    "require('node:fs').writeFileSync(process.argv[2], String(process.pid));",
    'setInterval(() => {}, 1 << 30);',
    '',
  ].join('\n'),
);

async function waitForPidFile(file, ms = 20000) {
  const pid = await until(() => {
    try {
      const n = Number(readFileSync(file, 'utf8').trim());
      return Number.isSafeInteger(n) && n > 0 ? n : null;
    } catch {
      return null;
    }
  }, ms);
  if (pid !== null) own.add(pid);
  return pid;
}

/** A session file for `pid`, in the pinned format, with made-up values only. */
function writeSession(pid, { id, cwd, status = 'idle', startedAt }) {
  const now = Date.now();
  const doc = {
    pid,
    sessionId: id,
    cwd,
    startedAt,
    version: '2.1.263',
    kind: 'interactive',
    entrypoint: 'cli',
    status,
    updatedAt: now,
    statusUpdatedAt: now,
  };
  writeFileSync(path.join(fixture.claude, 'sessions', `${pid}.json`), JSON.stringify(doc, null, 2));
}

/** A Codex rollout of one `session_meta` line and its thread lock. */
function writeRollout({ id, cwd, startedAt }) {
  const at = new Date(startedAt);
  const pad = (n) => String(n).padStart(2, '0');
  const day = path.join(fixture.codex, 'sessions', String(at.getFullYear()), pad(at.getMonth() + 1), pad(at.getDate()));
  mkdirSync(day, { recursive: true });
  const stamp = `${at.getFullYear()}-${pad(at.getMonth() + 1)}-${pad(at.getDate())}T${pad(at.getHours())}-${pad(at.getMinutes())}-${pad(at.getSeconds())}`;
  const file = path.join(day, `rollout-${stamp}-${id}.jsonl`);
  const iso = at.toISOString();
  const line = { timestamp: iso, type: 'session_meta', payload: { id, timestamp: iso, cwd, originator: 'codex_cli_rs', cli_version: '0.0.0', source: 'cli' } };
  writeFileSync(file, `${JSON.stringify(line)}\n`);
  const lock = path.join(fixture.codex, 'thread-writer-locks', `${id}.lock`);
  writeFileSync(lock, '');
  return { file, lock };
}

/* ---- the build and its pages --------------------------------------------- */

async function launch(name, extra = []) {
  const app = await start(exe, scratch, name, extra, { env: fixtureEnv() });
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

async function waitForLive(app, canvas) {
  return until(async () => (await run(app, canvas, `document.getElementById('conn')?.dataset.status`)) === 'live', 40000);
}

async function panesReady(app, panes) {
  return until(() => run(app, panes, `document.getElementById('status')?.dataset.ready === 'true'`), 30000);
}

function desktopJson(app) {
  try {
    return JSON.parse(readFileSync(path.join(app.home, 'desktop.json'), 'utf8'));
  } catch {
    return null;
  }
}

function consoleText(app) {
  try {
    return readFileSync(app.errFile, 'utf8');
  } catch {
    return '';
  }
}

const snap = async (app, panes) => run(app, panes, 'window.__nazarPanes.snapshot()');
const callCount = async (app, panes) => (await run(app, panes, 'window.__nazarPanes.calls(0)')).total;
const resizesSince = async (app, panes, from) =>
  (await run(app, panes, `window.__nazarPanes.calls(${from})`)).calls.filter((c) => c.cmd === 'pane_resize').length;
const geometry = async (app, page) => run(app, page, `({ w: innerWidth, h: innerHeight, visibility: document.visibilityState })`);
const click = (app, page, selector) =>
  run(app, page, `(() => { const e = document.querySelector(${JSON.stringify(selector)}); if (!e) return false; e.click(); return true; })()`);

async function lines(app, panes, key, count = 60) {
  return run(app, panes, `window.__nazarPanes.text(${JSON.stringify(key)}, ${count})`);
}

async function write(app, panes, id, text) {
  return call(app, panes, 'pane_write', { id, data: text });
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

async function prompt(app, panes, key) {
  return until(async () => (await lines(app, panes, key, 30)).some((line) => /^PS [A-Z]:\\/u.test(line)), 30000);
}

async function newTerminal(app, panes) {
  const before = new Set((await snap(app, panes)).terminals.map((t) => t.key));
  await run(app, panes, `document.getElementById('new').click(); true`);
  const s = await until(async () => {
    const now = await snap(app, panes);
    const made = now.terminals.find((t) => !before.has(t.key));
    return made && made.id !== null ? now : null;
  }, 20000);
  if (s === null) throw new Error('the New button opened no terminal');
  const made = s.terminals.find((t) => !before.has(t.key));
  await prompt(app, panes, made.key);
  const pid = Number((await ask(app, panes, made.key, made.id, 'Write-Output ("PI" + "D=" + $PID)', 'PID=(\\d+)'))?.[1]);
  return { ...made, shellPid: pid };
}

const terminalOf = async (app, panes, key) => (await snap(app, panes)).terminals.find((t) => t.key === key);

/** A card on the canvas: drawn, and double-clicked or renamed through its own DOM events. */
const cardShown = async (app, canvas, id) => run(app, canvas, `document.querySelector('.nz-session[data-session-id="${id}"]') !== null`);

async function doubleClickCard(app, canvas, id) {
  await run(app, canvas, `document.getElementById('hint').textContent = ''; true`);
  return run(
    app,
    canvas,
    `(() => { const g = document.querySelector('.nz-session[data-session-id="${id}"]'); if (!g) return false; g.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, cancelable: true })); return true; })()`,
  );
}

/**
 * The card menu's own *Go to terminal*: the menu opened from the card's ⋯ control, and its
 * jump item clicked, both through the page's own DOM events.
 */
async function menuJump(app, canvas, id) {
  await run(app, canvas, `document.getElementById('hint').textContent = ''; true`);
  const opened = await run(
    app,
    canvas,
    `(() => { const m = document.querySelector('.nz-session[data-session-id="${id}"] [data-action="menu"]'); if (!m) return false; m.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true })); return true; })()`,
  );
  const item = await until(() => run(app, canvas, `document.querySelector('#cardmenu .nz-menu__item--jump') !== null`), 3000, 50);
  if (!opened || item === null) return false;
  return run(app, canvas, `(() => { const b = document.querySelector('#cardmenu .nz-menu__item--jump'); b.click(); return true; })()`);
}

/** The glow on a pane, as the panes page draws it: its ::before, read through the page. */
async function glowOf(app, panes, key) {
  return run(
    app,
    panes,
    `(() => { const p = document.querySelector('.pane[data-key="${key}"]'); if (!p) return null; const s = getComputedStyle(p, '::before'); return { marked: p.classList.contains('pane--revealed'), content: s.content, animation: s.animationName, duration: s.animationDuration, iterations: s.animationIterationCount, opacity: Number(s.opacity), border: s.borderTopColor, borderWidth: s.borderTopWidth, shadow: s.boxShadow !== 'none' }; })()`,
  );
}

async function hintText(app, canvas) {
  return until(async () => {
    const text = await run(app, canvas, `document.getElementById('hint').hidden ? '' : document.getElementById('hint').textContent`);
    return text && text.length > 0 ? text : null;
  }, 10000, 50);
}

/**
 * The canvas's own inline editor: the card's title strip clicked, a name typed, Enter. In
 * one task, because the editor commits on blur and a hidden window's page can lose focus
 * between two DevTools calls.
 */
async function rename(app, canvas, id, name) {
  return run(
    app,
    canvas,
    `(() => {
      const strip = document.querySelector('.nz-session[data-session-id="${id}"] [data-action="rename"]');
      if (!strip) return 'no title strip';
      strip.dispatchEvent(new MouseEvent('click', { bubbles: true }));
      const field = document.getElementById('rename');
      if (field.hidden) return 'the editor did not open';
      field.value = ${JSON.stringify(name)};
      field.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
      return true;
    })()`,
  );
}

/** How many steps above the stand-in its pane's shell is, by the process table. */
function depthBelow(all, pid, shellPid) {
  const byPid = new Map(all.map((p) => [p.pid, p]));
  let at = byPid.get(pid);
  for (let depth = 0; at !== undefined && depth < 32; depth += 1) {
    if (at.pid === shellPid) return depth;
    at = byPid.get(at.ppid);
  }
  return null;
}

/** The pass lines the build printed: counts and durations, nothing else. */
function passes(app) {
  return consoleText(app)
    .split(/\r?\n/u)
    .map((line) => /link pass: (\d+) terminal\(s\), (\d+) session\(s\), (\d+) linked, (\d+) processes; snapshot (\d+) µs, pass (\d+) µs/u.exec(line))
    .filter(Boolean)
    .map((m) => ({ terminals: +m[1], sessions: +m[2], linked: +m[3], processes: +m[4], snapshotUs: +m[5], passUs: +m[6] }));
}

function spread(values) {
  if (values.length === 0) return null;
  const sorted = [...values].sort((a, b) => a - b);
  return { n: sorted.length, min: sorted[0], median: sorted[Math.floor(sorted.length / 2)], max: sorted.at(-1) };
}

/* ---- the run ------------------------------------------------------------- */

async function main() {
  mkdirSync(project, { recursive: true });
  mkdirSync(otherFolder, { recursive: true });
  const app = await launch('link');
  results.pid = app.pid;
  let canvas = await waitForPage(app, isCanvas);
  check('the canvas loads', canvas !== null);
  if (canvas === null) return;
  check('the canvas goes live', (await waitForLive(app, canvas)) !== null);

  // One project tab rooted at the Codex stand-in's folder, as the canvas stores a redacted
  // root; automatic projects off, so the canvas makes no tab of its own for the stand-ins.
  const tabsDoc = { v: 2, tabs: [{ id: 't1', name: 'proj', kind: 'project', root: `~\\${tag}\\proj a` }], assign: {}, active: 'all', autoProjects: false };
  await run(app, canvas, `localStorage.setItem('nazar.tabs.v1', ${JSON.stringify(JSON.stringify(tabsDoc))}); location.reload(); true`);
  await sleep(1500);
  canvas = await waitForPage(app, isCanvas);
  await waitForLive(app, canvas);

  // The module on, through the canvas's own switch — once the canvas has painted it.
  check('the canvas paints the terminals switch', await switchShown(app, canvas));
  await click(app, canvas, '#panes-toggle');
  const panes = await waitForPage(app, isPanes, 20000);
  check('the switch creates the panes page', panes !== null);
  if (panes === null) return;
  await panesReady(app, panes);
  const client = setClientSize(app.pid, SCREEN.w, SCREEN.h);
  check('the build window stays hidden, with a 1920 x 1080 client', client.clientWidth === SCREEN.w && client.clientHeight === SCREEN.h && client.visible === false, client);
  await sleep(800);

  for (const cmd of ['set_sessions', 'show_in_panes']) {
    check(`${cmd} from the panes page is refused`, refused(await call(app, panes, cmd, { sessions: [], session: 'x' })));
  }
  for (const cmd of ['pane_open', 'pane_write', 'pane_close', 'pane_context']) {
    check(`${cmd} from the canvas is still refused`, refused(await call(app, canvas, cmd, { id: 1, tab: 'all', cols: 80, rows: 24, data: 'x' })));
  }
  check('before any terminal, the shell takes no snapshot for the link', passes(app).length === 0, passes(app).length);

  /* -- 1. Claude ----------------------------------------------------------- */
  const p1 = await newTerminal(app, panes);
  const pidFileA = path.join(scratch, 'pid-a.txt');
  await write(app, panes, p1.id, `& node '${standInScript}' '${pidFileA}'\r`);
  const pidA = await waitForPidFile(pidFileA);
  check('a node typed by hand into the first pane is running', pidA !== null, { pidA });
  const all1 = processes();
  const depthA = depthBelow(all1, pidA, p1.shellPid);
  const sessionA = randomUUID();
  const t0 = Date.now();
  writeSession(pidA, { id: sessionA, cwd: path.join(scratch, 'alpha'), startedAt: Date.now() });
  const cardMs = await until(async () => ((await cardShown(app, canvas, sessionA)) ? Date.now() - t0 : null), 20000, 50);
  const paneMs = await until(async () => (/alpha/u.test((await terminalOf(app, panes, p1.key))?.session ?? '') ? Date.now() - t0 : null), 20000, 50);
  const p1Now = await terminalOf(app, panes, p1.key);
  results.claude = { depthA, cardMs, paneMs, p1Session: p1Now?.session, p1State: p1Now?.state };
  check('a node typed by hand is the session file\u2019s process, a card appears for it', cardMs !== null, results.claude);
  check('the pane it runs in wears the card\u2019s name and state', paneMs !== null && /Claude/u.test(p1Now?.session ?? '') && p1Now?.state === 'idle', results.claude);
  check('the pane\u2019s title still names its tab first', /^All/u.test((await snap(app, panes)).panes.find((p) => p.key === p1.key)?.title ?? ''), (await snap(app, panes)).panes.find((p) => p.key === p1.key)?.title);

  // A rename in the canvas reaches the pane.
  {
    const r0 = Date.now();
    const renamed = await rename(app, canvas, sessionA, 'renamed alpha');
    const ms = await until(async () => (/renamed alpha/u.test((await terminalOf(app, panes, p1.key))?.session ?? '') ? Date.now() - r0 : null), 10000, 50);
    results.claude.renameMs = ms;
    check('a rename in the canvas changes the pane\u2019s title', renamed === true && ms !== null, { renamed, ms });
  }

  // A waiting session rings the pane, and only while it waits.
  {
    const w0 = Date.now();
    writeSession(pidA, { id: sessionA, cwd: path.join(scratch, 'alpha'), status: 'waiting', startedAt: Date.now() - 5000 });
    const ringMs = await until(async () => {
      const t = await terminalOf(app, panes, p1.key);
      return t?.waitingRing === true && t.state === 'waiting' && /waiting/u.test(t.session ?? '') ? Date.now() - w0 : null;
    }, 20000, 50);
    const colour = await run(app, panes, `getComputedStyle(document.querySelector('.pane[data-key="${p1.key}"]'), '::after').borderTopColor`);
    writeSession(pidA, { id: sessionA, cwd: path.join(scratch, 'alpha'), status: 'idle', startedAt: Date.now() - 5000 });
    const offMs = await until(async () => ((await terminalOf(app, panes, p1.key))?.waitingRing === false ? Date.now() - w0 : null), 20000, 50);
    results.claude.waiting = { ringMs, colour, offMs };
    check('a waiting session rings its pane in the card\u2019s waiting colour, and the ring goes when it stops', ringMs !== null && colour === 'rgb(242, 169, 59)' && offMs !== null, results.claude.waiting);
  }

  // A second session, through `cmd /c`, in a second pane.
  const p2 = await newTerminal(app, panes);
  const pidFileB = path.join(scratch, 'pid-b.txt');
  await write(app, panes, p2.id, `cmd /c node "${standInScript}" "${pidFileB}"\r`);
  const pidB = await waitForPidFile(pidFileB);
  const depthB = depthBelow(processes(), pidB, p2.shellPid);
  const sessionB = randomUUID();
  writeSession(pidB, { id: sessionB, cwd: path.join(scratch, 'beta'), startedAt: Date.now() });
  const bLinked = await until(async () => {
    const s = await snap(app, panes);
    const one = s.terminals.find((t) => t.key === p1.key);
    const two = s.terminals.find((t) => t.key === p2.key);
    return /beta/u.test(two?.session ?? '') ? { one: one?.session, two: two?.session } : null;
  }, 20000, 50);
  results.claude.second = { depthB, ...bLinked };
  check('a second session links to its own pane and not the first', bLinked !== null && !/beta/u.test(bLinked.one ?? '') && /renamed alpha/u.test(bLinked.one ?? ''), results.claude.second);

  // A session outside every pane: an orphaned ping, whose parent has exited.
  const pidC = Number(pwsh(`(Start-Process -FilePath "$env:SystemRoot\\System32\\PING.EXE" -ArgumentList '-n','900','127.0.0.1' -WindowStyle Hidden -PassThru).Id`).trim());
  own.add(pidC);
  const sessionC = randomUUID();
  writeSession(pidC, { id: sessionC, cwd: path.join(scratch, 'gamma'), startedAt: Date.now() });
  await until(async () => cardShown(app, canvas, sessionC), 20000);
  await sleep(2500);
  {
    const s = await snap(app, panes);
    const anyGamma = s.terminals.some((t) => /gamma/u.test(t.session ?? ''));
    const revealedBefore = s.revealed;
    await doubleClickCard(app, canvas, sessionC);
    const hint = await hintText(app, canvas);
    await sleep(300);
    const after = await snap(app, panes);
    results.claude.outside = { anyGamma, links: s.links.length, hint, revealed: after.revealed - revealedBefore };
    check('a session outside every pane is not linked', !anyGamma && s.links.length === 2, results.claude.outside);
    check('its jump takes the old path: the old command answered, nothing was shown in a pane', hint !== null && /no window above this session/u.test(hint) && !saysShown(hint) && after.revealed === revealedBefore, results.claude.outside);
  }

  /* -- 2. show this pane --------------------------------------------------- */
  const showSteps = [];
  async function showStep(label, sessionId, wantKey, wantTab, via = 'dblclick') {
    const before = await callCount(app, panes);
    const offset = consoleText(app).length;
    const revealedBefore = (await snap(app, panes)).revealed;
    const j0 = Date.now();
    if (via === 'menu') await menuJump(app, canvas, sessionId);
    else await doubleClickCard(app, canvas, sessionId);
    const hint = await hintText(app, canvas);
    const s = await until(async () => {
      const now = await snap(app, panes);
      return now.revealed > revealedBefore ? now : null;
    }, 10000, 50);
    const ms = Date.now() - j0;
    // The glow, mid-pulse and after: two 750 ms pulses, then nothing.
    await sleep(250);
    const glow = { early: await glowOf(app, panes, wantKey) };
    await sleep(450);
    const after = await snap(app, panes);
    const t = after.terminals.find((x) => x.key === wantKey);
    const state = await call(app, canvas, 'get_panes');
    await sleep(900);
    glow.after = await glowOf(app, panes, wantKey);
    const step = {
      label,
      via,
      glow,
      hint,
      ms,
      view: state.value?.view,
      stored: desktopJson(app)?.panes?.view,
      shownTab: s?.shownTab ?? null,
      zoomed: after.zoomed,
      marked: s?.terminals.find((x) => x.key === wantKey)?.marked ?? null,
      active: t?.active,
      focused: t?.focused,
      canvas: await geometry(app, canvas),
      panes: await geometry(app, panes),
      pageResizes: await resizesSince(app, panes, before),
      consoleResizes: consoleText(app).slice(offset).split(/\r?\n/u).filter((l) => /resized to/u.test(l)).length,
    };
    showSteps.push(step);
    const okTab = wantTab === undefined || step.shownTab === wantTab;
    return { step, ok: saysShown(hint) && s !== null && step.marked === true && step.active === true && step.focused === true && okTab };
  }

  // From the canvas alone, with the grid's own strip on another tab.
  await click(app, canvas, '#panes-view [data-view="canvas"]');
  await until(async () => (await geometry(app, panes)).visibility === 'hidden', 10000);
  await sleep(700);
  await click(app, panes, '#tabs [data-tab="t1"]');
  await sleep(300);
  {
    const { step, ok } = await showStep('from the canvas alone', sessionA, p1.key, 'all');
    check('show this pane, from the canvas alone: the grid is shown beside it, the pane\u2019s tab comes forward, the pane is marked and has the keyboard', ok && step.view === 'split' && step.panes.visibility === 'visible' && step.canvas.visibility === 'visible' && step.panes.w === SCREEN.w / 2, step);
    check('the view change is for this run: the stored view stays the canvas', step.stored === 'canvas', step.stored);
    check('showing the hidden grid beside the canvas resized no terminal', step.pageResizes === 0 && step.consoleResizes === 0, { page: step.pageResizes, console: step.consoleResizes });
  }
  // From split, with another pane zoomed.
  {
    await run(app, panes, `document.querySelector('.pane[data-key="${p2.key}"] .pane__title').dispatchEvent(new MouseEvent('dblclick', { bubbles: true })); true`);
    const zoomed = await until(async () => ((await snap(app, panes)).zoomed === p2.key ? true : null), 5000);
    await sleep(500);
    const { step, ok } = await showStep('from split, another pane zoomed', sessionA, p1.key, 'all');
    check('show this pane, from split: no view change, and a zoom on another pane is undone', zoomed !== null && ok && step.view === 'split' && step.zoomed === null, step);
  }
  // From the grid alone.
  {
    await click(app, canvas, '#panes-view [data-view="grid"]');
    await until(async () => (await geometry(app, panes)).w === SCREEN.w, 10000);
    await sleep(700);
    const { step, ok } = await showStep('from the grid alone', sessionB, p2.key, 'all');
    check('show this pane, from the grid alone: no view change', ok && step.view === 'grid' && step.panes.w === SCREEN.w && step.pageResizes === 0, step);
    await click(app, canvas, '#panes-view [data-view="split"]');
    await until(async () => (await geometry(app, canvas)).visibility === 'visible', 10000);
    await sleep(700);
  }
  // The card menu's Go to terminal takes the same path as the double-click, and the pane
  // glows: the accent frame, two pulses, then gone.
  {
    const { step, ok } = await showStep('from split, through the card menu', sessionA, p1.key, 'all', 'menu');
    const early = step.glow.early;
    const glowing = early !== null && early.marked && early.animation === 'pane-revealed' && early.iterations === '2' && early.duration === '0.75s' && early.border === 'rgb(63, 169, 245)' && early.borderWidth === '3px' && early.shadow && early.opacity > 0.5;
    check('the card menu\u2019s go-to-terminal shows the linked pane, like the double-click', ok, step);
    check('the pane glows in the accent, pulsing twice in 1.5 s, and the glow is gone after', glowing && step.glow.after?.marked === false, step.glow);
  }
  // Less motion asked for: the same highlight, still, for as long.
  {
    await app.cdp.send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-motion', value: 'reduce' }] }, panes.session);
    const revealedBefore = (await snap(app, panes)).revealed;
    await menuJump(app, canvas, sessionB);
    await until(async () => ((await snap(app, panes)).revealed > revealedBefore ? true : null), 10000, 50);
    const early = await glowOf(app, panes, p2.key);
    await sleep(900);
    const middle = await glowOf(app, panes, p2.key);
    await sleep(900);
    const after = await glowOf(app, panes, p2.key);
    await app.cdp.send('Emulation.setEmulatedMedia', { features: [] }, panes.session);
    results.reducedMotion = { early, middle, after };
    check('with less motion asked for, the highlight holds still instead of pulsing, and goes', early?.animation === 'none' && early.opacity === 1 && early.border === 'rgb(63, 169, 245)' && middle?.marked === true && middle.opacity === 1 && after?.marked === false, results.reducedMotion);
  }
  // A session in no pane: the menu's item still takes the old jump.
  {
    const revealedBefore = (await snap(app, panes)).revealed;
    const went = await menuJump(app, canvas, sessionC);
    const hint = await hintText(app, canvas);
    await sleep(300);
    const after = await snap(app, panes);
    results.menuOutside = { went, hint, revealed: after.revealed - revealedBefore };
    check('the card menu\u2019s item on a session outside every pane takes the old jump', went === true && hint !== null && /no window above this session/u.test(hint) && !saysShown(hint) && after.revealed === revealedBefore, results.menuOutside);
  }
  results.show = showSteps;

  /* -- 3. Codex ------------------------------------------------------------ */
  {
    const bin = path.join(scratch, 'codexbin');
    mkdirSync(bin, { recursive: true });
    const codexExe = path.join(bin, 'codex.exe');
    copyFileSync(path.join(process.env.SystemRoot ?? 'C:\\Windows', 'System32', 'PING.EXE'), codexExe);
    await click(app, canvas, `.nz-tab[data-tab-id="t1"]`);
    await until(async () => ((await snap(app, panes)).shownTab === 't1' ? true : null), 10000);
    const p3 = await newTerminal(app, panes);
    const cwd = (await ask(app, panes, p3.key, p3.id, 'Write-Output ("CW" + "D=" + (Get-Location).Path)', 'CWD=([A-Za-z]:\\\\.*)$'))?.[1]?.trim();
    await write(app, panes, p3.id, `& '${codexExe}' -n 900 127.0.0.1 > $null\r`);
    const proc = await until(() => processes().find((p) => p.name.toLowerCase() === 'codex.exe' && p.ppid === p3.shellPid) ?? null, 15000, 300);
    if (proc) own.add(proc.pid);
    const createdMs = proc ? Math.floor(proc.created / 10000) - FILETIME_UNIX_MS : null;
    results.codex = { paneCwd: cwd === project ? 'the project folder' : cwd, standIn: proc ? { pid: proc.pid } : null };
    check('a codex stand-in runs in a pane opened in the project tab\u2019s folder', cwd === project && proc !== undefined && proc !== null, results.codex);
    await click(app, canvas, `.nz-tab[data-tab-id="all"]`);
    await sleep(500);

    const right = randomUUID();
    const c0 = Date.now();
    writeRollout({ id: right, cwd: project, startedAt: createdMs + 1500 });
    const linkedMs = await until(async () => (/Codex/u.test((await terminalOf(app, panes, p3.key))?.session ?? '') ? Date.now() - c0 : null), 30000, 100);
    results.codex.linkedMs = linkedMs;
    results.codex.session = (await terminalOf(app, panes, p3.key))?.session;
    check('codex: the right folder and a start inside the window link the card to the pane', linkedMs !== null && /proj a/u.test(results.codex.session ?? ''), results.codex);

    const shown = async (id) => (await call(app, canvas, 'show_in_panes', { session: id })).value?.linked;
    const wrong = randomUUID();
    writeRollout({ id: wrong, cwd: otherFolder, startedAt: createdMs + 1000 });
    const late = randomUUID();
    writeRollout({ id: late, cwd: project, startedAt: createdMs + 200_000 });
    await until(async () => (await cardShown(app, canvas, wrong)) && (await cardShown(app, canvas, late)), 30000);
    await sleep(2500);
    const afterNoise = await terminalOf(app, panes, p3.key);
    const verdicts = { wrongFolder: await shown(wrong), outsideWindow: await shown(late), right: await shown(right), pane: afterNoise?.session };
    results.codex.noise = verdicts;
    check('codex: a card in another folder is not linked', verdicts.wrongFolder === false, verdicts);
    check('codex: a card started outside the window is not linked', verdicts.outsideWindow === false, verdicts);
    check('codex: the matching card stays linked beside them, alone', verdicts.right === true && /proj a/u.test(afterNoise?.session ?? '') && !/\+\d/u.test(afterNoise?.session ?? ''), verdicts);

    // Its jump shows the pane — a Codex card had no jump at all before.
    {
      await click(app, panes, '#tabs [data-tab="all"]');
      await sleep(300);
      const { step, ok } = await showStep('a Codex card', right, p3.key, 't1');
      check('codex: its jump shows its pane, in the project tab', ok, step);
    }

    const twin = randomUUID();
    const tw0 = Date.now();
    writeRollout({ id: twin, cwd: project, startedAt: createdMs + 4000 });
    const gone = await until(async () => ((await terminalOf(app, panes, p3.key))?.session === null ? Date.now() - tw0 : null), 30000, 100);
    const both = { right: await shown(right), twin: await shown(twin), ms: gone };
    results.codex.twin = both;
    check('codex: a second matching card links neither — an unknown link is a state, not a guess', gone !== null && both.right === false && both.twin === false, both);
  }

  /* -- unlinking ------------------------------------------------------------- */
  {
    const k0 = Date.now();
    endOwn(pidA);
    const ms = await until(async () => ((await terminalOf(app, panes, p1.key))?.session === null ? Date.now() - k0 : null), 30000, 100);
    results.unlink = { killMs: ms };
    check('killing the stand-in removes its link', ms !== null, results.unlink);
  }
  {
    // N-WP28: the pane's stand-in is a live, linked session, so closing it asks first and
    // names the card; the question is answered with its own button.
    await click(app, panes, `.pane[data-key="${p2.key}"] .pane__close`);
    const asked = await until(async () => (await snap(app, panes)).asking, 10000, 50);
    results.unlink.asked = asked;
    check('closing a pane with a linked session asks first, naming its card', asked?.kind === 'close' && asked.agents.some((line) => /Claude Code/u.test(line) && /beta/u.test(line)), asked);
    const c0 = Date.now();
    await click(app, panes, '#ask-end');
    const ms = await until(async () => {
      const s = await snap(app, panes);
      return s.terminals.every((t) => t.key !== p2.key) && !s.links.some((l) => l.terminal === p2.id) ? Date.now() - c0 : null;
    }, 10000, 50);
    const answer = await call(app, canvas, 'show_in_panes', { session: sessionB });
    results.unlink.closeMs = ms;
    results.unlink.closedAnswer = answer.value;
    check('closing the pane removes its link', ms !== null && answer.ok && answer.value.linked === false, results.unlink);
  }

  /* -- 4. what a pass costs, and what was never written --------------------- */
  {
    const all = passes(app);
    const busy = all.filter((p) => p.terminals > 0 && p.sessions > 0);
    results.cost = { passes: all.length, snapshotUs: spread(busy.map((p) => p.snapshotUs)), passUs: spread(busy.map((p) => p.passUs)), processes: spread(busy.map((p) => p.processes)) };
    check('the cost of a link pass was measured', busy.length > 0, results.cost);
    const text = consoleText(app);
    // N-WP28: desktop.json now remembers each terminal's folder in `panesArrangement` — the
    // project tab's own folder, on purpose. Nothing of a session may be anywhere in the file.
    const { panesArrangement, ...rest } = desktopJson(app) ?? {};
    const config = JSON.stringify(rest);
    const arranged = JSON.stringify(panesArrangement ?? null);
    const leaked = ['alpha', 'beta', 'gamma', 'renamed', sessionA, sessionB, 'proj a'].filter((word) => text.includes(word) || config.includes(word));
    const inArrangement = ['alpha', 'beta', 'gamma', 'renamed', sessionA, sessionB].filter((word) => arranged.includes(word));
    check('no name, session id or folder reached the build\u2019s console or desktop.json', leaked.length === 0 && inArrangement.length === 0, { leaked, inArrangement });
  }
}

/* ---- the release build ----------------------------------------------------- */

/** What a release build can be asked: the link and *show this pane* work, and no hook exists. */
async function releaseCheck() {
  const app = await launch('release');
  results.release = { pid: app.pid };
  const canvas = await waitForPage(app, isCanvas);
  check('release: the canvas loads', canvas !== null);
  if (canvas === null) return;
  await waitForLive(app, canvas);
  check('release: the canvas paints the terminals switch', await switchShown(app, canvas));
  await click(app, canvas, '#panes-toggle');
  const panes = await waitForPage(app, isPanes, 20000);
  check('release: the switch creates the panes page', panes !== null);
  if (panes === null) return;
  await panesReady(app, panes);
  check('release: the panes page has no acceptance hook', (await run(app, panes, 'typeof window.__nazarPanes')) === 'undefined');
  await run(app, panes, `document.getElementById('new').click(); true`);
  const id = await until(async () => {
    const meta = await run(app, panes, `document.querySelector('.pane .pane__meta')?.textContent ?? ''`);
    const found = /#(\d+)/u.exec(meta);
    return found ? Number(found[1]) : null;
  }, 20000);
  await sleep(2500);
  const pidFile = path.join(scratch, 'pid-release.txt');
  await call(app, panes, 'pane_write', { id, data: `& node '${standInScript}' '${pidFile}'\r` });
  const pid = await waitForPidFile(pidFile);
  const session = randomUUID();
  writeSession(pid, { id: session, cwd: path.join(scratch, 'delta'), startedAt: Date.now() });
  const drawn = await until(async () => {
    const text = await run(app, panes, `document.querySelector('.pane .pane__session')?.hidden === false ? document.querySelector('.pane .pane__session').textContent : null`);
    return text && /delta/u.test(text) ? text : null;
  }, 20000, 100);
  results.release.drawn = drawn;
  check('release: a node typed into a pane is linked, and the pane wears its card\u2019s name', drawn !== null, drawn);
  const answer = await call(app, canvas, 'show_in_panes', { session });
  const missing = await call(app, canvas, 'show_in_panes', { session: randomUUID() });
  results.release.show = { linked: answer.value, unknown: missing.value };
  check('release: show_in_panes answers linked for it and not linked for a session nobody runs', answer.ok && answer.value.linked === true && missing.ok && missing.value.linked === false, results.release.show);
  endOwn(pid);
  await run(app, panes, `document.querySelector('.pane__close').click(); true`);
  await sleep(800);
}

try {
  if (releaseMode) await releaseCheck();
  else await main();
} catch (error) {
  check('the script ran to the end', false, String(error?.stack ?? error));
} finally {
  for (const app of started) {
    try {
      app.cdp.close();
    } catch {}
    endOwn(app.pid);
  }
  for (const pid of own) if (exists(pid)) endOwn(pid);
  await sleep(1200);
  results.leftRunning = [...own].filter((pid) => exists(pid));
  rmSync(underHome, { recursive: true, force: true });
  results.cleanedUp = !existsSync(underHome);
  try {
    rmSync(scratch, { recursive: true, force: true });
  } catch {}
  results.scratchRemoved = !existsSync(scratch);
}

results.passed = results.checks.length - failed;
results.failed = failed;
console.log(JSON.stringify(results, null, 2));
process.exit(failed === 0 ? 0 : 1);
