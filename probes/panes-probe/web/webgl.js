// Q3: open xterm.js terminals with the WebGL addon one at a time until WebView2 starts
// dropping contexts, then check that a terminal whose context was lost goes on drawing
// with the DOM renderer.
//
// Two signals per terminal: the canvas's own `webglcontextlost` event, which fires the
// moment the browser takes the context, and the addon's `onContextLoss`, which xterm.js
// fires only after waiting for a restore that does not come. The handler disposes the
// addon, which is xterm's documented way back to the DOM renderer.
import { frames, report, sleep, violations } from './shared.js';

const MAX = 64;
const AFTER_FIRST_LOSS = 8;
const status = document.getElementById('status');
const grid = document.getElementById('grid');
const out = { userAgent: navigator.userAgent, steps: [], rawLosses: [], addonLosses: [], failures: [] };
const started = performance.now();
const now = () => Math.round(performance.now() - started);

{
  const probe = document.createElement('canvas').getContext('webgl2');
  if (probe) {
    const info = probe.getExtension('WEBGL_debug_renderer_info');
    out.gpu = info ? probe.getParameter(info.UNMASKED_RENDERER_WEBGL) : probe.getParameter(probe.RENDERER);
    probe.getExtension('WEBGL_lose_context')?.loseContext();
  } else {
    out.gpu = 'webgl2 unavailable';
  }
}

const terms = [];

// The browser's own signal, caught where it cannot be missed: every WebGL context the addon
// asks for while terminal `creating` is loading gets a `webglcontextlost` listener on its
// canvas, whichever canvas that is.
let creating = null;
const realGetContext = HTMLCanvasElement.prototype.getContext;
HTMLCanvasElement.prototype.getContext = function getContext(type, ...rest) {
  const context = realGetContext.call(this, type, ...rest);
  const entry = creating;
  if (context && entry && (type === 'webgl2' || type === 'webgl') && !this.probeHooked) {
    this.probeHooked = true;
    this.addEventListener('webglcontextlost', () => {
      entry.rawLost = true;
      out.rawLosses.push({ terminal: entry.n, openAtTheTime: terms.length, atMs: now() });
    });
  }
  return context;
};

function liveWebgl() {
  return terms.filter((t) => t.addon !== null && !t.rawLost).length;
}

async function verifyFallback(entry) {
  const marker = `after-loss-${entry.n}`;
  entry.term.write(`\r\n${marker}\r\n`);
  await frames(3);
  const rows = entry.term.element.querySelector('.xterm-rows');
  entry.fallback = {
    canvasesLeft: entry.term.element.querySelectorAll('canvas').length,
    domRowsPresent: Boolean(rows),
    markerDrawnInDom: Boolean(rows && rows.textContent.includes(marker)),
  };
}

let firstLossAt = null;
for (let n = 1; n <= MAX; n += 1) {
  status.textContent = `terminal ${n}`;
  const cell = document.createElement('div');
  cell.className = 'cell';
  grid.appendChild(cell);
  const term = new Terminal({ cols: 40, rows: 8, fontFamily: 'Consolas, monospace', fontSize: 12 });
  term.open(cell);
  const entry = { n, term, addon: null, rawLost: false, fallback: null };
  terms.push(entry);
  try {
    const addon = new WebglAddon.WebglAddon();
    addon.onContextLoss(() => {
      out.addonLosses.push({ terminal: n, openAtTheTime: terms.length, atMs: now() });
      addon.dispose();
      entry.addon = null;
      verifyFallback(entry);
    });
    creating = entry;
    term.loadAddon(addon);
    creating = null;
    entry.addon = addon;
  } catch (error) {
    creating = null;
    out.failures.push({ terminal: n, error: String(error) });
  }
  term.write(`terminal ${n}\r\nwebgl: ${entry.addon ? 'yes' : 'no'}\r\n`);
  await frames(2);
  await sleep(60);
  out.steps.push({ open: n, liveWebgl: liveWebgl(), rawLosses: out.rawLosses.length });
  if (firstLossAt === null && (out.rawLosses.length > 0 || out.failures.length > 0)) firstLossAt = n;
  if (firstLossAt !== null && n >= firstLossAt + AFTER_FIRST_LOSS) break;
}

// xterm.js waits for a restore before it calls onContextLoss; give it time.
status.textContent = 'waiting for onContextLoss';
const waitStart = performance.now();
while (out.addonLosses.length < out.rawLosses.length && performance.now() - waitStart < 15000) await sleep(100);
await sleep(500);

out.firstLossWhenOpen = firstLossAt;
out.openAtEnd = terms.length;
out.liveWebglAtEnd = liveWebgl();
out.lostTerminals = out.rawLosses.map((l) => l.terminal);
out.fallbacks = terms.filter((t) => t.fallback).map((t) => ({ terminal: t.n, ...t.fallback }));
out.cspViolations = violations.slice();
status.textContent = 'done';
await report('webgl-result', out);
