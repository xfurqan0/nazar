/**
 * The grid page's entry (N-WP25, N-WP26), bundled by `node scripts/build-desktop.mjs --stage`
 * into `apps/desktop/shell/vendor/panes.js` and loaded by `apps/desktop/shell/panes.html`
 * after xterm.js and its WebGL addon.
 *
 * Since N-WP26 the page has no folder field: a terminal opens in the folder of the tab it
 * is opened in, which the shell decides from what the canvas told it, and the page never
 * sees a project's path. The bar carries the canvas's tabs and the window's three views.
 * And it opens nothing by itself: with the module on, this page is created at every start
 * — the hidden one at login included — and a shell started then would be a process nobody
 * asked for.
 */
import { available, calls, invoke, onChanged, setGeneration } from './ipc.ts';
import { measureCell } from './measure.ts';
import { webglContexts, xtermLoaded } from './terminal.ts';
import type { PaneContext } from './view.ts';
import { CHROME, GridPage, metricsFor } from './view.ts';

/** The keys a browser reloads a page with: F5 and Ctrl+F5, Ctrl+R and Ctrl+Shift+R, the refresh key. */
function reloads(event: KeyboardEvent): boolean {
  if (event.key === 'F5' || event.key === 'BrowserRefresh') return true;
  return event.ctrlKey && !event.altKey && !event.metaKey && event.code === 'KeyR';
}

function element<T extends HTMLElement>(id: string, kind: new () => T): T {
  const found = document.getElementById(id);
  if (!(found instanceof kind)) throw new Error(`the page has no #${id}`);
  return found;
}

const status = element('status', HTMLElement);
const add = element('new', HTMLButtonElement);
const evenOut = element('even', HTMLButtonElement);
const grid = element('grid', HTMLElement);
const empty = element('empty', HTMLElement);
const tabs = element('tabs', HTMLElement);
const views = element('views', HTMLElement);
// N-WP28: Close all, and the question asked before an agent ends.
const closeAll = element('close-all', HTMLButtonElement);
const ask = {
  dialog: element('ask', HTMLDialogElement),
  title: element('ask-title', HTMLElement),
  agents: element('ask-agents', HTMLElement),
  end: element('ask-end', HTMLButtonElement),
  keep: element('ask-keep', HTMLButtonElement),
};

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
  const page = new GridPage({ grid, status, empty, tabs, views, closeAll, ask }, metricsFor(measured.cell));
  page.wireViews();

  const context = await invoke<PaneContext>('pane_context', {});
  // N-WP26s: this page's generation, named by every terminal it opens.
  setGeneration(context.generation);
  page.setContext(context);
  // The shell says when the canvas's tabs, the view or the switches changed; the event
  // carries nothing, and the page asks again.
  onChanged(() => {
    void invoke<PaneContext>('pane_context', {}).then((next) => page.setContext(next));
  });

  // Read by the acceptance scripts over the DevTools port, and **only in a debug build**:
  // `text` reads what a terminal shows, which no release build may expose to anything but
  // the person looking at it. Geometry, sizes and counters otherwise; it changes nothing.
  if (context.debug) {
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
  }

  add.addEventListener('click', () => page.add());
  evenOut.addEventListener('click', () => page.evenOut());
  closeAll.addEventListener('click', () => page.closeTab());

  // N-WP26s: reloading this page ends every terminal, so nothing on it reloads it. The shell
  // turns WebView2's browser keys off for this webview; this is the page's half, for a
  // runtime where that setting did not take — and it runs in the capture phase, before
  // xterm.js, so F5 in a terminal is the program's key and never the page's. The browser's
  // own menu is kept inside a terminal, where it is the text field's (copy, paste) and has
  // no Reload; everywhere else on the page it is not shown.
  window.addEventListener(
    'keydown',
    (event) => {
      if (reloads(event) && !(event.target instanceof Element && event.target.closest('.xterm') !== null)) {
        event.preventDefault();
      }
    },
    { capture: true },
  );
  document.addEventListener('contextmenu', (event) => {
    if (event.target instanceof Element && event.target.closest('.xterm') !== null) return;
    event.preventDefault();
  });

  // Shortcuts typed outside a terminal; inside one, the terminal hands them over itself.
  document.addEventListener('keydown', (event) => {
    if (event.target instanceof Element && event.target.closest('.xterm') !== null) return;
    // N-WP28: Escape belongs to the question while one is on screen.
    if (page.asking) return;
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
  status.dataset['ready'] = 'true';
}

void start().catch((error: unknown) => {
  status.textContent = `the grid could not start: ${String(error)}`;
});
