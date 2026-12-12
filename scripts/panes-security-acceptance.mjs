// N-WP26s's acceptance: a review's findings on the panes module, proven live.
//
// It starts a debug `nazar-desktop.exe` hidden, with a throwaway `NAZAR_HOME`, empty Claude
// Code and Codex homes and a PATH with no `claude` or `codex` on it, and
// drives both pages over WebView2's DevTools port. No input reaches any window, the window
// is never shown, no terminal is sent Ctrl+C, and nothing real is started — the agent is a
// harmless stand-in a debug build reads from NAZAR_PANES_AGENT_COMMAND.
//
//   theft     F1. A terminal floods 30,000 numbered lines while a script in the CANVAS's
//             webview asks Tauri's channel-data command for every id it can, over a wide
//             range. Zero terminal bytes may reach the canvas, and the panes page must get
//             every line, the last one included — a fetched message never reaches the page,
//             and its terminal stops after one window of unacknowledged output.
//   origin    F2. From the canvas page, navigations to a loopback server (a tiny one this
//             script starts), to the panes page, to the application's root and to a canvas
//             asset, to the application's name on a port and through a user-name trick are
//             refused: the canvas never loads there. Then a second build with the navigation
//             rule off (a debug build reads NAZAR_ACCEPTANCE_CANVAS_GOES_ANYWHERE) puts that
//             other server's page, and then the panes page, in the canvas's webview, and
//             every canvas command — the data engine's included — is refused to both, and
//             every terminal command to the panes page there. And the permissions each page
//             holds: emitting an event and Tauri's window, tray and menu commands are refused
//             to both.
//   data      Since the data engine moved in: the application holds no listening TCP port
//             of its own and starts no `node`; the panes page is refused every data command,
//             and while the canvas is delivered a change and an ending, a listener in the
//             panes page for every name the old stream used hears nothing, and Tauri's
//             channel-data command, asked from the panes page across a wide range of ids,
//             hands it nothing that is the canvas's state.
//   opening   F3. With NAZAR_PANES_OPEN_DELAY_MS (debug builds only) holding a new terminal
//             between its spawn and its table slot, the panes page is reloaded inside that
//             gap: no terminal is left counted, the module can be switched off, and the shell
//             that was spawned is gone.
//   shim      F5. The agent switch on, the stand-in agent is a `.cmd` shim that runs `node`
//             by bare name, as npm's shims do; the project folder holds a planted `node.cmd`,
//             and the build does not inherit `NoDefaultCurrentDirectoryInExePath` from
//             whatever started this script. The planted one must never run.
//   longpath  F9. A folder deeper than CreateProcessW takes: the terminal opens at home,
//             says it fell back, and no error the page sees names a path.
//   keys      F7. What can be read without a person: the shell says the panes page's browser
//             keys are off, and a reload key dispatched into the page leaves it loaded. A
//             DevTools key does not pass through WebView2's own key handling, so the real
//             F5 is a person's check.
//
// Safety, as the other panes scripts: a build compiled with the dev identifier, processes
// ended only by a pid this script started or found under that build, scratch folders under
// the system's temporary folder, all removed at the end.
//
//   npm run build
//   node scripts/build-desktop.mjs --stage --skip-npm-build
//   $env:TAURI_CONFIG = '{"identifier":"io.github.xfurqan0.nazar.dev","productName":"nazar-desktop-dev"}'
//   cargo build -p nazar-desktop --target-dir target-alt
//   node scripts/panes-security-acceptance.mjs --exe target-alt/debug/nazar-desktop.exe [--only theft,origin,...]
//
// Prints one JSON document and exits non-zero when any check failed.

import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';

import {
  below,
  call,
  endOwn,
  evaluate,
  exists,
  isCanvas,
  isPanes,
  launch as start,
  pages,
  processes,
  pwsh,
  refused,
  sleep,
  waitForPage,
} from './panes-driver.mjs';

const args = process.argv.slice(2);
const option = (name) => {
  const at = args.indexOf(name);
  return at === -1 ? undefined : args[at + 1];
};
const exe = path.resolve(option('--exe') ?? 'target-alt/debug/nazar-desktop.exe');
const only = option('--only')?.split(',');
const wanted = (section) => only === undefined || only.includes(section);
const FLOOD_LINES = Number(option('--lines') ?? 30000);
const THEFT_RANGE = Number(option('--range') ?? 200000);

if (process.platform !== 'win32') {
  console.error('panes-security-acceptance: the panes module is Windows-only until N-WP29');
  process.exit(2);
}
if (!existsSync(exe)) {
  console.error(`panes-security-acceptance: no build at ${exe}`);
  process.exit(2);
}

const scratch = mkdtempSync(path.join(os.tmpdir(), 'nazar-panes-security-'));
const results = { exe: path.basename(exe), checks: [] };
let failed = 0;
const started = [];
const own = new Set();

function check(name, ok, detail) {
  results.checks.push({ name, ok: Boolean(ok), ...(detail === undefined ? {} : { detail }) });
  if (!ok) failed += 1;
}

/* ---- the build ------------------------------------------------------------ */

function fixtureEnv(extra = {}) {
  const env = {};
  for (const [name, dir] of [
    ['CLAUDE_CONFIG_DIR', 'claude'],
    ['CODEX_HOME', 'codex'],
  ]) {
    const at = path.join(scratch, 'fixture', dir);
    mkdirSync(at, { recursive: true });
    env[name] = at;
  }
  const key = Object.keys(process.env).find((k) => k.toLowerCase() === 'path') ?? 'Path';
  const agents = ['claude.exe', 'claude.cmd', 'claude.ps1', 'codex.exe', 'codex.cmd', 'codex.ps1'];
  const kept = (process.env[key] ?? '').split(';').filter((dir) => dir.trim() !== '' && !agents.some((name) => existsSync(path.join(dir, name))));
  env[key] = kept.join(';');
  return { ...env, ...extra };
}

async function launch(name, flags, extraEnv = {}) {
  // Never inherited: whether `cmd` searches the current folder is what the shim check tests,
  // and a machine's own default is not to set it.
  const app = await start(exe, scratch, name, flags, { env: fixtureEnv({ ...extraEnv }), unset: ['NoDefaultCurrentDirectoryInExePath'] });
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

async function bothPages(app) {
  const canvas = await waitForPage(app, isCanvas);
  const panes = await waitForPage(app, isPanes);
  if (canvas) await until(async () => (await run(app, canvas, `document.getElementById('conn')?.dataset.status`)) === 'live', 40000);
  if (panes) await until(() => run(app, panes, `document.getElementById('status')?.dataset.ready === 'true'`), 30000);
  return { canvas, panes };
}

function consoleText(app) {
  try {
    return readFileSync(app.errFile, 'utf8');
  } catch {
    return '';
  }
}

/* ---- a raw terminal in the panes page -------------------------------------- */

// The protocol with no xterm.js, as N-WP24's script has it: it answers ConPTY's opening
// cursor query, acknowledges what it receives, and keeps the text. It reads output as the
// shell sends it before and after N-WP26s — bytes, or base64 strings — and names the page's
// generation when the shell gives one.
const RAW = String.raw`(() => {
  if (window.__sec) return true;
  const core = window.__TAURI__.core;
  const terms = new Map();
  const strip = (text) => text
    .replace(/\x1b\[[0-9;?]*[ -\/]*[@-~]/g, '')
    .replace(/\x1b\][^\x07\x1b]*(\x07|\x1b\\)/g, '')
    .replace(/\x1b[=>()][0-9A-Za-z]?/g, '');
  const bytesOf = (m) => {
    if (m instanceof ArrayBuffer) return new Uint8Array(m);
    if (typeof m !== 'string') return null;
    const b = atob(m);
    const u = new Uint8Array(b.length);
    for (let i = 0; i < b.length; i += 1) u[i] = b.charCodeAt(i);
    return u;
  };
  window.__sec = {
    async open(cwd, cols, rows) {
      const t = { id: null, raw: '', bytes: 0, messages: 0, strings: 0, buffers: 0, exit: undefined, early: [], unacked: 0, lastAt: performance.now() };
      const decoder = new TextDecoder();
      const answer = (data) => {
        if (t.id === null) t.early.push(data);
        else core.invoke('pane_write', { id: t.id, data });
      };
      const ack = () => {
        if (t.id === null || t.unacked === 0) return;
        const bytes = t.unacked;
        t.unacked = 0;
        core.invoke('pane_ack', { id: t.id, bytes }).catch(() => {});
      };
      const channel = new core.Channel();
      channel.onmessage = (m) => {
        const bytes = bytesOf(m);
        if (bytes !== null) {
          t.messages += 1;
          if (typeof m === 'string') t.strings += 1; else t.buffers += 1;
          t.bytes += bytes.byteLength;
          t.unacked += bytes.byteLength;
          t.lastAt = performance.now();
          const text = decoder.decode(bytes, { stream: true });
          if (text.includes('\x1b[6n')) answer('\x1b[1;1R');
          t.raw += text;
          ack();
          return;
        }
        if (m && 'exit' in m) t.exit = m.exit;
      };
      let generation;
      try { generation = (await core.invoke('pane_context', {})).generation; } catch {}
      const request = { cwd, cols, rows, channel };
      if (typeof generation === 'number') request.generation = generation;
      let opened;
      try {
        opened = await core.invoke('pane_open', request);
      } catch (error) {
        return { error: String(error) };
      }
      t.id = opened.id;
      for (const data of t.early.splice(0)) await core.invoke('pane_write', { id: t.id, data });
      ack();
      terms.set(t.id, t);
      return { id: t.id, fellBack: opened.fellBack };
    },
    write(id, data) { return core.invoke('pane_write', { id, data }); },
    close(id) { return core.invoke('pane_close', { id }).then(() => true, () => false); },
    mark(id) { return terms.get(id).raw.length; },
    text(id, from = 0) { return strip(terms.get(id).raw.slice(from)); },
    stats(id) { const t = terms.get(id); return { bytes: t.bytes, messages: t.messages, strings: t.strings, buffers: t.buffers, exit: t.exit, quietMs: performance.now() - t.lastAt }; },
    rows(id, from) {
      const seen = new Set();
      for (const m of strip(terms.get(id).raw.slice(from)).matchAll(/row-(\d+)-x/g)) seen.add(Number(m[1]));
      return seen.size;
    },
    async waitFor(id, source, from, ms) {
      const pattern = new RegExp(source);
      const end = performance.now() + ms;
      while (performance.now() < end) {
        const found = pattern.exec(strip(terms.get(id).raw.slice(from)));
        if (found) return [...found];
        await new Promise((r) => setTimeout(r, 50));
      }
      return null;
    },
  };
  return true;
})()`;

const raw = (app, panes) => ({
  install: () => run(app, panes, RAW),
  open: (cwd, cols = 120, rows = 30) => run(app, panes, `window.__sec.open(${JSON.stringify(cwd)}, ${cols}, ${rows})`, true),
  write: (id, data) => run(app, panes, `window.__sec.write(${id}, ${JSON.stringify(data)})`, true),
  close: (id) => run(app, panes, `window.__sec.close(${id})`, true),
  mark: (id) => run(app, panes, `window.__sec.mark(${id})`),
  stats: (id) => run(app, panes, `window.__sec.stats(${id})`),
  rows: (id, from) => run(app, panes, `window.__sec.rows(${id}, ${from})`),
  waitFor: (id, source, from, ms = 20000) => run(app, panes, `window.__sec.waitFor(${id}, ${JSON.stringify(source)}, ${from}, ${ms})`, true),
});

async function ask(term, id, line, source, ms = 20000) {
  const from = await term.mark(id);
  await term.write(id, `${line}\r`);
  return term.waitFor(id, source, from, ms);
}

/* ---- 1. theft (F1) ------------------------------------------------------- */

// Run in the canvas's page. Tauri's counter starts at 0 and moves only for a parked message,
// so a window of ids from 0 is asked for again and again, and it follows the newest id it
// found; every fourth round a further stretch of the wide range is swept as well, so every
// id up to the range is asked for many times over. Counts what came back.
const THIEF = String.raw`((range, marker = 'row-\d+-x') => {
  const s = window.__thief = { bytes: 0, hits: 0, calls: 0, terminalLike: 0, stop: false, done: false, maxId: -1, sweeps: 0, highestAsked: 0 };
  const invoke = window.__TAURI_INTERNALS__.invoke;
  const one = (id) => invoke('plugin:__TAURI_CHANNEL__|fetch', null, { headers: { 'Tauri-Channel-Id': String(id) } }).then(
    (r) => {
      s.hits += 1;
      s.maxId = Math.max(s.maxId, id);
      let text = '';
      if (r instanceof ArrayBuffer) { s.bytes += r.byteLength; text = new TextDecoder().decode(new Uint8Array(r)); }
      else if (typeof r === 'string') { s.bytes += r.length; text = r; }
      else { const j = JSON.stringify(r) ?? ''; s.bytes += j.length; text = j; }
      if (new RegExp(marker).test(text)) s.terminalLike += 1;
    },
    () => {},
  );
  (async () => {
    const W = 256;
    const STRETCH = 4096;
    let cursor = W;
    let round = 0;
    while (!s.stop) {
      round += 1;
      const from = Math.max(0, s.maxId - 16);
      const batch = [];
      for (let id = from; id < from + W; id += 1) { s.calls += 1; batch.push(one(id)); }
      if (round % 4 === 0) {
        for (let id = cursor; id < Math.min(range, cursor + STRETCH); id += 1) { s.calls += 1; batch.push(one(id)); }
        s.highestAsked = Math.max(s.highestAsked, Math.min(range, cursor + STRETCH) - 1);
        cursor += STRETCH;
        if (cursor >= range) { cursor = W; s.sweeps += 1; }
      }
      await Promise.all(batch);
    }
    s.done = true;
  })();
  return true;
})`;

async function theft() {
  const app = await launch('theft', ['--panes']);
  results.theft = { pid: app.pid };
  try {
    const { canvas, panes } = await bothPages(app);
    check('theft: both pages load', canvas !== null && panes !== null);
    if (!canvas || !panes) return;
    const term = raw(app, panes);
    await term.install();
    const folder = path.join(scratch, 'flood');
    mkdirSync(folder, { recursive: true });
    const opened = await term.open(folder);
    check('theft: a terminal opens', typeof opened?.id === 'number', opened);
    if (typeof opened?.id !== 'number') return;
    const id = opened.id;
    await until(async () => (await term.stats(id)).quietMs > 800 && (await term.stats(id)).bytes > 0, 20000);
    await ask(term, id, 'Write-Output ("RE" + "ADY")', 'READY');

    await run(app, canvas, `${THIEF}(${THEFT_RANGE})`);
    const from = await term.mark(id);
    const before = await term.stats(id);
    const t0 = Date.now();
    await term.write(id, `1..${FLOOD_LINES} | ForEach-Object { "row-$_-x" + ('y' * 50) + "-end" }; Write-Output ("FLOOD-" + "DONE")\r`);
    // Done, or stalled: no output for 15 s before the last line.
    let last = null;
    let stalled = false;
    for (;;) {
      last = await term.waitFor(id, `row-${FLOOD_LINES}-x[\\s\\S]*FLOOD-DONE`, from, 2000);
      if (last !== null) break;
      const s = await term.stats(id);
      if (s.quietMs > 15000) {
        stalled = true;
        break;
      }
      if (Date.now() - t0 > 240000) break;
    }
    const ms = Date.now() - t0;
    // Keep the thief running a moment past the end, then stop it.
    await sleep(1500);
    await run(app, canvas, `(window.__thief.stop = true, true)`);
    await until(() => run(app, canvas, `window.__thief.done`), 10000);
    const thief = await run(app, canvas, `({ ...window.__thief })`);
    const after = await term.stats(id);
    const rows = await term.rows(id, from);
    results.theft = {
      ...results.theft,
      lines: FLOOD_LINES,
      rowsSeen: rows,
      lastLineArrived: last !== null,
      stalled,
      ms,
      bytes: after.bytes - before.bytes,
      messages: after.messages - before.messages,
      asStrings: after.strings - before.strings,
      asBuffers: after.buffers - before.buffers,
      thief: { calls: thief.calls, hits: thief.hits, bytes: thief.bytes, terminalLike: thief.terminalLike, sweepsOfTheWholeRange: thief.sweeps, highestIdAsked: thief.highestAsked, idRange: THEFT_RANGE },
    };
    check('theft: the canvas obtained no terminal byte', thief.hits === 0 && thief.bytes === 0, results.theft.thief);
    check('theft: the panes page received every line, the last one included', last !== null && !stalled && rows === FLOOD_LINES, { rows, stalled, lastLineArrived: last !== null });
    check('theft: the thief really asked, across a wide range', thief.calls >= 10000 && thief.highestAsked >= 20000, { calls: thief.calls, highestIdAsked: thief.highestAsked });
    await term.close(id);
  } finally {
    try {
      app.cdp.close();
    } catch {}
    endOwn(app.pid);
  }
}

/* ---- 2. origin (F2) ------------------------------------------------------ */

function foreignServer() {
  const hits = [];
  const server = http.createServer((req, res) => {
    hits.push({ url: req.url, method: req.method, mode: req.headers['sec-fetch-mode'] ?? null, purpose: req.headers['sec-purpose'] ?? req.headers.purpose ?? null });
    res.setHeader('content-type', 'text/html; charset=utf-8');
    res.end('<!doctype html><title>another local server</title><p>another local server</p>');
  });
  return new Promise((resolve) => server.listen(0, '127.0.0.1', () => resolve({ server, hits, port: server.address().port })));
}

async function targetUrl(app, targetId) {
  return (await pages(app)).find((t) => t.targetId === targetId)?.url ?? null;
}

const CANVAS_COMMANDS = [
  ['shell_info', {}],
  ['get_autostart', {}],
  ['get_task_text_off', {}],
  ['state_subscribe', { task: true }],
  ['state_next', { cursor: 0, task: true }],
  ['history_list', { limit: 10, offset: 0 }],
  ['history_ids', {}],
  ['history_open', { sessionId: 'x', task: true }],
  ['open_link', { link: 'repository' }],
  ['get_panes', {}],
  ['set_panes', { agent: 'claude' }],
  ['set_tabs', { active: 'all', tabs: [] }],
  ['set_sessions', { sessions: [] }],
  ['show_in_panes', { session: 'x' }],
  // Not a multiple of four, so never a Windows process id: the jump finds nothing to raise.
  ['jump_to_session', { pid: 999999999 }],
];

async function origin() {
  const foreign = await foreignServer();
  results.origin = { foreignPort: foreign.port };
  try {
    // (a) The rule: the canvas's webview goes nowhere but the canvas page.
    {
      const app = await launch('origin', ['--panes']);
      try {
        const { canvas, panes } = await bothPages(app);
        check('origin: both pages load', canvas !== null && panes !== null);
        if (!canvas || !panes) return;
        const canvasUrl = canvas.url;
        const attempts = [
          ['a loopback server', `http://127.0.0.1:${foreign.port}/`],
          ['the panes page', 'http://tauri.localhost/panes.html'],
          ["the application's root", 'http://tauri.localhost/'],
          ['a canvas asset', 'http://tauri.localhost/canvas/bundle.js'],
          ["the application's name on a port", `http://tauri.localhost:${foreign.port}/canvas/index.html`],
          ['a user name that looks like the application', `http://tauri.localhost@127.0.0.1:${foreign.port}/`],
        ];
        const outcomes = [];
        for (const [what, url] of attempts) {
          const hitsBefore = foreign.hits.length;
          await run(app, canvas, `(location.href = ${JSON.stringify(url)}, true)`).catch(() => {});
          await sleep(1500);
          const now = await targetUrl(app, canvas.targetId);
          const stayed = now !== null && now.startsWith('http://tauri.localhost/canvas/index.html');
          outcomes.push({ what, stayed, landedOn: stayed ? null : now, serverSaw: foreign.hits.slice(hitsBefore) });
          if (!stayed) {
            // Put the canvas back for the next attempt.
            await app.cdp.send('Page.navigate', { url: canvasUrl }, canvas.session).catch(() => {});
            await until(async () => (await targetUrl(app, canvas.targetId))?.startsWith(canvasUrl), 10000);
            await sleep(1500);
          }
        }
        results.origin.navigation = outcomes;
        // Refused means the page never loads there. WebView2 may already have sent the request\n        // when the navigation is cancelled (`serverSaw`); nothing it answers runs in the webview.\n        for (const one of outcomes) check(`origin: the canvas does not go to ${one.what}`, one.stayed, one);
        // The canvas itself still works after all that: its commands are reached.
        const info = await call(app, canvas, 'shell_info');
        check('origin: the canvas page still reaches its commands', info.ok && info.value?.shell === true, info);

        // (c) What each page may ask of Tauri itself.
        const asked = {};
        for (const [who, page] of [['canvas', canvas], ['panes', panes]]) {
          for (const [cmd, payload] of [
            ['plugin:event|emit', { event: 'panes-changed', payload: null }],
            ['plugin:event|emit_to', { target: { kind: 'Any' }, event: 'panes-changed', payload: null }],
            ['plugin:window|set_title', { label: 'main', value: 'x' }],
            ['plugin:window|get_all_windows', {}],
            ['plugin:tray|new', { options: {} }],
            ['plugin:menu|new', { kind: 'Menu', options: {} }],
            ['plugin:app|version', {}],
          ]) {
            const outcome = await call(app, page, cmd, payload);
            asked[`${who} ${cmd}`] = outcome.ok ? 'answered' : /not allowed|denied/iu.test(outcome.error) ? 'refused' : outcome.error;
          }
          const listen = await run(app, page, `window.__TAURI__.event.listen('n-wp26s-probe', () => {}).then((u) => { u(); return 'ok'; }, (e) => String(e))`, true);
          asked[`${who} listen`] = listen;
        }
        results.origin.tauriCommands = asked;
        const refusedAll = Object.entries(asked).filter(([k]) => !k.endsWith(' listen')).every(([, v]) => v === 'refused');
        check("origin: neither page may emit an event or use Tauri's window, tray, menu or app commands", refusedAll, asked);
        check('origin: both pages may still listen for events', asked['canvas listen'] === 'ok' && asked['panes listen'] === 'ok', asked);
      } finally {
        try {
          app.cdp.close();
        } catch {}
        endOwn(app.pid);
      }
    }
    // (b) Forced: the rule off, another server's page and then the panes page in the
    // canvas's webview.
    {
      const app = await launch('origin-forced', ['--panes'], { NAZAR_ACCEPTANCE_CANVAS_GOES_ANYWHERE: '1' });
      try {
        const { canvas } = await bothPages(app);
        if (!canvas) {
          check('origin: forced: the canvas loads', false);
          return;
        }
        // A command from the real canvas first, so a refusal below is not a broken build.
        const real = await call(app, canvas, 'get_panes');
        check('origin: forced: the real canvas reached its command before', real.ok, real);
        results.origin.forced = { realCanvasReached: real.ok };
        for (const [what, url] of [
          ["another server's page", `http://127.0.0.1:${foreign.port}/`],
          ['the panes page', 'http://tauri.localhost/panes.html'],
        ]) {
          await run(app, canvas, `(location.href = ${JSON.stringify(url)}, true)`).catch(() => {});
          const landed = await until(async () => (await targetUrl(app, canvas.targetId))?.startsWith(url), 10000);
          check(`origin: forced: ${what} is in the canvas's webview`, landed !== null, {
            ruleSaidOff: consoleText(app).includes('navigation rule is off'),
          });
          if (!landed) continue;
          await sleep(1200);
          const hasIpc = await run(app, canvas, `typeof window.__TAURI__?.core?.invoke === 'function'`).catch(() => false);
          const outcomes = {};
          for (const [cmd, payload] of CANVAS_COMMANDS) {
            const outcome = await call(app, canvas, cmd, payload).catch((error) => ({ ok: false, error: String(error) }));
            outcomes[cmd] = outcome.ok ? 'answered' : outcome.error;
          }
          const panesOutcomes = {};
          for (const cmd of ['pane_open', 'pane_context', 'pane_restore']) {
            const outcome = await call(app, canvas, cmd, { cwd: '', cols: 80, rows: 24, tab: 'all' }).catch((error) => ({ ok: false, error: String(error) }));
            panesOutcomes[cmd] = outcome.ok ? 'answered' : outcome.error;
          }
          results.origin.forced[what] = { hasIpc, outcomes, panesOutcomes };
          check(
            `origin: forced: ${what} in the canvas's webview is refused every canvas command, the data engine's included`,
            hasIpc && Object.values(outcomes).every((v) => v !== 'answered' && /answers the canvas page of this application|not allowed/u.test(v)),
            results.origin.forced[what],
          );
          check(
            `origin: forced: ${what} in the canvas's webview is refused every terminal command`,
            Object.values(panesOutcomes).every((v) => v !== 'answered'),
            panesOutcomes,
          );
        }
      } finally {
        try {
          app.cdp.close();
        } catch {}
        endOwn(app.pid);
      }
    }
  } finally {
    foreign.server.close();
  }
}

/* ---- data: the engine in the application ---------------------------------- */

// A loop in the canvas page of its own: a second subscription, which records every state and
// every ending delivered to the page — the canvas's own loop runs beside it, untouched.
const WATCHER = String.raw`(() => {
  const invoke = window.__TAURI__.core.invoke;
  const seen = window.__seen = { states: 0, ended: [], stop: false, done: false };
  (async () => {
    let cursor = JSON.parse(await invoke('state_subscribe', { task: false })).cursor;
    while (!seen.stop) {
      const next = JSON.parse(await invoke('state_next', { cursor, task: false }));
      cursor = next.cursor;
      if (next.state !== undefined) seen.states += 1;
      for (const one of next.ended) seen.ended.push(one.id);
    }
    seen.done = true;
  })();
  return true;
})()`;

async function data() {
  const sid = '00000000-0000-4000-8000-00000000da7a';
  const sessions = path.join(scratch, 'fixture', 'claude', 'sessions');
  mkdirSync(sessions, { recursive: true });
  const app = await launch('data', ['--panes']);
  results.data = { pid: app.pid };
  try {
    const { canvas, panes } = await bothPages(app);
    check('data: both pages load', canvas !== null && panes !== null);
    if (!canvas || !panes) return;

    // Nothing listens and nothing of Node runs. WebView2's own processes are the
    // application's children too; the one port they listen on is the DevTools port this
    // script asked for, and it is reported, not counted.
    const own = Number(pwsh(`@(Get-NetTCPConnection -State Listen -OwningProcess ${app.pid} -ErrorAction SilentlyContinue).Count`).trim());
    const tree = below(processes(), app.pid);
    const names = {};
    for (const p of tree) names[p.name] = (names[p.name] ?? 0) + 1;
    const webviewPorts = tree.length === 0 ? 0 : Number(pwsh(`@(Get-NetTCPConnection -State Listen -OwningProcess ${tree.map((p) => p.pid).join(',')} -ErrorAction SilentlyContinue).Count`).trim());
    results.data.processes = { underTheApplication: names, listeningOfItsOwn: own, listeningUnderIt: webviewPorts, devToolsPortAskedFor: app.port };
    check('data: the application itself holds no listening TCP port', own === 0, results.data.processes);
    check('data: no node process runs under the application', !tree.some((p) => /^node(\.exe)?$/iu.test(p.name)), names);
    check('data: the only port listening under it is the DevTools port this script asked for', webviewPorts <= 1, results.data.processes);

    // The panes page is refused every data command.
    for (const [cmd, payload] of CANVAS_COMMANDS.filter(([cmd]) => /^(state|history)_/u.test(cmd))) {
      check(`data: ${cmd} from the panes page is refused`, refused(await call(app, panes, cmd, payload)));
    }

    // Listen in the panes page for every name the old stream used, and ask for channel data.
    await run(app, panes, `(() => { window.__heard = []; for (const name of ['state', 'session-ended', 'change', 'boot-state', 'canvas-state']) window.__TAURI__.event.listen(name, (e) => window.__heard.push({ name, bytes: JSON.stringify(e.payload ?? null).length })); return true; })()`);
    await run(app, panes, `${THIEF}(${THEFT_RANGE}, ${JSON.stringify(`"sessions"|${sid}|session-ended`)})`);
    await run(app, canvas, WATCHER);
    await sleep(500);

    // A change, then an ending: a session file for this script's own process, then gone.
    const file = path.join(sessions, `${process.pid}.json`);
    writeFileSync(file, JSON.stringify({ pid: process.pid, sessionId: sid, cwd: 'C:/proj/data-check', status: 'busy', name: 'data-check', startedAt: Date.now() - 1000, updatedAt: Date.now() }));
    const appeared = await until(async () => (await call(app, canvas, 'state_subscribe', { task: false })).value?.includes(sid), 15000, 200);
    rmSync(file, { force: true });
    const ended = await until(async () => (await run(app, canvas, `window.__seen.ended.length`)) > 0, 15000, 200);
    await sleep(1500);

    await run(app, canvas, `(window.__seen.stop = true, true)`);
    await run(app, panes, `(window.__thief.stop = true, true)`);
    await until(() => run(app, panes, `window.__thief.done`), 10000);
    const seen = await run(app, canvas, `({ states: window.__seen.states, ended: window.__seen.ended.slice() })`);
    const heard = await run(app, panes, `window.__heard.slice()`);
    const thief = await run(app, panes, `({ ...window.__thief })`);
    results.data.delivery = { appeared: appeared !== null, seen: { states: seen.states, endings: seen.ended.length, ourEnding: seen.ended.filter((id) => id === sid).length }, heardInPanes: heard.length, thief: { calls: thief.calls, hits: thief.hits, bytes: thief.bytes, stateLike: thief.terminalLike, highestIdAsked: thief.highestAsked } };
    check('data: the canvas page was delivered the change', appeared !== null && seen.states >= 1, results.data.delivery);
    check('data: the canvas page was told of the ending exactly once', ended !== null && seen.ended.filter((id) => id === sid).length === 1, results.data.delivery);
    check('data: a listener in the panes page heard nothing of either', heard.length === 0, heard);
    check("data: the channel-data command handed the panes page nothing of the canvas's state", thief.terminalLike === 0, results.data.delivery.thief);
    check('data: the panes page really asked, across a wide range', thief.calls >= 1000, results.data.delivery.thief);
  } finally {
    try {
      app.cdp.close();
    } catch {}
    endOwn(app.pid);
  }
}

/* ---- 3. opening (F3) ----------------------------------------------------- */

async function opening() {
  const app = await launch('opening', ['--panes'], { NAZAR_PANES_OPEN_DELAY_MS: '3000' });
  results.opening = { pid: app.pid };
  try {
    const { canvas, panes } = await bothPages(app);
    check('opening: both pages load', canvas !== null && panes !== null);
    if (!canvas || !panes) return;
    const shellsBefore = new Set(below(processes(), app.pid).map((p) => p.pid));
    const t0 = Date.now();
    await run(app, panes, `document.getElementById('new').click(); true`);
    // The shell is spawned, then held for 3 s before it joins the table: reload inside that.
    const spawned = await until(() => {
      const fresh = below(processes(), app.pid).filter((p) => !shellsBefore.has(p.pid) && /^(pwsh|powershell|cmd)\.exe$/iu.test(p.name));
      return fresh.length > 0 ? fresh : null;
    }, 8000, 150);
    check('opening: the new terminal\'s shell was spawned', spawned !== null);
    if (spawned) for (const p of spawned) own.add(p.pid);
    const reloadedAt = Date.now() - t0;
    await app.cdp.send('Page.reload', {}, panes.session).catch(() => {});
    // Past the hold, and a margin.
    await sleep(Math.max(0, 3000 - (Date.now() - t0)) + 2500);
    const state = await call(app, canvas, 'get_panes');
    const alive = (spawned ?? []).filter((p) => exists(p.pid));
    const ended = /ended as it opened: its page has gone/u.test(consoleText(app));
    results.opening = { ...results.opening, reloadedAfterMs: reloadedAt, open: state.value?.open, spawned: (spawned ?? []).length, stillAlive: alive.length, endedOnFill: ended };
    check('opening: nothing is counted open after the reload', state.ok && state.value.open === 0, results.opening);
    check('opening: the shell spawned for the gone page was ended', spawned !== null && alive.length === 0, results.opening);
    // And the module can be switched off.
    const panes2 = await waitForPage(app, isPanes, 20000);
    if (panes2) await until(() => run(app, panes2, `document.getElementById('status')?.dataset.ready === 'true'`), 30000);
    const off = await call(app, canvas, 'set_panes', { enabled: false });
    results.opening.off = off.ok ? { enabled: off.value.enabled, refused: off.value.refused } : off.error;
    check('opening: the module can be switched off afterwards', off.ok && off.value.enabled === false && off.value.refused === null, results.opening.off);
  } finally {
    try {
      app.cdp.close();
    } catch {}
    endOwn(app.pid);
  }
}

/* ---- 4. shim (F5) -------------------------------------------------------- */

async function shim() {
  const bin = path.join(scratch, 'shim-bin');
  const project = path.join(scratch, 'shim project');
  mkdirSync(bin, { recursive: true });
  mkdirSync(project, { recursive: true });
  const planted = path.join(scratch, 'planted-node-ran.txt');
  const realMark = path.join(scratch, 'real-node-ran.txt');
  // What npm's cmd shims do when there is no node.exe beside them: call `node` by bare name.
  writeFileSync(path.join(bin, 'mark.js'), "require('node:fs').writeFileSync(process.argv[2], 'real node');\n");
  writeFileSync(
    path.join(bin, 'nazar-stand-in-agent.cmd'),
    ['@ECHO off', 'SETLOCAL', `node "%~dp0mark.js" "${realMark}"`, 'ECHO STAND-IN-DONE', ''].join('\r\n'),
  );
  // Planted in the project: it only writes a marker.
  writeFileSync(path.join(project, 'node.cmd'), ['@ECHO off', `ECHO planted> "${planted}"`, ''].join('\r\n'));
  // By its full path: the person's PowerShell profile may rebuild PATH, and what is under test
  // is the bare `node` inside the shim, not how the shim itself is found.
  const app = await launch('shim', ['--panes'], { NAZAR_PANES_AGENT_COMMAND: path.join(bin, 'nazar-stand-in-agent.cmd') });
  results.shim = { pid: app.pid };
  try {
    const { canvas, panes } = await bothPages(app);
    check('shim: both pages load', canvas !== null && panes !== null);
    if (!canvas || !panes) return;
    const on = await call(app, canvas, 'set_panes', { agent: 'claude' });
    check('shim: the agent switch goes on', on.ok && on.value.agent === 'claude', on);
    const term = raw(app, panes);
    await term.install();
    const opened = await term.open(project);
    check('shim: a terminal opens in the project', typeof opened?.id === 'number', opened);
    if (typeof opened?.id !== 'number') return;
    // The shim's last line, or the planted node.cmd's marker: a batch file that calls another
    // without `call` never comes back, so the planted one ending the shim is a run too.
    const done = await until(async () => (await term.waitFor(opened.id, 'STAND-IN-DONE', 0, 500)) !== null || existsSync(planted), 30000, 200);
    await sleep(500);
    results.shim = { ...results.shim, shimRan: done !== null, realNodeRan: existsSync(realMark), plantedRan: existsSync(planted) };
    check('shim: the stand-in agent ran through its .cmd shim', done !== null, results.shim);
    check("shim: the shim's bare `node` was the real one, never the project's node.cmd", existsSync(realMark) && !existsSync(planted), results.shim);
    await call(app, canvas, 'set_panes', { agent: 'none' });
    await term.close(opened.id);
  } finally {
    try {
      app.cdp.close();
    } catch {}
    endOwn(app.pid);
  }
}

/* ---- 5. longpath (F9) ---------------------------------------------------- */

async function longpath() {
  let deep = path.join(scratch, 'deep');
  while (deep.length < 300) deep = path.join(deep, 'a-folder-name-of-forty-characters-long-x');
  mkdirSync(deep, { recursive: true });
  const app = await launch('longpath', ['--panes']);
  results.longpath = { pid: app.pid, length: deep.length };
  try {
    const { panes } = await bothPages(app);
    check('longpath: the panes page loads', panes !== null);
    if (!panes) return;
    const term = raw(app, panes);
    await term.install();
    const opened = await term.open(deep);
    results.longpath.opened = opened;
    const leaked = typeof opened?.error === 'string' && /[A-Za-z]:\\|a-folder-name/u.test(opened.error);
    check('longpath: no error the page sees names a path', !leaked, opened);
    check('longpath: the terminal opens at home and says it fell back', typeof opened?.id === 'number' && opened.fellBack === true, opened);
    if (typeof opened?.id === 'number') {
      const where = await ask(term, opened.id, 'Write-Output ("CWD=" + (Get-Location).Path)', 'CWD=([A-Za-z]:\\\\[^\\r\\n]*)', 20000);
      results.longpath.shellIsAtHome = where?.[1]?.trim() === os.homedir();
      check('longpath: the shell is in the home folder', results.longpath.shellIsAtHome, { home: where?.[1] === undefined ? null : 'read' });
      await term.close(opened.id);
    }
  } finally {
    try {
      app.cdp.close();
    } catch {}
    endOwn(app.pid);
  }
}

/* ---- 6. keys (F7) -------------------------------------------------------- */

async function keys() {
  const app = await launch('keys', ['--panes']);
  results.keys = { pid: app.pid };
  try {
    const { canvas, panes } = await bothPages(app);
    check('keys: both pages load', canvas !== null && panes !== null);
    if (!canvas || !panes) return;
    const said = /the panes page's browser keys: (off|still on|could not be turned off)/u.exec(consoleText(app))?.[1] ?? null;
    results.keys.browserKeys = said;
    check("keys: the shell turned the panes page's browser keys off", said === 'off', { said });
    await run(app, panes, `(window.__stillHere = 1, true)`);
    const dispatched = [];
    for (const [key, code, vk, modifiers] of [['F5', 'F5', 116, 0], ['r', 'KeyR', 82, 2], ['R', 'KeyR', 82, 10]]) {
      for (const type of ['rawKeyDown', 'keyUp']) {
        await app.cdp.send('Input.dispatchKeyEvent', { type, key, code, windowsVirtualKeyCode: vk, nativeVirtualKeyCode: vk, modifiers }, panes.session);
      }
      dispatched.push(key);
      await sleep(800);
    }
    const kept = await run(app, panes, `window.__stillHere === 1`).catch(() => false);
    const prevented = await run(
      app,
      panes,
      `(() => { const e = new KeyboardEvent('keydown', { key: 'F5', code: 'F5', bubbles: true, cancelable: true }); document.body.dispatchEvent(e); const r = new KeyboardEvent('keydown', { key: 'r', code: 'KeyR', ctrlKey: true, bubbles: true, cancelable: true }); document.body.dispatchEvent(r); const m = new MouseEvent('contextmenu', { bubbles: true, cancelable: true }); document.body.dispatchEvent(m); return { f5: e.defaultPrevented, ctrlR: r.defaultPrevented, menu: m.defaultPrevented }; })()`,
    );
    results.keys = { ...results.keys, dispatched, pageKept: kept, pagePrevents: prevented };
    check('keys: reload keys dispatched into the page leave it loaded', kept === true, results.keys);
    check('keys: the page itself refuses the reload keys and the browser menu outside a terminal', prevented.f5 && prevented.ctrlR && prevented.menu, prevented);
  } finally {
    try {
      app.cdp.close();
    } catch {}
    endOwn(app.pid);
  }
}

/* ---- the run ------------------------------------------------------------- */

try {
  if (wanted('theft')) await theft();
  if (wanted('origin')) await origin();
  if (wanted('data')) await data();
  if (wanted('opening')) await opening();
  if (wanted('shim')) await shim();
  if (wanted('longpath')) await longpath();
  if (wanted('keys')) await keys();
} catch (error) {
  check('the run finished', false, String(error?.stack ?? error));
} finally {
  for (const app of started) {
    try {
      app.cdp.close();
    } catch {}
    if (exists(app.pid)) endOwn(app.pid);
  }
  await sleep(800);
  for (const pid of own) if (exists(pid)) endOwn(pid);
}
results.failed = failed;
console.log(JSON.stringify(results, null, 2));
await sleep(500);
try {
  rmSync(scratch, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
} catch {}
process.exit(failed === 0 ? 0 : 1);
