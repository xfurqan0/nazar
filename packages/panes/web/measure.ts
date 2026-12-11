/**
 * The cell the grid lays out with, measured off a real terminal (N-WP25).
 *
 * The two renderers do not draw the same cell. The DOM renderer keeps the font's
 * fractional advance (7.22 px for Cascadia Mono at 13 px, say); the WebGL renderer floors
 * it to whole device pixels so its glyph atlas stays sharp (7 px). A pane that computed
 * its columns from its own renderer's cell would change size — and resize its
 * pseudo-terminal — every time the renderer budget moved it from one to the other. So
 * both are measured once, the larger is taken on each axis, and every pane's columns and
 * rows come from that: whichever renderer draws it, its cells fit.
 *
 * Read from what the renderers lay out — the DOM renderer's screen element and the WebGL
 * renderer's canvas, both sized by xterm.js to exactly `cols × cell` — over a wide probe
 * terminal, so a rounding of half a pixel spreads over two hundred cells. No private API.
 */
import type { Size } from '../src/tree.ts';
import { makeTerminal, makeWebgl, releaseWebgl, trackWebgl } from './terminal.ts';

const PROBE: { readonly cols: number; readonly rows: number } = { cols: 200, rows: 50 };

/** N-WP23's planning numbers, for a page that could not measure at all. */
const FALLBACK: Size = { w: 8, h: 17 };

function frame(): Promise<void> {
  return new Promise((resolve) => requestAnimationFrame(() => resolve()));
}

function styleSize(element: Element | null): Size | null {
  if (!(element instanceof HTMLElement)) return null;
  const w = Number.parseFloat(element.style.width);
  const h = Number.parseFloat(element.style.height);
  return w > 0 && h > 0 ? { w, h } : null;
}

export interface CellMeasure {
  readonly cell: Size;
  readonly dom: Size | null;
  readonly webgl: Size | null;
}

export async function measureCell(): Promise<CellMeasure> {
  const host = document.createElement('div');
  host.setAttribute('aria-hidden', 'true');
  host.style.cssText = 'position:fixed;left:-20000px;top:0;visibility:hidden;width:4000px;height:2000px;';
  document.body.append(host);
  const term = makeTerminal(PROBE);
  let dom: Size | null = null;
  let webgl: Size | null = null;
  try {
    term.open(host);
    await frame();
    const screen = styleSize(host.querySelector('.xterm-screen'));
    if (screen !== null) dom = { w: screen.w / PROBE.cols, h: screen.h / PROBE.rows };
    const addon = makeWebgl();
    if (addon !== null) {
      let gl: WebGL2RenderingContext | null = null;
      try {
        term.loadAddon(addon);
        gl = trackWebgl(term.element);
        await frame();
        const canvas = styleSize(host.querySelector('.xterm-screen canvas'));
        if (canvas !== null) webgl = { w: canvas.w / PROBE.cols, h: canvas.h / PROBE.rows };
      } catch {
        // No WebGL here: the DOM's cell is the only one any pane will draw with.
      } finally {
        addon.dispose();
        // Given back now: a disposed addon's context otherwise counts against the
        // browser's sixteen until its canvas is collected (terminal.ts).
        releaseWebgl(gl);
      }
    }
  } finally {
    term.dispose();
    host.remove();
  }
  const widths = [dom?.w, webgl?.w].filter((one): one is number => one !== undefined && one > 0);
  const heights = [dom?.h, webgl?.h].filter((one): one is number => one !== undefined && one > 0);
  const cell = {
    w: widths.length > 0 ? Math.max(...widths) : FALLBACK.w,
    h: heights.length > 0 ? Math.max(...heights) : FALLBACK.h,
  };
  return { cell, dom, webgl };
}
