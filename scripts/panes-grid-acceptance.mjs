// N-WP25's acceptance: twelve terminals on one 1920 × 1080 screen, every gesture live on
// Windows — and the flood, and the kill test again with twelve.
//
// It starts a debug `nazar-desktop.exe` with `--panes-alone`, hidden, gives the build's own
// window a client area of exactly 1920 × 1080 by handle, and drives the grid page over
// WebView2's DevTools port:
//
//   gestures  twelve terminals, then swap, edge resize, corner resize, zoom and unzoom
//             (twice: Escape, then a second double-click), close, even out, a settled
//             window resize, sixteen terminals for the renderer budget, and the pseudo-
//             terminals' sizes read back by the shells themselves; then the kill test.
//   flood     twelve terminals printing numbered, timestamped lines as fast as they can,
//             and a thirteenth, quiet, whose echo is timed meanwhile.
//
// **Every gesture is a real pointer gesture.** `Input.dispatchMouseEvent` and
// `Input.dispatchKeyEvent` on the panes page's own DevTools session, which reach that
// renderer and nothing else: the page sees pointerdown, pointermove, pointerup and
// dblclick exactly as it would from a mouse. No input reaches any window of the machine,
// the build's window is never shown, and no terminal is ever sent Ctrl+C — the floods
// stop by themselves.
//
// **What is checked after each gesture** — the tree, against what `packages/panes`'s own
// functions say that gesture makes of the tree before it; the rectangles on screen,
// against the tree's layout, and that they tile the grid with no gap and no overlap; and
// that `pane_resize` reached each terminal whose size changed exactly once and no other,
// counted twice over: in the page's own call log and in the debug build's console, which
// prints a line for every resize that reached a pseudo-terminal.
//
// Safety, as N-WP24's script: a build compiled with the dev identifier, a throwaway
// `NAZAR_HOME`, processes ended only by a pid this script started or marked itself.
//
//   npm run build
//   node scripts/build-desktop.mjs --stage --skip-npm-build
//   $env:TAURI_CONFIG = '{"identifier":"io.github.xfurqan0.nazar.dev","productName":"nazar-desktop-dev"}'
//   cargo build -p nazar-desktop --target-dir target-alt
//   node scripts/panes-grid-acceptance.mjs --exe target-alt/debug/nazar-desktop.exe [--only gestures|flood] [--shots <dir>]
//
// Prints one JSON document and exits non-zero when any check failed.

import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import {
  below,
  endOwn,
  evaluate,
  exists,
  isPanes,
  launch,
  processes,
  pwsh,
  resizeBurst,
  setClientSize,
  sleep,
  survivors,
  waitForPage,
} from './panes-driver.mjs';

const root = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const args = process.argv.slice(2);
const option = (name) => {
  const at = args.indexOf(name);
  return at === -1 ? undefined : args[at + 1];
};
const exe = path.resolve(option('--exe') ?? 'target-alt/debug/nazar-desktop.exe');
const only = option('--only');
const shots = option('--shots');
const floodSeconds = Number(option('--flood-seconds') ?? 12);
const floodCount = Number(option('--flood-count') ?? 12);

if (process.platform !== 'win32') {
  console.error('panes-grid-acceptance: the panes module is Windows-only until N-WP29');
  process.exit(2);
}
if (!existsSync(exe)) {
  console.error(`panes-grid-acceptance: no build at ${exe}`);
  process.exit(2);
}
const treeJs = path.join(root, 'packages', 'panes', 'dist', 'tree.js');
if (!existsSync(treeJs)) {
  console.error('panes-grid-acceptance: run "npm run build" first (it reads packages/panes/dist)');
  process.exit(2);
}
const tree = await import(pathToFileURL(treeJs).href);
const grid = await import(pathToFileURL(path.join(root, 'packages', 'panes', 'dist', 'grid.js')).href);

const SCREEN = { w: 1920, h: 1080 };
const scratch = mkdtempSync(path.join(os.tmpdir(), 'nazar-panes-grid-'));
const results = { exe: path.basename(exe), screen: SCREEN, checks: [] };
let failed = 0;

function check(name, ok, detail) {
  results.checks.push({ name, ok: Boolean(ok), ...(detail === undefined ? {} : { detail }) });
  if (!ok) failed += 1;
}

/* ---- the page ------------------------------------------------------ */

function driver(app, page) {
  const run = (expression, awaitPromise = false) => evaluate(app.cdp, page.session, expression, { awaitPromise });
  const errOffset = { at: 0 };
  const self = {
    run,
    snap: async () => JSON.parse(await run('JSON.stringify(window.__nazarPanes.snapshot())')),
    calls: async (from) => run(`window.__nazarPanes.calls(${from})`),
    text: async (key, count = 40) => run(`window.__nazarPanes.text(${JSON.stringify(key)}, ${count})`),
    stats: async (key) => run(`window.__nazarPanes.stats(${JSON.stringify(key)})`),
    invoke: async (cmd, payload) =>
      run(
        `window.__TAURI__.core.invoke(${JSON.stringify(cmd)}, ${JSON.stringify(payload)}).then((value) => ({ ok: true, value }), (error) => ({ ok: false, error: String(error) }))`,
        true,
      ),
    /** Lines the debug build printed since the last call; `peek` leaves them unread. */
    console: (peek = false) => {
      let text = '';
      try {
        text = readFileSync(app.errFile, 'utf8');
      } catch {
        return [];
      }
      const fresh = text.slice(errOffset.at);
      if (!peek) errOffset.at = text.length;
      return fresh.split(/\r?\n/u).filter(Boolean);
    },
    async mouse(type, x, y, { held = false, clickCount = 0 } = {}) {
      await app.cdp.send(
        'Input.dispatchMouseEvent',
        {
          type,
          x,
          y,
          button: type === 'mouseMoved' && !held ? 'none' : 'left',
          buttons: held || type === 'mousePressed' ? 1 : 0,
          clickCount,
          pointerType: 'mouse',
        },
        page.session,
      );
    },
    async click(x, y) {
      await self.mouse('mouseMoved', x, y);
      await self.mouse('mousePressed', x, y, { clickCount: 1 });
      await self.mouse('mouseReleased', x, y, { clickCount: 1 });
    },
    async dblclick(x, y) {
      await self.mouse('mouseMoved', x, y);
      await self.mouse('mousePressed', x, y, { clickCount: 1 });
      await self.mouse('mouseReleased', x, y, { clickCount: 1 });
      await self.mouse('mousePressed', x, y, { clickCount: 2 });
      await self.mouse('mouseReleased', x, y, { clickCount: 2 });
    },
    /** Press, move in steps, and — after `midway` has looked — let go. */
    async drag(from, to, { steps = 12, midway } = {}) {
      await self.mouse('mouseMoved', from.x, from.y);
      await self.mouse('mousePressed', from.x, from.y, { clickCount: 1 });
      for (let step = 1; step <= steps; step += 1) {
        const t = step / steps;
        await self.mouse('mouseMoved', from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t, { held: true });
        await sleep(16);
      }
      const seen = midway === undefined ? undefined : await midway();
      await self.mouse('mouseReleased', to.x, to.y, { clickCount: 1 });
      return seen;
    },
    async key(key, code, vk, modifiers = 0) {
      await app.cdp.send('Input.dispatchKeyEvent', { type: 'rawKeyDown', key, code, windowsVirtualKeyCode: vk, nativeVirtualKeyCode: vk, modifiers }, page.session);
      await app.cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', key, code, windowsVirtualKeyCode: vk, nativeVirtualKeyCode: vk, modifiers }, page.session);
    },
    async type(key, line) {
      const s = await self.snap();
      const pane = s.panes.find((p) => p.key === key);
      return self.invoke('pane_write', { id: pane.id, data: `${line}\r` });
    },
    /** Type a command and wait for a line of its output to match. */
    async ask(key, line, pattern, ms = 15000) {
      await self.type(key, line);
      const end = Date.now() + ms;
      while (Date.now() < end) {
        const lines = await self.text(key, 60);
        for (const one of lines) {
          const found = new RegExp(pattern, 'u').exec(one);
          if (found) return found;
        }
        await sleep(100);
      }
      return null;
    },
    async waitFor(test, ms = 20000, every = 100) {
      const end = Date.now() + ms;
      let last;
      while (Date.now() < end) {
        last = await self.snap();
        if (test(last)) return last;
        await sleep(every);
      }
      return null;
    },
  };
  return self;
}

/* ---- what a snapshot must say -------------------------------------- */

const OFFSET = (s) => ({ x: s.gridOnPage.x, y: s.gridOnPage.y });
const page = (s, x, y) => ({ x: x + OFFSET(s).x, y: y + OFFSET(s).y });
const visible = (s) => s.panes.filter((p) => p.visible);
const byKey = (s, key) => s.panes.find((p) => p.key === key);
const tab = (s) => tree.readPaneTab({ v: 1, manual: s.manual, tree: s.tree });

/** Every visible pane's rectangle on screen tiles the grid: inside it, no overlap, no gap. */
function tiles(s) {
  const box = s.box;
  const rects = visible(s).map((p) => ({ key: p.key, ...p.onPage }));
  const problems = [];
  let area = 0;
  for (const r of rects) {
    if (r.x < -0.01 || r.y < -0.01 || r.x + r.w > box.w + 0.01 || r.y + r.h > box.h + 0.01) problems.push(`${r.key} outside`);
    area += r.w * r.h;
    const model = byKey(s, r.key).rect;
    if (Math.abs(model.x - r.x) > 0.01 || Math.abs(model.y - r.y) > 0.01 || Math.abs(model.w - r.w) > 0.01 || Math.abs(model.h - r.h) > 0.01) {
      problems.push(`${r.key} drawn at ${JSON.stringify(r)}, laid out at ${JSON.stringify(model)}`);
    }
  }
  for (let i = 0; i < rects.length; i += 1) {
    for (let j = i + 1; j < rects.length; j += 1) {
      const a = rects[i];
      const b = rects[j];
      const w = Math.min(a.x + a.w, b.x + b.w) - Math.max(a.x, b.x);
      const h = Math.min(a.y + a.h, b.y + b.h) - Math.max(a.y, b.y);
      if (w > 0.01 && h > 0.01) problems.push(`${a.key} overlaps ${b.key}`);
    }
  }
  if (Math.abs(area - box.w * box.h) > 0.5) problems.push(`covered ${area} of ${box.w * box.h}`);
  return { ok: problems.length === 0, panes: rects.length, box, problems };
}

/** Every visible pane: a pty at or above 80 × 24, xterm at the size told, drawn inside its body. */
function sizes(s) {
  const problems = [];
  for (const p of visible(s)) {
    if (p.told.cols < 80 || p.told.rows < 24) problems.push(`${p.key} told ${p.told.cols}x${p.told.rows}`);
    if (p.cols !== p.told.cols || p.rows !== p.told.rows) problems.push(`${p.key} is ${p.cols}x${p.rows}, told ${p.told.cols}x${p.told.rows}`);
    if (p.fit.cols !== p.told.cols || p.fit.rows !== p.told.rows) problems.push(`${p.key} fits ${p.fit.cols}x${p.fit.rows}, told ${p.told.cols}x${p.told.rows}`);
    const body = p.fit.body;
    if (p.drawn.w > body.w + 0.5 || p.drawn.h > body.h + 0.5) problems.push(`${p.key} drawn ${p.drawn.w}x${p.drawn.h} in a ${body.w}x${body.h} body`);
    const under = p.rect.w < s.floor.w || p.rect.h < s.floor.h;
    if (under !== p.scale < 1) problems.push(`${p.key} at ${p.rect.w}x${p.rect.h} has scale ${p.scale}`);
    // Below the floor the pty stays at the floor: exactly 80 columns or exactly 24 rows on
    // the axis that set the scale, and the floor or more on the other.
    if (p.scale < 1 && p.told.cols !== 80 && p.told.rows !== 24) problems.push(`${p.key} is scaled at ${p.told.cols}x${p.told.rows}, on neither floor`);
  }
  return { ok: problems.length === 0, problems };
}

/** The page's own count of WebGL contexts: live now, at most, and any the browser took. */
async function contexts(d) {
  return d.run('window.__nazarPanes.webgl()');
}

function sameTree(a, b) {
  const close = (x, y) => {
    if (typeof x === 'number' && typeof y === 'number') return Math.abs(x - y) < 1e-9;
    if (Array.isArray(x) && Array.isArray(y)) return x.length === y.length && x.every((one, i) => close(one, y[i]));
    if (x && y && typeof x === 'object' && typeof y === 'object') {
      const keys = new Set([...Object.keys(x), ...Object.keys(y)]);
      return [...keys].every((k) => close(x[k], y[k]));
    }
    return x === y;
  };
  return close(a, b);
}

/**
 * A gesture's resizes: exactly once for each terminal whose told size changed, none for
 * any other — in the page's call log and in the build's console both.
 */
function resizedOnce(before, after, logged, printed) {
  const changed = after.panes
    .filter((p) => {
      const was = byKey(before, p.key);
      return was !== undefined && p.told !== null && (was.told === null || was.told.cols !== p.told.cols || was.told.rows !== p.told.rows);
    })
    .map((p) => p.id)
    .sort((a, b) => a - b);
  const page = logged.filter((c) => c.cmd === 'pane_resize');
  const perId = {};
  for (const c of page) perId[c.id] = (perId[c.id] ?? 0) + 1;
  const console = printed
    .map((line) => /terminal (\d+) resized to (\d+)x(\d+)/u.exec(line))
    .filter(Boolean)
    .map((m) => Number(m[1]));
  const perIdConsole = {};
  for (const id of console) perIdConsole[id] = (perIdConsole[id] ?? 0) + 1;
  const pageIds = Object.keys(perId).map(Number).sort((a, b) => a - b);
  const consoleIds = Object.keys(perIdConsole).map(Number).sort((a, b) => a - b);
  const ok =
    JSON.stringify(pageIds) === JSON.stringify(changed) &&
    Object.values(perId).every((n) => n === 1) &&
    JSON.stringify(consoleIds) === JSON.stringify(changed) &&
    Object.values(perIdConsole).every((n) => n === 1);
  return { ok, changed, pageCalls: perId, consoleLines: perIdConsole };
}

/** Run one gesture and collect what it did. */
async function gesture(d, name, act) {
  const before = await d.snap();
  const from = (await d.calls(0)).total;
  d.console();
  const midway = await act(before, from);
  await sleep(450);
  const after = await d.snap();
  const logged = (await d.calls(from)).calls;
  const printed = d.console();
  const resized = resizedOnce(before, after, logged, printed);
  return { name, before, after, midway, resized };
}

function gripCentre(s, g) {
  return page(s, g.hit.x + g.hit.w / 2, g.hit.y + g.hit.h / 2);
}

function titleCentre(s, key) {
  const p = byKey(s, key);
  return page(s, p.rect.x + Math.min(p.rect.w / 2, 60), p.rect.y + 11);
}

function paneCentre(s, key) {
  const p = byKey(s, key);
  return page(s, p.rect.x + p.rect.w / 2, p.rect.y + p.rect.h / 2);
}

async function centreOfElement(d, selector, index = 0) {
  return d.run(`(() => { const e = document.querySelectorAll(${JSON.stringify(selector)})[${index}]; const r = e.getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; })()`);
}

async function readSize(d, key) {
  const found = await d.ask(
    key,
    'Write-Output ("SI" + "ZE=" + $Host.UI.RawUI.WindowSize.Width + "x" + $Host.UI.RawUI.WindowSize.Height)',
    'SIZE=(\\d+)x(\\d+)',
  );
  return found === null ? null : { cols: Number(found[1]), rows: Number(found[2]) };
}

async function shot(app, panesPage, name) {
  if (!shots) return;
  mkdirSync(shots, { recursive: true });
  const { data } = await app.cdp.send('Page.captureScreenshot', { format: 'png' }, panesPage.session);
  writeFileSync(path.join(shots, `${name}.png`), Buffer.from(data, 'base64'));
}

async function start(name) {
  const app = await launch(exe, scratch, name, ['--panes-alone']);
  const panesPage = await waitForPage(app, isPanes);
  if (panesPage === null) throw new Error(`${name}: the panes page never loaded`);
  const client = setClientSize(app.pid, SCREEN.w, SCREEN.h);
  const d = driver(app, panesPage);
  // Since N-WP26 the page opens no terminal by itself, so the first one comes from its New
  // button, pressed inside the page once the grid is ready and the window at 1920 x 1080.
  let loaded = null;
  for (const end = Date.now() + 30000; Date.now() < end && loaded === null; ) {
    const ready = await d.run(`document.getElementById('status')?.dataset.ready === 'true' && window.__nazarPanes !== undefined`);
    if (ready) loaded = await d.waitFor((s) => s.box.w === SCREEN.w, 10000);
    else await sleep(100);
  }
  if (loaded !== null) {
    const at = await centreOfElement(d, '#new');
    await d.click(at.x, at.y);
  }
  const ready = await d.waitFor(
    (s) => s.box.w === SCREEN.w && s.panes.length === 1 && s.panes[0].id !== null && s.panes[0].told !== null,
    30000,
  );
  return { app, panesPage, d, client, ready };
}

async function openTo(d, count, { button = true } = {}) {
  let s = await d.snap();
  let n = s.panes.length;
  while (n < count) {
    if (button || n % 2 === 0) {
      const at = await centreOfElement(d, '#new');
      await d.click(at.x, at.y);
    } else {
      // Ctrl+Shift+T, typed into the page; the focused terminal hands it to the grid.
      await d.key('T', 'KeyT', 84, 2 | 8);
    }
    n += 1;
    s = await d.waitFor((one) => one.panes.length === n, 10000, 50);
    if (s === null) throw new Error(`terminal ${n} never appeared`);
  }
  return d.waitFor((one) => one.panes.every((p) => p.id !== null), 30000);
}

async function promptsIn(d, keys) {
  for (const key of keys) {
    const end = Date.now() + 30000;
    while (Date.now() < end) {
      const lines = await d.text(key, 30);
      if (lines.some((line) => /^PS [A-Z]:\\/u.test(line))) break;
      await sleep(150);
    }
  }
}

/* ---- 1. gestures, and the kill test -------------------------------- */

async function gestures() {
  const { app, panesPage, d, client, ready } = await start('gestures');
  results.gestures = { pid: app.pid, client };
  let killed = false;
  try {
    check('the build window stays hidden, with a 1920 x 1080 client', client.clientWidth === SCREEN.w && client.clientHeight === SCREEN.h && client.visible === false, client);
    check('the first terminal, from the New button, was told its size once', ready !== null, ready?.panes?.[0]);
    if (ready === null) return;
    results.gestures.metrics = ready.metrics;
    results.gestures.cell = await d.run('window.__nazarPanes.cell');
    const floor = grid.paneFloor(ready.metrics);
    check('the floor is 80 x 24 measured cells plus the chrome, and min is a quarter of it',
      Math.abs(ready.floor.w - floor.w) < 1e-9 && Math.abs(ready.floor.h - floor.h) < 1e-9 && Math.abs(ready.min.w - floor.w / 4) < 1e-9 && Math.abs(ready.min.h - floor.h / 4) < 1e-9,
      { floor: ready.floor, min: ready.min, cell: ready.metrics.cell });

    // A. Twelve terminals: half from the button, half from Ctrl+Shift+T.
    const twelve = await openTo(d, 12, { button: false });
    await promptsIn(d, twelve.panes.map((p) => p.key));
    const s12 = await d.snap();
    results.gestures.twelve = {
      box: s12.box,
      order: s12.order,
      rects: s12.panes.map((p) => `${p.key} ${p.rect.x},${p.rect.y} ${p.rect.w}x${p.rect.h} → ${p.told.cols}x${p.told.rows} @${p.scale.toFixed(3)}`),
    };
    check('twelve terminals, automatic, as an even grid in the order they opened', s12.panes.length === 12 && !s12.manual && sameTree(s12.tree, tree.toStored({ tree: tree.evenGrid(s12.order, s12.box, s12.floor), manual: false }).tree), s12.order);
    const t12 = tiles(s12);
    check('twelve: every rectangle tiles the grid, no gap and no overlap', t12.ok, t12);
    const z12 = sizes(s12);
    check('twelve: every pty is 80 x 24 or more, drawn scaled inside its pane', z12.ok && visible(s12).every((p) => p.scale < 1), z12);
    const gl12 = s12.panes.filter((p) => p.renderer === 'webgl').length;
    results.gestures.renderers12 = { webgl: gl12, dom: 12 - gl12 };
    check('twelve: all twelve draw with WebGL', gl12 === 12 && s12.panes.every((p) => p.canvases > 0), results.gestures.renderers12);
    const ctx12 = await contexts(d);
    results.gestures.contexts12 = ctx12;
    check('twelve: twelve live WebGL contexts, never more than fourteen, none taken by the browser', ctx12.live === 12 && ctx12.peak <= 14 && ctx12.lostByBrowser === 0, ctx12);
    // Below the floor: twelve on 1080p are all under it, so each is drawn scaled and its pty
    // is exactly the floor on the axis that set the scale (`sizes` checks it per pane).
    results.gestures.floor = { floor: s12.floor, scales: [...new Set(s12.panes.map((p) => p.scale.toFixed(4)))], told: [...new Set(s12.panes.map((p) => `${p.told.cols}x${p.told.rows}`))] };
    check('twelve: every pane below the floor is drawn scaled, its pty at the floor', z12.ok && s12.panes.every((p) => p.scale < 1 && (p.told.cols === 80 || p.told.rows === 24)), results.gestures.floor);
    await shot(app, panesPage, 'twelve');

    // Two shells say what size they are.
    const asked = [];
    for (const key of [s12.order[0], s12.order[6]]) {
      const seen = await readSize(d, key);
      asked.push({ key, told: byKey(s12, key).told, shell: seen });
    }
    results.gestures.shellSizes = asked;
    check('two shells report the size their pty was told ($Host.UI.RawUI.WindowSize)', asked.every((a) => a.shell !== null && a.shell.cols === a.told.cols && a.shell.rows === a.told.rows), asked);

    // B. A settled window resize: a burst of four sizes 30 ms apart, then stillness.
    {
      const g = await gesture(d, 'window', async () => {
        resizeBurst(app.pid, [[1800, 1040], [1700, 1000], [1650, 960], [1600, 900]], 30);
        await sleep(700);
      });
      const t = tiles(g.after);
      results.gestures.window = { box: g.after.box, resized: g.resized };
      check('a burst of window resizes re-tiles and tells each changed pty once, after it settles', g.after.box.w === 1600 && g.resized.ok && g.resized.changed.length > 0 && t.ok && !g.after.manual, { box: g.after.box, resized: g.resized, tiles: t });
      const back = await gesture(d, 'window back', async () => {
        setClientSize(app.pid, SCREEN.w, SCREEN.h);
        await sleep(700);
      });
      check('and back to 1920 x 1080: once each again', back.after.box.w === SCREEN.w && back.resized.ok && tiles(back.after).ok, back.resized);
    }

    // C. Swap two panes of one size by dragging a title bar: no pty changes size.
    {
      const s = await d.snap();
      const [a, b] = [s.order[0], s.order[5]];
      const g = await gesture(d, 'swap', async (before) => {
        await d.drag(titleCentre(before, a), paneCentre(before, b));
      });
      const want = tree.swapPanes(tab(g.before), a, b);
      const ok = sameTree(g.after.tree, tree.toStored(want).tree) && g.after.manual === false;
      const moved = JSON.stringify(byKey(g.after, a).rect) === JSON.stringify(byKey(g.before, b).rect) && JSON.stringify(byKey(g.after, b).rect) === JSON.stringify(byKey(g.before, a).rect);
      results.gestures.swap = { a, b, resized: g.resized };
      check('swap: a title bar dropped on another pane swaps the two, and the tab stays automatic', ok && moved, { order: g.after.order });
      check('swap: two panes of one size swap with no resize at all', g.resized.ok && g.resized.changed.length === 0, g.resized);
      check('swap: still tiles', tiles(g.after).ok, tiles(g.after));
    }

    // D. An edge: the first pane's right edge, 100 px right. Nothing reflows mid-drag.
    let edgeKey;
    {
      const s = await d.snap();
      const grip = s.grips.find((g) => g.kind === 'edge' && g.edge === 'right' && g.id === s.order[0]);
      edgeKey = grip.id;
      const g = await gesture(d, 'edge', async (before, since) => {
        const from = gripCentre(before, grip);
        const hit = await d.run(`document.elementFromPoint(${from.x}, ${from.y})?.className`);
        const mid = await d.drag(from, { x: from.x + 100, y: from.y }, {
          midway: async () => {
            const now = await d.snap();
            const calls = (await d.calls(since)).calls.filter((c) => c.cmd === 'pane_resize');
            const printed = d.console(true).filter((l) => /resized to/u.test(l));
            return { dragging: now.dragging, resizeCallsSoFar: calls.length, resizesPrintedSoFar: printed.length, rect: byKey(now, grip.id).rect, scale: byKey(now, grip.id).scale };
          },
        });
        return { hit, ...mid };
      });
      const want = tree.resizePane(tab(g.before), g.before.box, grip.id, 'right', 100, g.before.min).tab;
      results.gestures.edge = { pane: grip.id, midway: g.midway, resized: g.resized };
      check('edge: the press lands on a column grip', /grip--x/u.test(g.midway.hit ?? ''), g.midway.hit);
      check('edge: mid-drag the border follows and nothing is resized yet', g.midway.dragging === true && g.midway.resizeCallsSoFar === 0 && g.midway.resizesPrintedSoFar === 0 && g.midway.rect.w === byKey(g.before, grip.id).rect.w + 100, g.midway);
      check('edge: the tree is resizePane(right, +100, min) of the tree before', sameTree(g.after.tree, tree.toStored(want).tree), { after: g.after.tree });
      check('edge: the first manual drag turns the tab manual', g.before.manual === false && g.after.manual === true);
      check('edge: each pty that changed is resized once, at the end of the drag', g.resized.ok && g.resized.changed.length >= 2, g.resized);
      check('edge: tiles, and every pty still 80 x 24 or more', tiles(g.after).ok && sizes(g.after).ok, { tiles: tiles(g.after), sizes: sizes(g.after) });
      // The neighbour that gave way went further below the floor: drawn smaller, its pty
      // still at the floor.
      const was = byKey(g.before, grip.id).rect;
      const right = g.before.panes.find((p) => p.rect.x === was.x + was.w && p.rect.y === was.y);
      const nb = right === undefined ? undefined : { before: right, after: byKey(g.after, right.key) };
      results.gestures.edge.neighbour = nb === undefined ? null : { key: nb.before.key, w: [nb.before.rect.w, nb.after.rect.w], scale: [nb.before.scale, nb.after.scale], told: [nb.before.told, nb.after.told] };
      check('edge: the neighbour gave way 100 px, is drawn smaller, and its pty stays at the floor', nb !== undefined && nb.after.rect.w === nb.before.rect.w - 100 && nb.after.scale < nb.before.scale && nb.after.told.cols === 80 && nb.after.told.rows >= 24, results.gestures.edge.neighbour);
    }

    // E. A corner where four panes meet, (+60, +40).
    {
      const s = await d.snap();
      const fourWay = s.grips.filter((g) => g.kind === 'corner').find((g) => {
        const around = [[-1, -1], [1, -1], [-1, 1], [1, 1]].map(([dx, dy]) => grid.paneAt(new Map(s.panes.map((p) => [p.key, p.rect])), g.at.x + dx, g.at.y + dy));
        return new Set(around).size === 4;
      });
      const g = await gesture(d, 'corner', async (before) => {
        const from = gripCentre(before, fourWay);
        const hit = await d.run(`document.elementFromPoint(${from.x}, ${from.y})?.className`);
        await d.drag(from, { x: from.x + 60, y: from.y + 40 });
        return { hit };
      });
      const want = tree.resizePaneCorner(tab(g.before), g.before.box, fourWay.id, fourWay.corner, 60, 40, g.before.min).tab;
      results.gestures.corner = { grip: fourWay, resized: g.resized };
      check('corner: the press lands on a corner grip where four panes meet', /grip--corner/u.test(g.midway.hit ?? ''), { hit: g.midway.hit, at: fourWay?.at });
      check('corner: the tree is resizePaneCorner(+60, +40, min) of the tree before', sameTree(g.after.tree, tree.toStored(want).tree));
      check('corner: each pty that changed is resized once', g.resized.ok && g.resized.changed.length >= 4, g.resized);
      check('corner: tiles, and every pty still 80 x 24 or more', tiles(g.after).ok && sizes(g.after).ok, { tiles: tiles(g.after), sizes: sizes(g.after) });
      await shot(app, panesPage, 'after-corner');
    }

    // F. Swap again, now that the two have different sizes: both are resized, once.
    {
      const s = await d.snap();
      const a = s.order[0];
      const b = s.order[s.order.length - 1];
      const g = await gesture(d, 'swap sizes', async (before) => {
        await d.drag(titleCentre(before, a), paneCentre(before, b));
      });
      const want = tree.swapPanes(tab(g.before), a, b);
      results.gestures.swapSized = { a, b, resized: g.resized };
      check('swap of two sizes: the tree is swapPanes of the tree before, still manual', sameTree(g.after.tree, tree.toStored(want).tree) && g.after.manual === true);
      check('swap of two sizes: each of the two is resized once', g.resized.ok && g.resized.changed.length === 2, g.resized);
    }

    // G. Zoom with a double-click, restore with Escape; again, and restore with a second double-click.
    {
      const s = await d.snap();
      const key = s.order[3];
      const zoom = await gesture(d, 'zoom', async (before) => {
        const at = titleCentre(before, key);
        await d.dblclick(at.x, at.y);
      });
      const z = zoom.after;
      const zp = byKey(z, key);
      results.gestures.zoom = { key, told: zp.told, resized: zoom.resized };
      check('zoom: a double-click on a title bar puts that terminal over the whole grid', z.zoomed === key && visible(z).length === 1 && zp.onPage.w === z.box.w && zp.onPage.h === z.box.h, { zoomed: z.zoomed, onPage: zp.onPage });
      check('zoom: above the floor it reflows at scale 1, more columns and rows', zp.scale === 1 && zp.told.cols > byKey(zoom.before, key).told.cols && zp.told.rows > byKey(zoom.before, key).told.rows, zp.told);
      check('zoom: only the zoomed pty is resized, once; the hidden ones keep their size', zoom.resized.ok && JSON.stringify(zoom.resized.changed) === JSON.stringify([zp.id]), zoom.resized);
      const zs = await readSize(d, key);
      check('zoom: the zoomed shell reports its new size', zs !== null && zs.cols === zp.told.cols && zs.rows === zp.told.rows, { shell: zs, told: zp.told });
      // A hidden terminal keeps running: a command typed into it is run and drawn.
      const hidden = z.order.find((k) => k !== key);
      const marker = `hidden-alive-${Date.now() % 100000}`;
      const alive = await d.ask(hidden, `Write-Output ("${marker.slice(0, 6)}" + "${marker.slice(6)}")`, `^${marker}$`);
      check('zoom: a hidden terminal keeps running', alive !== null && !byKey(await d.snap(), hidden).visible, { hidden, marker, seen: alive?.[0] });
      await shot(app, panesPage, 'zoomed');

      const esc = await gesture(d, 'unzoom with Escape', async () => {
        await d.key('Escape', 'Escape', 27);
      });
      check('unzoom: Escape (the keyboard is not in a terminal) restores the grid', esc.after.zoomed === null && visible(esc.after).length === 12 && tiles(esc.after).ok, { zoomed: esc.after.zoomed });
      check('unzoom: only that pty is resized back, once', esc.resized.ok && JSON.stringify(esc.resized.changed) === JSON.stringify([zp.id]) && byKey(esc.after, key).told.cols === byKey(zoom.before, key).told.cols, esc.resized);

      const again = await gesture(d, 'zoom again', async (before) => {
        const at = titleCentre(before, key);
        await d.dblclick(at.x, at.y);
      });
      const restore = await gesture(d, 'restore by double-click', async (before) => {
        const at = page(before, 60, 11);
        await d.dblclick(at.x, at.y);
      });
      check('zoom again, and a second double-click restores it; one resize each way', again.after.zoomed === key && restore.after.zoomed === null && again.resized.ok && restore.resized.ok && again.resized.changed.length === 1 && restore.resized.changed.length === 1, { again: again.resized, restore: restore.resized });
    }

    // H. Close a pane from its title bar: the manual tab gives its space to the neighbour.
    let closedId;
    {
      const s = await d.snap();
      const key = s.order[2];
      closedId = byKey(s, key).id;
      // Something running in it, to be ended with it: a ping in the foreground.
      await d.type(key, 'ping -t -w 5307 localhost');
      await sleep(1500);
      const appBorn = processes().find((p) => p.pid === app.pid)?.created ?? 0;
      const running = processes().filter((p) => /-w 5307/u.test(p.cmd ?? '') && p.created >= appBorn);
      const g = await gesture(d, 'close', async (before) => {
        const p = byKey(before, key);
        const at = page(before, p.rect.x + p.rect.w - 12, p.rect.y + 11);
        const hit = await d.run(`document.elementFromPoint(${at.x}, ${at.y})?.className`);
        await d.click(at.x, at.y);
        return { hit };
      });
      const want = tree.closePane(tab(g.before), key, g.before.box, g.before.floor);
      const logged = (await d.calls(0)).calls.filter((c) => c.cmd === 'pane_close' && c.id === closedId);
      const gone = await d.invoke('pane_write', { id: closedId, data: 'x' });
      results.gestures.close = { key, id: closedId, hit: g.midway.hit, resized: g.resized };
      check('close: the title bar button closes that pane; the tree is closePane of the tree before', g.midway.hit === 'pane__close' && sameTree(g.after.tree, tree.toStored(want).tree) && g.after.panes.length === 11 && g.after.manual === true, { order: g.after.order });
      check('close: pane_close went once, and its id now reaches nothing', logged.length === 1 && !gone.ok && /no terminal/u.test(gone.error), { logged: logged.length, gone });
      check('close: the neighbour that took the space is resized once, nobody else', g.resized.ok && g.resized.changed.length >= 1, g.resized);
      check('close: still tiles', tiles(g.after).ok, tiles(g.after));
      await sleep(500);
      const left = survivors(running);
      results.gestures.close.ping = { running: running.length, aliveAfter: left.length };
      check('close: the ping running in the closed pane ended with it', running.length === 1 && left.length === 0, results.gestures.close.ping);
      for (const p of left) endOwn(p.pid);
    }

    // I. Even out, from the bar.
    {
      const g = await gesture(d, 'even out', async () => {
        const at = await centreOfElement(d, '#even');
        await d.click(at.x, at.y);
      });
      const want = tree.evenOut(tab(g.before), g.before.box, g.before.floor);
      results.gestures.evenOut = { resized: g.resized };
      check('even out: the tab is automatic again, an even grid in its current order', g.after.manual === false && sameTree(g.after.tree, tree.toStored(want).tree), { order: g.after.order });
      check('even out: each pty that changed is resized once', g.resized.ok && g.resized.changed.length > 0, g.resized);
      check('even out: tiles, every pty 80 x 24 or more', tiles(g.after).ok && sizes(g.after).ok);
    }

    // J. Sixteen: fourteen WebGL, the two smallest on the DOM. Then back to twelve.
    {
      const s16 = await openTo(d, 16);
      await sleep(800);
      const s = await d.snap();
      const gl = s.panes.filter((p) => p.renderer === 'webgl');
      const dom = s.panes.filter((p) => p.renderer === 'dom');
      const want = grid.webglPanes(s.panes.map((p) => ({ id: p.key, area: p.rect.w * p.rect.h, visible: p.visible, eligible: true })));
      results.gestures.renderers16 = {
        webgl: gl.length,
        dom: dom.map((p) => `${p.key} ${p.rect.w}x${p.rect.h} domRows=${p.domRows} canvases=${p.canvases}`),
        lost: s.panes.filter((p) => p.webglLost).map((p) => p.key),
      };
      check('sixteen: fourteen WebGL and two DOM, the DOM ones the two smallest', s16 !== null && gl.length === 14 && dom.length === 2 && dom.every((p) => !want.has(p.key) && p.domRows), results.gestures.renderers16);
      check('sixteen: tiles', tiles(s).ok, tiles(s));
      const ctx16 = await contexts(d);
      results.gestures.contexts16 = ctx16;
      check('sixteen: fourteen live WebGL contexts, never more at any moment, none taken by the browser', ctx16.live === 14 && ctx16.peak <= 14 && ctx16.lostByBrowser === 0, ctx16);
      await shot(app, panesPage, 'sixteen');
      for (const key of s.order.slice(12)) {
        const snapNow = await d.snap();
        const before = snapNow.panes.length;
        const p = byKey(snapNow, key);
        const at = page(snapNow, p.rect.x + p.rect.w - 12, p.rect.y + 11);
        await d.click(at.x, at.y);
        await d.waitFor((one) => one.panes.length === before - 1, 5000, 50);
      }
      await sleep(500);
      const back = await d.snap();
      const glBack = back.panes.filter((p) => p.renderer === 'webgl').length;
      check('back to twelve: the renderer budget re-decided, all twelve WebGL', back.panes.length === 12 && glBack === 12, { webgl: glBack });

      // A context lost as the browser would lose it: the pane falls back to the DOM about
      // three seconds later (xterm.js waits for a restore first) and still draws.
      const victim = back.order[1];
      const lost = await d.run(`(() => {
        for (const c of document.querySelectorAll('.pane[data-key=${JSON.stringify(victim)}] canvas')) {
          const gl = c.getContext('webgl2');
          if (gl) { gl.getExtension('WEBGL_lose_context').loseContext(); return true; }
        }
        return false;
      })()`);
      const fellBack = await d.waitFor((one) => byKey(one, victim)?.renderer === 'dom', 10000, 100);
      const marker = `after-loss-${Date.now() % 100000}`;
      const drawn = fellBack === null ? null : await d.ask(victim, `Write-Output ("${marker.slice(0, 6)}" + "${marker.slice(6)}")`, `^${marker}$`);
      const after = await d.snap();
      const ctxLoss = await contexts(d);
      results.gestures.contextLoss = {
        pane: victim,
        renderer: byKey(after, victim).renderer,
        domRows: byKey(after, victim).domRows,
        webgl: after.panes.filter((p) => p.renderer === 'webgl').length,
        contexts: ctxLoss,
      };
      check('a lost context: that pane falls back to the DOM and keeps drawing; the others keep WebGL', lost && fellBack !== null && drawn !== null && byKey(after, victim).webglLost === true && byKey(after, victim).domRows && results.gestures.contextLoss.webgl === 11, results.gestures.contextLoss);
      check('a lost context: counted once as the browser\'s, and the live count never passed fourteen', ctxLoss.lostByBrowser === 1 && ctxLoss.live === 11 && ctxLoss.peak <= 14, ctxLoss);
    }

    // K. The kill test, with twelve panes: grandchildren in four of them.
    {
      const s = await d.snap();
      const keys = s.order;
      await d.type(keys[0], "Start-Process -WindowStyle Hidden -FilePath ping -ArgumentList '-t','-w','5302','localhost'");
      await sleep(1500);
      await d.type(keys[0], 'ping -t -w 5301 localhost');
      await d.type(keys[4], 'cmd /c "start /b ping -t -w 5303 localhost"');
      await sleep(1500);
      await d.type(keys[4], 'ping -t -w 5304 localhost');
      await d.type(keys[8], 'ping -t -w 5305 localhost');
      await d.type(keys[11], 'ping -t -w 5306 localhost');
      await sleep(3000);
      app.cdp.close();

      const all = processes();
      const treeOfApp = below(all, app.pid);
      const appBorn = all.find((p) => p.pid === app.pid)?.created ?? 0;
      const marked = all.filter((p) => /-w 530[1-6]/u.test(p.cmd ?? '') && p.created >= appBorn && !treeOfApp.some((q) => q.pid === p.pid));
      const recorded = [...treeOfApp, ...marked];
      const pings = recorded.filter((p) => /-w 530[1-6]/u.test(p.cmd ?? ''));
      const shells = recorded.filter((p) => /^pwsh/iu.test(p.name));
      const killedAt = Date.now();
      execFileSync('taskkill', ['/F', '/PID', String(app.pid)], { stdio: 'ignore' });
      killed = true;
      const goneAt = new Map();
      const watchUntil = Date.now() + 10000;
      while (goneAt.size < recorded.length && Date.now() < watchUntil) {
        for (const p of recorded) if (!goneAt.has(p.pid) && !exists(p.pid)) goneAt.set(p.pid, Date.now() - killedAt);
        await sleep(25);
      }
      const lastGone = {};
      for (const p of recorded) {
        const at = goneAt.get(p.pid);
        if (at !== undefined) lastGone[p.name] = Math.max(lastGone[p.name] ?? 0, at);
      }
      const wait = 10000 - (Date.now() - killedAt);
      if (wait > 0) await sleep(wait);
      const alive = survivors(recorded).map((p) => `${p.name} ${p.pid}`);
      const names = {};
      for (const p of recorded) names[p.name] = (names[p.name] ?? 0) + 1;
      results.kill = {
        recorded: recorded.length,
        byName: names,
        shells: shells.length,
        pings: pings.length,
        allGoneByMs: goneAt.size === recorded.length ? Math.max(...goneAt.values()) : null,
        lastGoneByName: lastGone,
        aliveAfter10s: alive,
      };
      check('kill: twelve shells and six pings were running', shells.length >= 12 && pings.length === 6, { shells: shells.length, pings: pings.length });
      check('kill: nothing recorded outlived taskkill /F /PID on the build', alive.length === 0, results.kill);
      for (const p of survivors(pings)) endOwn(p.pid);
    }
  } finally {
    if (!killed) {
      try {
        app.cdp.close();
      } catch {}
      endOwn(app.pid);
    }
  }
}

/* ---- 2. the flood -------------------------------------------------- */

// Numbered lines, each stamped with the shell's clock, for `ms` and then a last line saying
// how many. `lines` writes one line per call, which is as fast as a PowerShell loop goes;
// `blocks` writes a hundred numbered lines per call, which is as fast as ConPTY goes. The
// stamp is what the page's newest line is aged by.
const FLOODS = {
  lines: (ms) =>
    `$pad = 'x' * 40; $sw = [Diagnostics.Stopwatch]::StartNew(); $i = 0; $out = [Console]::Out; while ($sw.ElapsedMilliseconds -lt ${ms}) { $i++; $out.WriteLine("F $i " + [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds() + " $pad") }; $out.WriteLine("FLOOD" + "-DONE $i " + $sw.ElapsedMilliseconds)`,
  blocks: (ms) =>
    `$pad = 'x' * 40; $sw = [Diagnostics.Stopwatch]::StartNew(); $i = 0; $out = [Console]::Out; $sb = [Text.StringBuilder]::new(); while ($sw.ElapsedMilliseconds -lt ${ms}) { [void]$sb.Clear(); $t = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds(); for ($k = 0; $k -lt 100; $k++) { $i++; [void]$sb.Append('F ').Append($i).Append(' ').Append($t).Append(' ').AppendLine($pad) }; $out.Write($sb.ToString()) }; $out.WriteLine("FLOOD" + "-DONE $i " + $sw.ElapsedMilliseconds)`,
  // Throughput only: one stamped line and two thousand numbered ones per call, built once.
  // The newest line on screen is rarely a stamped one, so this kind reports no ages.
  bulk: (ms) =>
    `$pad = 'x' * 40; $s = [string]::Join("\`r\`n", (1..2000 | ForEach-Object { "f $_ $pad" })) + "\`r\`n"; $sw = [Diagnostics.Stopwatch]::StartNew(); $i = 0; $out = [Console]::Out; while ($sw.ElapsedMilliseconds -lt ${ms}) { $i++; $out.Write("F $i " + [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds() + " $pad\`r\`n" + $s) }; $out.WriteLine("FLOOD" + "-DONE $i " + $sw.ElapsedMilliseconds)`,
};
const floodKind = option('--flood-kind') ?? 'blocks';
const FLOOD = FLOODS[floodKind];

/** Type a key into a quiet terminal and time its echo: until it arrives, and until xterm has parsed it. */
async function echo(d, key, id, char) {
  return d.run(`(async () => {
    const api = window.__nazarPanes;
    const key = ${JSON.stringify(key)};
    const t0 = performance.now();
    await window.__TAURI__.core.invoke('pane_write', { id: ${id}, data: ${JSON.stringify(char)} });
    for (;;) {
      const first = api.stats(key).recent.find((one) => one.arrived >= t0);
      if (first && first.parsed !== null) return { ms: first.parsed - t0, arrivedMs: first.arrived - t0, parseWaitMs: first.parsed - first.arrived };
      if (performance.now() - t0 > 15000) return { timeout: true };
      await new Promise((r) => setTimeout(r, 1));
    }
  })()`, true);
}

const summary = (list) => ({
  p50: percentile(list, 50),
  p95: percentile(list, 95),
  max: list.length ? Math.max(...list) : null,
});

function percentile(values, p) {
  if (values.length === 0) return null;
  const sorted = [...values].sort((a, b) => a - b);
  return sorted[Math.min(sorted.length - 1, Math.floor((p / 100) * sorted.length))];
}

function memoryOf(pid) {
  try {
    return Math.round(Number(pwsh(`(Get-Process -Id ${pid}).PrivateMemorySize64`).trim()) / (1024 * 1024));
  } catch {
    return null;
  }
}

async function flood() {
  const { app, d, ready } = await start('flood');
  results.flood = { pid: app.pid };
  try {
    if (ready === null) {
      check('flood: the page started', false);
      return;
    }
    await openTo(d, floodCount + 1);
    const s = await d.snap();
    await promptsIn(d, s.order);
    const quiet = s.order[0];
    const quietId = byKey(s, quiet).id;
    const loud = s.order.slice(1);
    const memory = [{ at: 'before', mb: memoryOf(app.pid) }];
    // The quiet terminal's echo with nothing else going on, for comparison.
    const idle = [];
    for (let n = 0; n < 10; n += 1) {
      idle.push(await echo(d, quiet, quietId, n % 2 === 0 ? 'x' : '\x7f'));
      await sleep(150);
    }
    const ms = floodSeconds * 1000;
    const started = Date.now();
    for (const key of loud) await d.type(key, FLOOD(ms));

    const ages = [];
    const backlogs = [];
    const echoes = [];
    const done = new Map();
    let peakBacklog = 0;
    let lastMemory = Date.now();
    let probe = 0;
    while (done.size < loud.length && Date.now() - started < ms + 120000) {
      // How old the newest line on each flooding terminal's screen is.
      const sample = await d.run(`(() => {
        const api = window.__nazarPanes;
        const now = Date.now();
        const out = { ages: {}, backlog: {}, done: {} };
        for (const key of ${JSON.stringify(loud)}) {
          const lines = api.text(key, 6);
          for (let i = lines.length - 1; i >= 0; i -= 1) {
            const f = /^F (\\d+) (\\d+) /.exec(lines[i]);
            if (f) { out.ages[key] = now - Number(f[2]); break; }
          }
          const fin = lines.map((l) => /^FLOOD-DONE (\\d+) (\\d+)/.exec(l)).find(Boolean);
          if (fin) out.done[key] = { lines: Number(fin[1]), ms: Number(fin[2]), at: now };
          const st = api.stats(key);
          out.backlog[key] = st.received - st.parsed;
        }
        return out;
      })()`);
      for (const [key, age] of Object.entries(sample.ages)) if (!done.has(key)) ages.push({ t: Date.now() - started, key, age });
      const total = Object.values(sample.backlog).reduce((a, b) => a + b, 0);
      backlogs.push({ t: Date.now() - started, total });
      peakBacklog = Math.max(peakBacklog, total);
      for (const [key, fin] of Object.entries(sample.done)) if (!done.has(key)) done.set(key, { ...fin, seenAfterMs: Date.now() - started });
      // The quiet terminal's echo: a key typed, and the time until xterm has parsed what came back.
      if (Date.now() - started < ms) {
        const char = echoes.length % 2 === 0 ? 'x' : '\x7f';
        echoes.push({ t: Date.now() - started, ...(await echo(d, quiet, quietId, char)) });
      }
      probe += 1;
      if (Date.now() - lastMemory > 3000) {
        memory.push({ at: `${Math.round((Date.now() - started) / 1000)} s`, mb: memoryOf(app.pid) });
        lastMemory = Date.now();
      }
      await sleep(250);
    }
    memory.push({ at: 'end', mb: memoryOf(app.pid) });

    const final = await d.snap();
    const parsed = loud.reduce((sum, key) => sum + byKey(final, key).stats.parsed, 0);
    const finishedAt = Math.max(...[...done.values()].map((v) => v.seenAfterMs));
    const echoMs = echoes.filter((e) => typeof e.ms === 'number').map((e) => e.ms);
    const agesDuring = ages.filter((a) => a.t <= ms).map((a) => a.age);
    const agesLater = ages.filter((a) => a.t > ms).map((a) => a.age);
    const between = (from, to) => ages.filter((a) => a.t >= from && a.t < to).map((a) => a.age);
    const firstSecs = between(1000, 3000);
    const lastSecs = between(ms - 2000, ms);
    results.flood = {
      ...results.flood,
      terminals: loud.length,
      seconds: floodSeconds,
      linesWritten: Object.fromEntries([...done].map(([k, v]) => [k, v.lines])),
      totalLines: [...done.values()].reduce((a, v) => a + v.lines, 0),
      bytesParsed: parsed,
      megabytesPerSecond: Number((parsed / (1024 * 1024) / (finishedAt / 1000)).toFixed(2)),
      allDoneOnScreenAfterMs: done.size === loud.length ? finishedAt : null,
      screenBehindAtEndMs: done.size === loud.length ? finishedAt - ms : null,
      ageOfNewestLineMs: {
        p50: percentile(agesDuring, 50),
        p95: percentile(agesDuring, 95),
        max: Math.max(...agesDuring, 0),
        meanSeconds1to3: firstSecs.length ? Math.round(firstSecs.reduce((a, b) => a + b, 0) / firstSecs.length) : null,
        meanLastTwoSeconds: lastSecs.length ? Math.round(lastSecs.reduce((a, b) => a + b, 0) / lastSecs.length) : null,
        maxAfterTheShellsStopped: agesLater.length ? Math.max(...agesLater) : null,
      },
      pageBacklogBytes: { peak: peakBacklog, p95: percentile(backlogs.map((b) => b.total), 95) },
      quietEcho: {
        samples: echoMs.length,
        timeouts: echoes.filter((e) => e.timeout).length,
        ...summary(echoMs),
        arrivedMs: summary(echoes.filter((e) => typeof e.arrivedMs === 'number').map((e) => e.arrivedMs)),
        parseWaitMs: summary(echoes.filter((e) => typeof e.parseWaitMs === 'number').map((e) => e.parseWaitMs)),
      },
      quietEchoIdle: {
        ...summary(idle.filter((e) => typeof e.ms === 'number').map((e) => e.ms)),
        arrivedMs: summary(idle.filter((e) => typeof e.arrivedMs === 'number').map((e) => e.arrivedMs)),
      },
      kind: floodKind,
      memoryMb: memory,
    };
    // Close every terminal so the debug build prints what each reader read, held and waited.
    for (const key of final.order) {
      const p = byKey(await d.snap(), key);
      const at = page(final, p.rect.x + p.rect.w - 12, p.rect.y + 11);
      await d.click(at.x, at.y);
      await sleep(60);
    }
    await sleep(800);
    const closed = d
      .console()
      .map((l) => /terminal (\d+) closed: (\d+) bytes read, at most (\d+) unacknowledged, the reader waited (\d+) ms/u.exec(l))
      .filter(Boolean)
      .map((m) => ({ id: Number(m[1]), read: Number(m[2]), unackedHighWater: Number(m[3]), waitedMs: Number(m[4]) }));
    results.flood.readers = {
      unackedHighWaterBytes: { max: Math.max(...closed.map((c) => c.unackedHighWater), 0) },
      waitedForThePageMs: closed.filter((c) => c.id !== quietId).map((c) => c.waitedMs),
    };
    check('flood: every flooding terminal finished and its last line reached the screen', done.size === loud.length, { done: done.size });
  } finally {
    try {
      app.cdp.close();
    } catch {}
    endOwn(app.pid);
  }
}

try {
  if (only === undefined || only === 'gestures') await gestures();
  if (only === undefined || only === 'flood') await flood();
} catch (error) {
  check('the run finished', false, String(error?.stack ?? error));
}
results.failed = failed;
console.log(JSON.stringify(results, null, 2));
await sleep(500);
try {
  rmSync(scratch, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
} catch {}
process.exit(failed === 0 ? 0 : 1);
