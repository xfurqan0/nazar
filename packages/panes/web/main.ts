/**
 * The grid page's entry (N-WP25), bundled by `node scripts/build-desktop.mjs --stage`
 * into `apps/desktop/shell/vendor/panes.js` and loaded by `apps/desktop/shell/panes.html`
 * after xterm.js and its WebGL addon.
 *
 * One grid for now: tabs come from the canvas in N-WP26. The folder field is where a new
 * terminal opens (empty: home). The page opens one terminal when it loads, as N-WP24's
 * did, so the grid is never shown empty for no reason.
 */
import { available, calls } from './ipc.ts';
import { measureCell } from './measure.ts';
import { webglContexts, xtermLoaded } from './terminal.ts';
import { CHROME, GridPage, metricsFor } from './view.ts';

function element<T extends HTMLElement>(id: string, kind: new () => T): T {
  const found = document.getElementById(id);
  if (!(found instanceof kind)) throw new Error(`the page has no #${id}`);
  return found;
}

const status = element('status', HTMLElement);
const folder = element('folder', HTMLInputElement);
const bar = element('bar', HTMLFormElement);
const evenOut = element('even', HTMLButtonElement);
const grid = element('grid', HTMLElement);
const empty = element('empty', HTMLElement);

const root = document.documentElement.style;
root.setProperty('--pane-title', `${CHROME.title}px`);
root.setProperty('--pane-border', `${CHROME.border}px`);
root.setProperty('--pane-pad-left', `${CHROME.padLeft}px`);
root.setProperty('--pane-pad-top', `${CHROME.padTop}px`);

async function start(): Promise<void> {
  if (!xtermLoaded()) {
    // A build that skipped `node scripts/build-desktop.mjs --stage`; build.rs refuses to
    // compile without it, so this is a copy of the page opened some other way.
    status.textContent = 'xterm.js is missing from vendor/ — run node scripts/build-desktop.mjs --stage';
    return;
  }
  if (!available()) {
    status.textContent = 'this page runs only inside the Nazar desktop shell';
    return;
  }
  await document.fonts.ready;
  const measured = await measureCell();
  const page = new GridPage({ grid, status, empty }, metricsFor(measured.cell), () => folder.value.trim());

  // Read by scripts/panes-grid-acceptance.mjs over the DevTools port. Geometry, sizes and
  // counters only; it changes nothing.
  Object.defineProperty(window, '__nazarPanes', {
    value: Object.freeze({
      snapshot: () => page.snapshot(),
      text: (key: string, count?: number) => page.text(key, count),
      keyOf: (id: number) => page.keyOf(id),
      stats: (key: string) => page.stats(key),
      calls: (from?: number) => calls(from),
      webgl: () => webglContexts(),
      cell: measured,
    }),
  });

  bar.addEventListener('submit', (event) => {
    event.preventDefault();
    page.add(folder.value.trim());
  });
  evenOut.addEventListener('click', () => page.evenOut());

  // Shortcuts typed outside a terminal; inside one, the terminal hands them over itself.
  document.addEventListener('keydown', (event) => {
    if (event.target instanceof Element && event.target.closest('.xterm') !== null) return;
    if (event.target === folder && !(event.ctrlKey && event.shiftKey)) return;
    if (page.shortcut(event)) return;
    if (event.key === 'Escape' && page.zoomed !== null) {
      event.preventDefault();
      page.unzoom();
    }
  });

  // Another screen, another pixel ratio, another cell: measure again and re-fit.
  const watchRatio = (): void => {
    matchMedia(`(resolution: ${window.devicePixelRatio}dppx)`).addEventListener(
      'change',
      () => {
        void measureCell().then((again) => page.remeasure(metricsFor(again.cell)));
        watchRatio();
      },
      { once: true },
    );
  };
  watchRatio();

  page.add(folder.value.trim());
}

void start().catch((error: unknown) => {
  status.textContent = `the grid could not start: ${String(error)}`;
});
