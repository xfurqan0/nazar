// N-WP24's acceptance, driven end to end on Windows — and the kill test.
//
// It starts a debug `nazar-desktop.exe` twice, hidden, and drives both pages over the
// DevTools protocol WebView2 opens when `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` asks it to.
// **No input is sent to any window**: everything it does is a `Runtime.evaluate` inside
// the build's own pages, the same calls the pages make themselves, and the one window it
// resizes is its own build's, hidden, by handle.
//
//   1. panes off — the canvas loads and goes live, its eight commands still answer, no
//      panes page exists, and a pane command from the canvas is refused;
//   2. panes on (`--panes`) — the two webviews split the window and follow a resize, the
//      canvas is refused every terminal command, the panes page is refused the canvas's,
//      a shell opens in the folder it was given (and at home when that is no folder), a
//      resize reaches it, output streams, `exit` arrives, and closing a pane ends its tree;
//   3. the kill test — two panes, each running grandchildren, and `taskkill /F /PID` on
//      the build's own pid: none of the recorded processes may be alive afterwards.
//
// **Safety on a machine somebody is using.** The build must have been compiled with
// another identifier, so the single-instance guard never hands it to an installed Nazar:
//
//   $env:TAURI_CONFIG = '{"identifier":"io.github.xfurqan0.nazar.dev","productName":"nazar-desktop-dev"}'
//   cargo build -p nazar-desktop --target-dir target-alt
//   node scripts/panes-acceptance.mjs --exe target-alt/debug/nazar-desktop.exe
//
// Every run gets a throwaway `NAZAR_HOME`, so the real `%APPDATA%\nazar\desktop.json` is
// never read or written. Processes are only ever killed by a pid this script started or
// recorded under that build; nothing is killed by name. With `--plant <dir>` the second
// run starts in `<dir>` with `<dir>` on PATH — a folder holding a planted `conpty.dll` —
// and reports whether the build loaded it (it must not: `main.rs`, `restrict_dll_search`).
//
// Prints one JSON document and exits non-zero when any check failed.

import { execFileSync, spawn } from 'node:child_process';
import {
  closeSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import os from 'node:os';
import path from 'node:path';

import { Cdp, evaluate, freePort } from './screenshots.mjs';

const args = process.argv.slice(2);
const option = (name) => {
  const at = args.indexOf(name);
  return at === -1 ? undefined : args[at + 1];
};
const exe = path.resolve(option('--exe') ?? 'target-alt/debug/nazar-desktop.exe');
const plant = option('--plant');
const marker = option('--marker');
const shots = option('--shots');

if (process.platform !== 'win32') {
  console.error('panes-acceptance: the panes module is Windows-only until N-WP29');
  process.exit(2);
}
if (!existsSync(exe)) {
  console.error(`panes-acceptance: no build at ${exe}`);
  process.exit(2);
}

const scratch = mkdtempSync(path.join(os.tmpdir(), 'nazar-panes-acceptance-'));
const results = { exe, scratch, checks: [] };
let failed = 0;

function check(name, ok, detail) {
  results.checks.push({ name, ok: Boolean(ok), ...(detail === undefined ? {} : { detail }) });
  if (!ok) failed += 1;
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/* ---- processes, read with PowerShell ------------------------------- */

function pwsh(script) {
  return execFileSync('pwsh', ['-NoProfile', '-NonInteractive', '-Command', `${script}; exit 0`], {
    encoding: 'utf8',
    windowsHide: true,
    maxBuffer: 64 * 1024 * 1024,
  });
}

/** A JSON answer from PowerShell, which prints nothing for none and an object for one. */
function list(text) {
  const trimmed = text.trim();
  return trimmed === '' ? [] : [].concat(JSON.parse(trimmed));
}

/** Every process on the machine: pid, parent, name, creation time, command line. */
function processes() {
  return list(
    pwsh(
      'Get-CimInstance Win32_Process | ForEach-Object { [pscustomobject]@{ pid = $_.ProcessId; ppid = $_.ParentProcessId; name = $_.Name; created = $(if ($_.CreationDate) { $_.CreationDate.ToFileTimeUtc() } else { 0 }); cmd = $_.CommandLine } } | ConvertTo-Json -Compress -Depth 3',
    ),
  );
}

/**
 * Every process below `root` — **and only if it is younger than its parent.** A parent id
 * is just a number, and a number is reused: the first run of this script counted a chat
 * client's helper, started the day before, as a child of one of its terminals, because
 * the helper's long-dead parent had had the same pid. The shell's own sweep compares
 * creation times for the same reason (`apps/desktop/src/panes.rs`, `confine_stray`).
 */
function below(all, root) {
  const byPid = new Map(all.map((p) => [p.pid, p]));
  const found = [];
  const frontier = [root];
  const seen = new Set([root]);
  while (frontier.length > 0) {
    const parent = frontier.pop();
    const born = byPid.get(parent)?.created ?? 0;
    for (const p of all) {
      if (p.ppid === parent && p.created >= born && !seen.has(p.pid)) {
        seen.add(p.pid);
        found.push(p);
        frontier.push(p.pid);
      }
    }
  }
  return found;
}

/** Whether a pid answers at all — `OpenProcess` underneath, no PowerShell. */
function exists(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return error.code === 'EPERM';
  }
}

/**
 * Which of `recorded` is still alive, matching pid *and* creation time, so a pid the
 * system has already handed to somebody else is not mistaken for a survivor.
 */
function survivors(recorded) {
  if (recorded.length === 0) return [];
  const ids = [...new Set(recorded.map((p) => p.pid))].join(',');
  const now = list(
    pwsh(
      `Get-Process -Id ${ids} -ErrorAction SilentlyContinue | ForEach-Object { $t = 0; try { $t = $_.StartTime.ToFileTimeUtc() } catch {}; [pscustomobject]@{ pid = $_.Id; created = $t } } | ConvertTo-Json -Compress`,
    ),
  );
  return recorded.filter((p) =>
    now.some((q) => q.pid === p.pid && (q.created === 0 || Math.abs(q.created - p.created) < 10000)),
  );
}

/* ---- the build ----------------------------------------------------- */

async function launch(name, extraArgs, { cwd = scratch, env = {} } = {}) {
  const port = await freePort();
  const home = path.join(scratch, `home-${name}`);
  mkdirSync(home, { recursive: true });
  const out = openSync(path.join(scratch, `${name}.out.txt`), 'w');
  const err = openSync(path.join(scratch, `${name}.err.txt`), 'w');
  const child = spawn(exe, ['--hidden', ...extraArgs], {
    cwd,
    env: {
      ...process.env,
      NAZAR_HOME: home,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
      ...env,
    },
    stdio: ['ignore', out, err],
    windowsHide: true,
  });
  closeSync(out);
  closeSync(err);
  const started = Date.now();
  let browser;
  while (Date.now() - started < 60000) {
    if (child.exitCode !== null) throw new Error(`${name}: the build exited with ${child.exitCode}`);
    try {
      const version = await (await fetch(`http://127.0.0.1:${port}/json/version`)).json();
      browser = version.webSocketDebuggerUrl;
      break;
    } catch {
      await sleep(200);
    }
  }
  if (!browser) throw new Error(`${name}: WebView2 never opened its DevTools port`);
  const cdp = await Cdp.connect(browser);
  return { name, child, pid: child.pid, cdp, port, home, started };
}

async function pages(app) {
  const { targetInfos } = await app.cdp.send('Target.getTargets');
  return targetInfos.filter((t) => t.type === 'page');
}

async function waitForPage(app, test, timeout = 60000) {
  const started = Date.now();
  while (Date.now() - started < timeout) {
    const found = (await pages(app)).find((t) => test(t.url));
    if (found) {
      const { sessionId } = await app.cdp.send('Target.attachToTarget', {
        targetId: found.targetId,
        flatten: true,
      });
      return { session: sessionId, url: found.url, targetId: found.targetId, ms: Date.now() - app.started };
    }
    await sleep(150);
  }
  return null;
}

const isCanvas = (url) => /^http:\/\/127\.0\.0\.1:\d+\//u.test(url);
const isPanes = (url) => /^https?:\/\/tauri\.localhost\/panes\.html/u.test(url);

/** Call a command from a page, as data: `{ ok, value }` or `{ ok: false, error }`. */
async function call(app, page, cmd, payload = {}) {
  return evaluate(
    app.cdp,
    page.session,
    `window.__TAURI__.core.invoke(${JSON.stringify(cmd)}, ${JSON.stringify(payload)}).then((value) => ({ ok: true, value }), (error) => ({ ok: false, error: String(error) }))`,
    { awaitPromise: true },
  );
}

const refused = (outcome) => !outcome.ok && /not allowed/u.test(outcome.error);
/** Reached the command — the ACL let it through — whatever the command then said. */
const reached = (outcome) => outcome.ok || !/not allowed/u.test(outcome.error);

async function waitForLive(app, canvas) {
  const started = Date.now();
  let last;
  while (Date.now() - started < 30000) {
    last = await evaluate(app.cdp, canvas.session, `document.getElementById('conn')?.dataset.status`);
    if (last === 'live') return { live: true, ms: Date.now() - app.started };
    await sleep(150);
  }
  return { live: false, last };
}

/** The canvas's own commands, reached without changing anything on this machine. */
async function canvasCommands(app, canvas) {
  const info = await call(app, canvas, 'shell_info');
  check('canvas: shell_info answers', info.ok && info.value.shell === true, info);
  const autostart = await call(app, canvas, 'get_autostart');
  check('canvas: get_autostart answers', autostart.ok && typeof autostart.value === 'boolean', autostart);
  const text = await call(app, canvas, 'get_task_text_off');
  check('canvas: get_task_text_off answers', text.ok && typeof text.value === 'boolean', text);
  const remotes = await call(app, canvas, 'get_remotes');
  check('canvas: get_remotes answers', remotes.ok && Array.isArray(remotes.value), remotes);
  // A pid nobody has: the ladder runs and raises nothing.
  const jump = await call(app, canvas, 'jump_to_session', { pid: 4294967 });
  check('canvas: jump_to_session is reached', reached(jump), jump);
  // The three setters are called without their argument: the access-control list is
  // checked before the arguments are, so "missing key" proves the call got through, and
  // nothing is written — set_autostart would otherwise write the Run key of the registry.
  for (const [cmd, key] of [
    ['set_autostart', 'enabled'],
    ['set_task_text_off', 'off'],
    ['set_remotes', 'aliases'],
  ]) {
    const outcome = await call(app, canvas, cmd);
    check(`canvas: ${cmd} is reached`, !outcome.ok && outcome.error.includes(key) && reached(outcome), outcome);
  }
  // The boot page's command, which the canvas's origin never had.
  check('canvas: boot_state stays refused', refused(await call(app, canvas, 'boot_state')));
}

async function geometry(app, page) {
  return evaluate(app.cdp, page.session, `({ w: innerWidth, h: innerHeight, dpr: devicePixelRatio })`);
}

/* ---- the panes page's test terminals -------------------------------- */

// Installed in the panes page. A terminal here is the raw protocol with no xterm.js: it
// answers ConPTY's opening cursor query itself, queued until `pane_open` has returned —
// the same rule `panes.js` follows — and keeps everything it received as text.
const HELPER = String.raw`(() => {
  if (window.__acc) return true;
  const core = window.__TAURI__.core;
  const terms = new Map();
  const strip = (text) => text
    .replace(/\x1b\[[0-9;?]*[ -\/]*[@-~]/g, '')
    .replace(/\x1b\][^\x07\x1b]*(\x07|\x1b\\)/g, '')
    .replace(/\x1b[=>()][0-9A-Za-z]?/g, '');
  window.__acc = {
    async open(cwd, cols, rows) {
      const t = { id: null, raw: '', bytes: 0, messages: 0, exit: undefined, early: [], queued: 0 };
      const decoder = new TextDecoder();
      const answer = (data) => {
        if (t.id === null) { t.early.push(data); t.queued += 1; }
        else core.invoke('pane_write', { id: t.id, data });
      };
      const channel = new core.Channel();
      channel.onmessage = (m) => {
        if (m instanceof ArrayBuffer) {
          t.messages += 1;
          t.bytes += m.byteLength;
          const text = decoder.decode(m, { stream: true });
          if (text.includes('\x1b[6n')) answer('\x1b[1;1R');
          t.raw += text;
          return;
        }
        if (m && 'exit' in m) t.exit = m.exit;
      };
      const opened = performance.now();
      t.id = await core.invoke('pane_open', { cwd, cols, rows, channel });
      t.openMs = performance.now() - opened;
      for (const data of t.early.splice(0)) await core.invoke('pane_write', { id: t.id, data });
      terms.set(t.id, t);
      return { id: t.id, queuedAnswers: t.queued, openMs: t.openMs };
    },
    write(id, data) { return core.invoke('pane_write', { id, data }); },
    resize(id, cols, rows) { return core.invoke('pane_resize', { id, cols, rows }); },
    close(id) { return core.invoke('pane_close', { id }); },
    mark(id) { return terms.get(id).raw.length; },
    text(id, from = 0) { return strip(terms.get(id).raw.slice(from)); },
    stats(id) { const t = terms.get(id); return { bytes: t.bytes, messages: t.messages, exit: t.exit }; },
    async waitFor(id, source, from, ms) {
      const pattern = new RegExp(source);
      const end = performance.now() + ms;
      while (performance.now() < end) {
        const found = pattern.exec(strip(terms.get(id).raw.slice(from)));
        if (found) return [...found];
        await new Promise((r) => setTimeout(r, 25));
      }
      return null;
    },
    async idle(id, quiet, ms) {
      const end = performance.now() + ms;
      let last = terms.get(id).bytes, at = performance.now();
      while (performance.now() < end) {
        await new Promise((r) => setTimeout(r, 40));
        const now = terms.get(id).bytes;
        if (now !== last) { last = now; at = performance.now(); }
        else if (performance.now() - at >= quiet) return true;
      }
      return false;
    },
    async waitExit(id, ms) {
      const end = performance.now() + ms;
      while (performance.now() < end) {
        if (terms.get(id).exit !== undefined) return terms.get(id).exit;
        await new Promise((r) => setTimeout(r, 25));
      }
      return 'timeout';
    },
  };
  return true;
})()`;

function helper(app, panes) {
  const run = (expression) => evaluate(app.cdp, panes.session, expression, { awaitPromise: true });
  return {
    install: () => run(HELPER),
    open: (cwd, cols = 120, rows = 30) =>
      run(`window.__acc.open(${JSON.stringify(cwd)}, ${cols}, ${rows})`),
    write: (id, data) => run(`window.__acc.write(${id}, ${JSON.stringify(data)})`),
    resize: (id, cols, rows) =>
      run(`window.__acc.resize(${id}, ${cols}, ${rows}).then(() => ({ ok: true }), (e) => ({ ok: false, error: String(e) }))`),
    close: (id) =>
      run(`window.__acc.close(${id}).then(() => ({ ok: true }), (e) => ({ ok: false, error: String(e) }))`),
    mark: (id) => run(`window.__acc.mark(${id})`),
    text: (id, from) => run(`window.__acc.text(${id}, ${from})`),
    stats: (id) => run(`window.__acc.stats(${id})`),
    waitFor: (id, source, from, ms = 15000) =>
      run(`window.__acc.waitFor(${id}, ${JSON.stringify(source)}, ${from}, ${ms})`),
    idle: (id, quiet = 600, ms = 15000) => run(`window.__acc.idle(${id}, ${quiet}, ${ms})`),
    waitExit: (id, ms = 15000) => run(`window.__acc.waitExit(${id}, ${ms})`),
  };
}

/** Type a line and wait for the output it asks for. */
async function ask(term, id, line, source, ms) {
  const from = await term.mark(id);
  await term.write(id, `${line}\r`);
  return term.waitFor(id, source, from, ms);
}

/* ---- 1. panes off --------------------------------------------------- */

async function panesOff() {
  const app = await launch('off', []);
  results.off = { pid: app.pid };
  try {
    // The boot page is on screen until the server answers, a few seconds at most; when it
    // is caught, its own command is asked for too (default.json, now scoped to the canvas
    // webview). `open_download_page` is not: it would open a browser.
    const boot = await waitForPage(app, (url) => /tauri\.localhost\/(index\.html)?$/u.test(url), 4000);
    if (boot !== null) {
      // Attached this early, the document may not have run Tauri's scripts yet.
      let state = null;
      let painted = null;
      for (let tries = 0; tries < 60 && state === null; tries += 1) {
        try {
          const ready = await evaluate(
            app.cdp,
            boot.session,
            `typeof window.__TAURI__?.core?.invoke === 'function' && document.readyState === 'complete'`,
          );
          if (ready) {
            state = await call(app, boot, 'boot_state');
            // The page asks for the same state itself; give its answer a moment to land.
            for (let wait = 0; wait < 40 && !painted; wait += 1) {
              painted = await evaluate(app.cdp, boot.session, `document.getElementById('shell-version')?.textContent ?? ''`);
              if (!painted) await sleep(50);
            }
          } else {
            await sleep(50);
          }
        } catch (error) {
          state = { ok: false, error: String(error), gone: true };
        }
      }
      results.off.bootPage = { state, painted };
      check(
        'off: the boot page reaches boot_state and paints it',
        state?.gone === true || (state?.ok === true && /^Nazar desktop /u.test(String(painted))),
        results.off.bootPage,
      );
    } else {
      results.off.bootPage = 'gone before DevTools attached';
    }
    const canvas = await waitForPage(app, isCanvas);
    check('off: the canvas loads', canvas !== null);
    if (canvas === null) return;
    results.off.canvasPageMs = canvas.ms;
    const live = await waitForLive(app, canvas);
    results.off.live = live;
    check('off: the canvas goes live', live.live, live);
    await canvasCommands(app, canvas);
    check('off: a pane command from the canvas is refused', refused(await call(app, canvas, 'pane_open', { cwd: '', cols: 80, rows: 24 })));
    check('off: there is no panes page', !(await pages(app)).some((t) => isPanes(t.url)));
    const box = await geometry(app, canvas);
    results.off.canvasGeometry = box;
    check('off: the canvas fills the window (1240 x 820 from tauri.conf.json)', box.w === 1240 && box.h === 820, box);
  } finally {
    app.cdp.close();
    execFileSync('taskkill', ['/F', '/PID', String(app.pid)], { stdio: 'ignore' });
  }
}

/* ---- 2 and 3. panes on, then the kill test ------------------------- */

/** Resize the build's own hidden window by handle — no activation, no input. */
function resizeOwnWindow(pid, width, height) {
  const script = String.raw`
Add-Type -Namespace N -Name W -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool SetWindowPos(System.IntPtr h, System.IntPtr a, int x, int y, int cx, int cy, uint f);
[DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc p, System.IntPtr l);
[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(System.IntPtr h, out uint pid);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(System.IntPtr h, System.Text.StringBuilder s, int n);
[DllImport("user32.dll")] public static extern bool GetClientRect(System.IntPtr h, out RECT r);
public delegate bool EnumProc(System.IntPtr h, System.IntPtr l);
[StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
'@
$box = @{ h = [System.IntPtr]::Zero }
[N.W]::EnumWindows({ param($h, $l) $p = [uint32]0; [void][N.W]::GetWindowThreadProcessId($h, [ref]$p); if ($p -eq ${pid}) { $s = New-Object System.Text.StringBuilder 64; [void][N.W]::GetWindowText($h, $s, 64); if ($s.ToString() -eq 'Nazar') { $box.h = $h } }; $true }, [System.IntPtr]::Zero) | Out-Null
$found = $box.h
if ($found -eq [System.IntPtr]::Zero) { 'null'; exit 0 }
# SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE
[void][N.W]::SetWindowPos($found, [System.IntPtr]::Zero, 0, 0, ${width}, ${height}, 0x2 -bor 0x4 -bor 0x10)
$r = New-Object N.W+RECT; [void][N.W]::GetClientRect($found, [ref]$r)
@{ clientWidth = $r.R - $r.L; clientHeight = $r.B - $r.T } | ConvertTo-Json -Compress
`;
  return JSON.parse(pwsh(script));
}

async function panesOn() {
  const env = {};
  let cwd = scratch;
  if (plant) {
    cwd = path.resolve(plant);
    env.PATH = `${cwd};${process.env.PATH}`;
    if (marker) env.NAZAR_PLANT_MARKER = path.resolve(marker);
  }
  const app = await launch('on', ['--panes'], { cwd, env });
  results.on = { pid: app.pid };
  let killed = false;
  try {
    const canvas = await waitForPage(app, isCanvas);
    const panes = await waitForPage(app, isPanes);
    check('on: the canvas loads', canvas !== null);
    check('on: the panes page loads', panes !== null);
    if (canvas === null || panes === null) return;
    results.on.pageMs = { canvas: canvas.ms, panes: panes.ms };
    check('on: the canvas goes live', (await waitForLive(app, canvas)).live);

    // The split, and a resize of the (hidden) window.
    const before = { canvas: await geometry(app, canvas), panes: await geometry(app, panes) };
    results.on.splitBefore = before;
    check('on: canvas and panes split the window', before.canvas.w + before.panes.w === 1240 && before.canvas.w === 620, before);
    const client = resizeOwnWindow(app.pid, 1001, 700);
    await sleep(600);
    const after = { client, canvas: await geometry(app, canvas), panes: await geometry(app, panes) };
    results.on.splitAfterResize = after;
    check(
      'on: a window resize re-lays both webviews',
      client !== null && after.canvas.w + after.panes.w === client.clientWidth && Math.abs(after.canvas.w - after.panes.w) <= 1 && after.panes.h === client.clientHeight,
      after,
    );

    // Who may call what.
    await canvasCommands(app, canvas);
    for (const cmd of ['pane_open', 'pane_write', 'pane_resize', 'pane_close']) {
      check(`on: ${cmd} from the canvas is refused`, refused(await call(app, canvas, cmd, { id: 1, cwd: '', cols: 80, rows: 24, data: 'x' })));
    }
    for (const cmd of ['shell_info', 'boot_state', 'set_autostart', 'jump_to_session']) {
      check(`on: ${cmd} from the panes page is refused`, refused(await call(app, panes, cmd, { pid: 1, enabled: false })));
    }
    // The canvas may not frame the panes page, nor navigate to it. What a frame ended up
    // showing is read off the frame tree, and the console says who refused it.
    {
      const said = [];
      const stop = app.cdp.on('Log.entryAdded', canvas.session, (event) => said.push(event.entry.text));
      await app.cdp.send('Log.enable', {}, canvas.session);
      await evaluate(
        app.cdp,
        canvas.session,
        `(() => { const f = document.createElement('iframe'); f.id = 'acc-frame'; f.src = 'http://tauri.localhost/panes.html'; f.style.display = 'none'; document.body.append(f); return true; })()`,
      );
      await sleep(3000);
      const tree = await app.cdp.send('Page.getFrameTree', {}, canvas.session);
      const frames = (tree.frameTree.childFrames ?? []).map((c) => ({
        url: c.frame.url,
        unreachableUrl: c.frame.unreachableUrl,
      }));
      await evaluate(app.cdp, canvas.session, `document.getElementById('acc-frame')?.remove(); true`);
      stop();
      results.on.canvasFramesPanes = {
        frames,
        console: said.filter((text) => /frame|Content Security Policy/iu.test(text)),
      };
      check(
        'on: the canvas cannot frame the panes page',
        !frames.some((f) => f.url.startsWith('http://tauri.localhost/panes.html')),
        results.on.canvasFramesPanes,
      );
    }
    await evaluate(app.cdp, canvas.session, `location.href = 'http://tauri.localhost/panes.html'; true`);
    await sleep(2000);
    const stillCanvas = (await pages(app)).some((t) => t.targetId === canvas.targetId && isCanvas(t.url));
    check('on: the canvas webview is not navigated to the panes page', stillCanvas);

    // No page of the application can be framed, not even by the panes page itself: a
    // local page framed inside the panes webview would be granted the terminal commands.
    {
      const said = [];
      const stop = app.cdp.on('Log.entryAdded', panes.session, (event) => said.push(event.entry.text));
      await app.cdp.send('Log.enable', {}, panes.session);
      await evaluate(
        app.cdp,
        panes.session,
        `(() => { const f = document.createElement('iframe'); f.id = 'acc-frame'; f.src = 'panes.html'; f.style.display = 'none'; document.body.append(f); return true; })()`,
      );
      await sleep(3000);
      const tree = await app.cdp.send('Page.getFrameTree', {}, panes.session);
      const frames = (tree.frameTree.childFrames ?? []).map((c) => ({
        url: c.frame.url,
        unreachableUrl: c.frame.unreachableUrl,
      }));
      await evaluate(app.cdp, panes.session, `document.getElementById('acc-frame')?.remove(); true`);
      stop();
      results.on.panesFramesItself = {
        frames,
        console: said.filter((text) => /frame|Content Security Policy/iu.test(text)),
      };
      check(
        "on: frame-ancestors 'none' keeps the app's pages out of every frame",
        frames.length > 0 && frames.every((f) => !f.url.includes('panes.html')),
        results.on.panesFramesItself,
      );
    }

    // The page's own terminal (panes.js opened it at home on load).
    const own = await evaluate(app.cdp, panes.session, `document.getElementById('status').textContent`);
    const ownRows = await evaluate(app.cdp, panes.session, `document.querySelector('.xterm-rows')?.innerText ?? ''`);
    results.on.pageTerminal = { status: own, firstRows: ownRows.split('\n').filter(Boolean).slice(0, 3) };
    check('on: the page opened its own terminal and the shell drew a prompt', /^terminal \d+/u.test(own) && /PS [A-Z]:\\/u.test(ownRows), results.on.pageTerminal);
    if (shots) {
      mkdirSync(shots, { recursive: true });
      for (const [name, page] of [['canvas', canvas], ['panes', panes]]) {
        const { data } = await app.cdp.send('Page.captureScreenshot', { format: 'png' }, page.session);
        writeFileSync(path.join(shots, `${name}.png`), Buffer.from(data, 'base64'));
      }
    }

    const term = helper(app, panes);
    await term.install();

    // A folder with a space and a non-ASCII letter in its name.
    const folder = path.join(scratch, 'pane folder ü');
    mkdirSync(folder, { recursive: true });
    const a = await term.open(folder);
    results.on.open = a;
    await term.idle(a.id, 800, 20000);
    const where = await ask(term, a.id, 'Write-Output ("CWD=" + (Get-Location).Path)', 'CWD=([A-Za-z]:\\\\[^\\r\\n]*)', 15000);
    check('on: a shell opens in the folder it was given', where !== null && where[1].trim() === folder, { asked: folder, shell: where?.[1] });

    // Resize, twice, read back by the shell itself.
    const sizes = [];
    for (const [cols, rows] of [[100, 30], [132, 43]]) {
      const outcome = await term.resize(a.id, cols, rows);
      await sleep(300);
      const seen = await ask(term, a.id, 'Write-Output ("SIZE=" + $Host.UI.RawUI.WindowSize.Width + "x" + $Host.UI.RawUI.WindowSize.Height)', 'SIZE=(\\d+)x(\\d+)', 10000);
      sizes.push({ asked: `${cols}x${rows}`, resized: outcome.ok, shellSees: seen ? `${seen[1]}x${seen[2]}` : null });
    }
    results.on.resize = sizes;
    check('on: a resize reaches the shell', sizes.every((s) => s.resized && s.shellSees === s.asked), sizes);
    check('on: a size of zero is refused', !(await term.resize(a.id, 0, 24)).ok);

    // Output streams: 5,000 numbered lines.
    {
      const before = await term.stats(a.id);
      const from = await term.mark(a.id);
      const t0 = Date.now();
      await term.write(a.id, '1..5000 | ForEach-Object { "row-$_-end" }\r');
      const last = await term.waitFor(a.id, 'row-5000-end', from, 60000);
      const ms = Date.now() - t0;
      await term.idle(a.id, 500, 10000);
      const text = await term.text(a.id, from);
      const seen = new Set([...text.matchAll(/row-(\d+)-end/gu)].map((m) => Number(m[1])));
      const afterStats = await term.stats(a.id);
      results.on.stream = {
        lines: 5000,
        linesSeen: seen.size,
        ms,
        bytes: afterStats.bytes - before.bytes,
        messages: afterStats.messages - before.messages,
      };
      check('on: output streams', last !== null && seen.size >= 4990, results.on.stream);
    }

    // A cwd that is not a folder opens at home.
    const home = os.homedir();
    for (const asked of [path.join(scratch, 'no such folder'), 'relative\\folder']) {
      const t = await term.open(asked);
      await term.idle(t.id, 800, 20000);
      const got = await ask(term, t.id, 'Write-Output ("CWD=" + (Get-Location).Path)', 'CWD=([A-Za-z]:\\\\[^\\r\\n]*)', 15000);
      check(`on: ${JSON.stringify(asked)} falls back to home`, got !== null && got[1].trim().toLowerCase() === home.toLowerCase(), { asked, shell: got?.[1], home });
      await term.close(t.id);
    }

    // `exit` reaches the page as the channel's last message.
    {
      const t = await term.open('');
      await term.idle(t.id, 800, 20000);
      await term.write(t.id, 'exit 7\r');
      const code = await term.waitExit(t.id, 15000);
      check('on: a shell that exits says so, with its code', code === 7, { code });
      const write = await evaluate(app.cdp, panes.session, `window.__acc.write(${t.id}, 'x').then(() => 'written', (e) => String(e))`, { awaitPromise: true });
      results.on.writeAfterExit = write;
      const closed = await term.close(t.id);
      check('on: an exited terminal still closes', closed.ok, closed);
      const again = await term.close(t.id);
      check('on: a closed id reaches nothing', !again.ok && /no terminal/u.test(again.error), again);
    }

    // Closing a pane ends its whole tree, orphans included.
    {
      const t = await term.open('');
      await term.idle(t.id, 800, 20000);
      await term.write(t.id, "Start-Process -WindowStyle Hidden -FilePath ping -ArgumentList '-t','-w','5202','localhost'\r");
      await term.idle(t.id, 600, 8000);
      await term.write(t.id, 'cmd /c "start /b ping -t -w 5203 localhost"\r');
      await term.idle(t.id, 600, 8000);
      await term.write(t.id, 'ping -t -w 5201 localhost\r');
      await sleep(2500);
      const all = processes();
      const tree = all.filter((p) => /-w 520[123]/u.test(p.cmd ?? ''));
      results.on.closeTree = { recorded: tree.map((p) => `${p.name} ${p.pid}`) };
      const closed = await term.close(t.id);
      await sleep(500);
      const left = survivors(tree);
      results.on.closeTree.leftAfter500ms = left.map((p) => `${p.name} ${p.pid}`);
      check('on: closing a pane ends its tree (3 pings, one orphaned, one detached)', closed.ok && tree.length === 3 && left.length === 0, results.on.closeTree);
    }

    // The planted conpty.dll, when there is one.
    if (plant) {
      const modules = JSON.parse(
        pwsh(`(Get-Process -Id ${app.pid}).Modules | Where-Object { $_.ModuleName -like 'conpty*' -or $_.FileName -like '${path.resolve(plant).replaceAll("'", "''")}*' } | ForEach-Object { $_.FileName } | ConvertTo-Json -Compress`) || 'null',
      );
      const markerText = marker && existsSync(marker) ? readFileSync(marker, 'utf8') : '';
      results.on.plant = { dir: path.resolve(plant), modulesFromIt: modules, marker: markerText.trim() };
      check('on: a conpty.dll in the current directory and on PATH is not loaded', modules === null && !markerText.includes(`pid ${app.pid}`), results.on.plant);
    }

    // 3. The kill test.
    {
      const k1 = await term.open('');
      const k2 = await term.open('');
      await term.idle(k1.id, 800, 20000);
      await term.idle(k2.id, 800, 20000);
      await term.write(k1.id, "Start-Process -WindowStyle Hidden -FilePath ping -ArgumentList '-t','-w','5102','localhost'\r");
      await term.idle(k1.id, 600, 8000);
      await term.write(k1.id, 'ping -t -w 5101 localhost\r');
      await term.write(k2.id, 'cmd /c "start /b ping -t -w 5103 localhost"\r');
      await term.idle(k2.id, 600, 8000);
      await term.write(k2.id, 'ping -t -w 5104 localhost\r');
      await sleep(2500);
      app.cdp.close();

      const all = processes();
      const tree = below(all, app.pid);
      const appBorn = all.find((p) => p.pid === app.pid)?.created ?? 0;
      const marked = all.filter(
        (p) => /-w 510[1-4]/u.test(p.cmd ?? '') && p.created >= appBorn && !tree.some((q) => q.pid === p.pid),
      );
      const recorded = [...tree, ...marked];
      const pings = recorded.filter((p) => /-w 510[1-4]/u.test(p.cmd ?? ''));
      const killedAt = Date.now();
      execFileSync('taskkill', ['/F', '/PID', String(app.pid)], { stdio: 'ignore' });
      killed = true;
      // When each one stopped answering, to 25 ms: the kernel ends a job's processes
      // asynchronously, so "gone" is a time and not an instant.
      const goneAt = new Map();
      const watchUntil = Date.now() + 10000;
      while (goneAt.size < recorded.length && Date.now() < watchUntil) {
        for (const p of recorded) {
          if (!goneAt.has(p.pid) && !exists(p.pid)) goneAt.set(p.pid, Date.now() - killedAt);
        }
        await sleep(25);
      }
      const lastGone = {};
      for (const p of recorded) {
        const at = goneAt.get(p.pid);
        if (at !== undefined) lastGone[p.name] = Math.max(lastGone[p.name] ?? 0, at);
      }
      const goneTimes = [...goneAt.values()];
      results.kill_gone = {
        allGoneByMs: goneAt.size === recorded.length ? Math.max(...goneTimes) : null,
        lastGoneByName: lastGone,
        stillAnsweringAfter10s: recorded.filter((p) => !goneAt.has(p.pid)).map((p) => `${p.name} ${p.pid}`),
      };
      const checks = [];
      for (const at of [250, 1000, 3000, 10000]) {
        const wait = at - (Date.now() - killedAt);
        if (wait > 0) await sleep(wait);
        // The first look asks the kernel directly, because PowerShell takes most of a
        // second to start; a pid that answers is then checked by creation time too. Each
        // look is stamped with when it actually answered, not when it was meant to.
        const present = at === 250 ? recorded.filter((p) => exists(p.pid)) : recorded;
        const stillExiting = at === 250 ? present.map((p) => `${p.name} ${p.pid}`) : undefined;
        const alive = survivors(present).map((p) => `${p.name} ${p.pid}`);
        checks.push({
          afterMs: at,
          answeredAtMs: Date.now() - killedAt,
          alive,
          ...(stillExiting === undefined ? {} : { presentAt250: stillExiting }),
        });
      }
      const names = {};
      for (const p of recorded) names[p.name] = (names[p.name] ?? 0) + 1;
      results.kill = {
        killedWith: `taskkill /F /PID ${app.pid}`,
        recorded: recorded.length,
        byName: names,
        pings: pings.map((p) => `${p.name} ${p.pid} ${p.cmd.replace(/.*ping/iu, 'ping')}`),
        checks,
      };
      check('kill: four pings were running', pings.length === 4, results.kill.pings);
      check('kill: nothing recorded outlived taskkill /F', checks[checks.length - 1].alive.length === 0, checks);
      // A failed run must not leave its pings behind — and must not touch anything else.
      // Only the four pings carry a marker this script wrote into their command line, and
      // only they are ended here, by pid, if they are still the processes recorded.
      for (const p of survivors(pings)) {
        try {
          execFileSync('taskkill', ['/F', '/PID', String(p.pid)], { stdio: 'ignore' });
        } catch {}
      }
    }
  } finally {
    if (!killed) {
      try {
        app.cdp.close();
      } catch {}
      execFileSync('taskkill', ['/F', '/PID', String(app.pid)], { stdio: 'ignore' });
    }
  }
}

try {
  await panesOff();
  await panesOn();
} catch (error) {
  check('the run finished', false, String(error?.stack ?? error));
}
// What the build said about its terminals on its own console (debug builds): the gap
// between spawn and job assignment, and what the sweep found.
try {
  results.confined = readFileSync(path.join(scratch, 'on.err.txt'), 'utf8')
    .split(/\r?\n/u)
    .filter((line) => /confined|refused to navigate/u.test(line));
} catch {}
results.failed = failed;
console.log(JSON.stringify(results, null, 2));
try {
  rmSync(scratch, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
} catch {}
process.exit(failed === 0 ? 0 : 1);
