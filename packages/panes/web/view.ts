/**
 * The grid on screen: panes laid out by `GridModel`, the gestures that change it, and the
 * renderer budget (N-WP25).
 *
 * Everything this file decides is asked of `../src/grid.ts`; what is here is the DOM. Each
 * pane is a title bar over a body, and the body holds the terminal's own box — sized to
 * the pseudo-terminal's cells and drawn at the pane's scale, `transform: scale(…)`, so a
 * pane under the floor shows its whole 80 × 24 or more, smaller, and a pane above it shows
 * more cells at the same font.
 *
 * **Gestures** (`docs/PANES.md`, "Decided"):
 * - a title bar dragged onto another pane swaps the two;
 * - a shared edge, or a corner where borders cross, dragged: neighbours give way; the
 *   panes are redrawn under the pointer at their old size, shrunk to fit, and the
 *   pseudo-terminals are told once, when the pointer is let go;
 * - a double-click on a title bar zooms that terminal over the whole grid, and a second
 *   one — or Escape, when the keyboard is not in a terminal — restores it. The others are
 *   hidden and keep running.
 */
import type { Grip, Metrics, PaneFit, Resize } from '../src/grid.ts';
import { GridModel, paneAt, previewScale, WEBGL_BUDGET } from '../src/grid.ts';
import type { Rect } from '../src/tree.ts';
import { toStored } from '../src/tree.ts';
import { calls } from './ipc.ts';
import { PaneTerminal, webglContexts } from './terminal.ts';

/** The chrome the page draws, in CSS pixels. `panes.css` reads these as custom properties. */
export const CHROME = {
  /** The title bar. */
  title: 22,
  /** The border each pane draws on its right and bottom. */
  border: 1,
  /** The terminal's padding inside its own box, left and top. */
  padLeft: 4,
  padTop: 2,
  /** xterm.js's scrollbar, which it lays beside the cells (`DEFAULT_SCROLL_BAR_WIDTH`). */
  scrollbar: 14,
} as const;

/** How far either side of a border a press still takes it. */
const REACH = 4;
/** How far a title bar must move before a press becomes a drag. */
const DRAG_START = 5;
/** How long the grid's box must be still before the pseudo-terminals are told (N-WP24). */
const SETTLE_MS = 120;

export function metricsFor(cell: { readonly w: number; readonly h: number }): Metrics {
  return {
    cell,
    frame: { w: CHROME.border, h: CHROME.title + CHROME.border },
    inset: { w: CHROME.padLeft + CHROME.scrollbar, h: CHROME.padTop },
  };
}

interface Pane {
  readonly terminal: PaneTerminal;
  readonly root: HTMLElement;
  readonly title: HTMLElement;
  readonly meta: HTMLElement;
  readonly body: HTMLElement;
  readonly host: HTMLElement;
  /** What the terminal was last drawn as, at the end of the last gesture. */
  drawn: PaneFit | null;
}

type Gesture =
  | { readonly kind: 'resize'; readonly pointer: number; readonly x: number; readonly y: number; readonly grip: Grip }
  | {
      readonly kind: 'title';
      readonly pointer: number;
      readonly x: number;
      readonly y: number;
      readonly key: string;
      moving: boolean;
      target: string | undefined;
    };

export interface GridElements {
  readonly grid: HTMLElement;
  readonly status: HTMLElement;
  readonly empty: HTMLElement;
}

export class GridPage {
  private readonly model: GridModel;
  private readonly panes = new Map<string, Pane>();
  private readonly grips: HTMLElement;
  private readonly ghost: HTMLElement;
  private shown: Grip[] = [];
  private gesture: Gesture | null = null;
  private active: string | null = null;
  private settle = 0;
  private made = 0;

  constructor(
    private readonly elements: GridElements,
    metrics: Metrics,
    /** The folder a new terminal opens in: the page's folder field. */
    private readonly folder: () => string,
  ) {
    this.model = new GridModel(this.measureBox(), metrics);
    this.grips = document.createElement('div');
    this.grips.className = 'grips';
    this.ghost = document.createElement('div');
    this.ghost.className = 'ghost';
    this.ghost.hidden = true;
    elements.grid.append(this.grips, this.ghost);
    this.listen();
    this.render(false);
  }

  /* ---- actions ------------------------------------------------------ */

  /** A new terminal in `folder` (empty: home). While the tab is automatic, every pane re-tiles. */
  add(folder: string): string {
    this.cancelGesture();
    this.made += 1;
    const key = `p${this.made}`;
    const pane = this.build(key, folder);
    const { opened, resizes } = this.model.add(key);
    const terminal = new PaneTerminal(key, folder, opened, pane.host, {
      onOpened: (error) => {
        if (error !== undefined) pane.meta.textContent = `could not open: ${error}`;
        this.describe(key);
      },
      onExit: () => this.describe(key),
      onContextLoss: () => this.renderers(),
      onFocus: () => this.activate(key),
    });
    // The grid's shortcuts reach it from inside a terminal too, and the terminal never
    // sees them; every other key is the program's.
    terminal.term.attachCustomKeyEventHandler((event) => !this.shortcut(event));
    this.panes.set(key, { ...pane, terminal, drawn: null });
    this.describe(key);
    this.apply(resizes);
    void terminal.open();
    terminal.focus();
    return key;
  }

  /** Close a terminal: its shell and everything under it end; its space goes to the others. */
  close(key: string | null = this.active): void {
    if (key === null) return;
    const pane = this.panes.get(key);
    if (pane === undefined) return;
    this.cancelGesture();
    pane.terminal.close();
    pane.root.remove();
    this.panes.delete(key);
    if (this.active === key) this.active = null;
    this.apply(this.model.close(key).resizes);
    const next = this.model.ids[0];
    if (next !== undefined) this.panes.get(next)?.terminal.focus();
  }

  /** *Even out*: the tab lays itself out again. */
  evenOut(): void {
    this.apply(this.model.evenOut().resizes);
  }

  /** Zoom a terminal over the whole grid, or restore it. */
  toggleZoom(key: string | null = this.active ?? this.model.zoomed): void {
    if (key === null) return;
    this.apply(this.model.zoom(key).resizes);
  }

  unzoom(): void {
    this.apply(this.model.unzoom().resizes);
  }

  get zoomed(): string | null {
    return this.model.zoomed;
  }

  /** A new cell size: the page moved to a screen with another pixel ratio. */
  remeasure(metrics: Metrics): void {
    this.apply(this.model.remeasure(metrics).resizes);
  }

  /* ---- drawing ------------------------------------------------------ */

  /** Tell the terminals whose size changed, then draw everything at its committed size. */
  private apply(resizes: readonly Resize[]): void {
    for (const resize of resizes) this.panes.get(resize.id)?.terminal.resize(resize);
    this.render(false);
    this.renderers();
  }

  /**
   * Put every pane where the model says. `preview`: a gesture is still going on, so each
   * terminal keeps the box it was last given and is shrunk to fit its pane — nothing
   * reflows and nothing is told.
   */
  private render(preview: boolean): void {
    const placed = this.model.placed();
    for (const [key, pane] of this.panes) {
      const at = placed.get(key);
      if (at === undefined) {
        pane.root.hidden = true;
        continue;
      }
      pane.root.hidden = false;
      const { rect, fit } = at;
      place(pane.root, rect);
      pane.body.style.width = `${fit.body.w}px`;
      pane.body.style.height = `${fit.body.h}px`;
      if (!preview || pane.drawn === null) pane.drawn = fit;
      const drawn = pane.drawn;
      const scale = preview ? previewScale(drawn, fit.body) : drawn.scale;
      pane.host.style.width = `${drawn.box.w}px`;
      pane.host.style.height = `${drawn.box.h}px`;
      pane.host.style.transform = scale === 1 ? '' : `scale(${scale})`;
      pane.root.classList.toggle('pane--scaled', scale < 1);
    }
    this.renderGrips();
    this.elements.empty.hidden = this.panes.size > 0;
    this.describeGrid();
  }

  private renderGrips(): void {
    this.shown = this.gesture?.kind === 'title' ? [] : this.model.grips(REACH);
    const made: HTMLElement[] = [];
    this.shown.forEach((grip, index) => {
      const element = document.createElement('div');
      element.className =
        grip.kind === 'corner'
          ? 'grip grip--corner'
          : grip.edge === 'right' || grip.edge === 'left'
            ? 'grip grip--x'
            : 'grip grip--y';
      element.dataset['grip'] = String(index);
      place(element, grip.hit);
      made.push(element);
    });
    this.grips.replaceChildren(...made);
  }

  /** WebGL for the fourteen largest visible terminals, the DOM for the rest. */
  private renderers(): void {
    const chosen = this.model.webgl((key) => this.panes.get(key)?.terminal.webglLost !== true, WEBGL_BUDGET);
    // Contexts are given back before new ones are asked for, so the page never holds more
    // than the budget at once.
    for (const [key, pane] of this.panes) if (!chosen.has(key)) pane.terminal.useWebgl(false);
    for (const [key, pane] of this.panes) if (chosen.has(key)) pane.terminal.useWebgl(true);
  }

  private build(key: string, folder: string): Omit<Pane, 'terminal' | 'drawn'> {
    const root = document.createElement('section');
    root.className = 'pane';
    root.dataset['key'] = key;
    const title = document.createElement('header');
    title.className = 'pane__title';
    title.title = 'Drag onto another terminal to swap · double-click to zoom';
    const name = document.createElement('span');
    name.className = 'pane__name';
    name.textContent = folder === '' ? 'home' : folder;
    const meta = document.createElement('span');
    meta.className = 'pane__meta';
    const close = document.createElement('button');
    close.className = 'pane__close';
    close.type = 'button';
    close.textContent = '×';
    close.title = 'Close this terminal (Ctrl+Shift+W)';
    close.setAttribute('aria-label', 'Close this terminal');
    close.addEventListener('click', (event) => {
      event.stopPropagation();
      this.close(key);
    });
    title.append(name, meta, close);
    const body = document.createElement('div');
    body.className = 'pane__body';
    const host = document.createElement('div');
    host.className = 'pane__host';
    body.append(host);
    root.append(title, body);
    this.elements.grid.insertBefore(root, this.grips);
    return { root, title, meta, body, host };
  }

  private describe(key: string): void {
    const pane = this.panes.get(key);
    if (pane === undefined) return;
    const { terminal } = pane;
    const id = terminal.id === null ? '…' : `#${terminal.id}`;
    const exit =
      terminal.exit === undefined ? '' : ` · exited ${terminal.exit === null ? '(unknown)' : terminal.exit}`;
    if (!pane.meta.textContent?.startsWith('could not open')) pane.meta.textContent = `${id}${exit}`;
    pane.root.classList.toggle('pane--exited', terminal.exit !== undefined);
  }

  private describeGrid(): void {
    const count = this.panes.size;
    const mode = this.model.tab.manual ? 'manual' : 'automatic';
    const zoom = this.model.zoomed === null ? '' : ' · zoomed (Esc restores)';
    this.elements.status.textContent = `${count} terminal${count === 1 ? '' : 's'} · ${mode}${zoom}`;
  }

  private activate(key: string): void {
    if (this.active !== null) this.panes.get(this.active)?.root.classList.remove('pane--active');
    this.active = key;
    this.panes.get(key)?.root.classList.add('pane--active');
  }

  /* ---- the box ------------------------------------------------------ */

  private measureBox(): Rect {
    const { grid } = this.elements;
    return { x: 0, y: 0, w: Math.floor(grid.clientWidth), h: Math.floor(grid.clientHeight) };
  }

  /** The window, or the split beside the canvas, changed size: redraw now, tell once it settles. */
  private boxChanged(): void {
    const next = this.measureBox();
    const was = this.model.box;
    if (next.w === was.w && next.h === was.h) return;
    this.cancelGesture();
    this.model.resizeBox(next);
    this.render(true);
    clearTimeout(this.settle);
    this.settle = window.setTimeout(() => this.apply(this.model.commit().resizes), SETTLE_MS);
  }

  /* ---- gestures ----------------------------------------------------- */

  private listen(): void {
    const { grid } = this.elements;
    new ResizeObserver(() => this.boxChanged()).observe(grid);

    this.grips.addEventListener('pointerdown', (event) => {
      if (event.button !== 0 || this.gesture !== null) return;
      const target = event.target;
      if (!(target instanceof HTMLElement)) return;
      const grip = this.shown[Number(target.dataset['grip'])];
      if (grip === undefined) return;
      event.preventDefault();
      this.model.beginDrag(grip);
      if (!this.model.dragging) return;
      this.gesture = { kind: 'resize', pointer: event.pointerId, x: event.clientX, y: event.clientY, grip };
      grid.setPointerCapture(event.pointerId);
      document.body.dataset['dragging'] = target.classList.contains('grip--corner')
        ? 'corner'
        : target.classList.contains('grip--x')
          ? 'x'
          : 'y';
    });

    grid.addEventListener('pointerdown', (event) => {
      if (event.button !== 0 || this.gesture !== null || this.model.zoomed !== null) return;
      const target = event.target;
      if (!(target instanceof HTMLElement) || target.closest('.pane__close') !== null) return;
      const title = target.closest('.pane__title');
      const key = title?.parentElement?.dataset['key'];
      if (key === undefined) return;
      // A press on a title bar takes no focus from the terminal, and selects no text. The
      // pointer is captured only once the press becomes a drag: captured from the start,
      // the click pair would be retargeted to the grid and the double-click that zooms
      // would never reach the title bar.
      event.preventDefault();
      this.gesture = { kind: 'title', pointer: event.pointerId, x: event.clientX, y: event.clientY, key, moving: false, target: undefined };
    });

    // On the document rather than the grid: a captured pointer's events still bubble here,
    // and a title press let go outside the grid before it became a drag is still seen.
    document.addEventListener('pointermove', (event) => {
      const gesture = this.gesture;
      if (gesture === null || event.pointerId !== gesture.pointer) return;
      if (gesture.kind === 'resize') {
        this.model.dragTo(event.clientX - gesture.x, event.clientY - gesture.y);
        this.render(true);
        return;
      }
      if (!gesture.moving) {
        if (Math.hypot(event.clientX - gesture.x, event.clientY - gesture.y) < DRAG_START) return;
        gesture.moving = true;
        grid.setPointerCapture(event.pointerId);
        document.body.dataset['dragging'] = 'swap';
        this.ghost.textContent = this.panes.get(gesture.key)?.title.querySelector('.pane__name')?.textContent ?? '';
        this.ghost.hidden = false;
        this.panes.get(gesture.key)?.root.classList.add('pane--lifted');
        this.renderGrips();
      }
      const local = this.local(event);
      const over = paneAt(this.model.tiled(), local.x, local.y);
      const target = over === gesture.key ? undefined : over;
      if (target !== gesture.target) {
        if (gesture.target !== undefined) this.panes.get(gesture.target)?.root.classList.remove('pane--drop');
        if (target !== undefined) this.panes.get(target)?.root.classList.add('pane--drop');
        gesture.target = target;
      }
      this.ghost.style.transform = `translate(${local.x + 12}px, ${local.y + 12}px)`;
    });

    const finish = (event: PointerEvent, cancelled: boolean): void => {
      const gesture = this.gesture;
      if (gesture === null || event.pointerId !== gesture.pointer) return;
      this.gesture = null;
      delete document.body.dataset['dragging'];
      if (grid.hasPointerCapture(event.pointerId)) grid.releasePointerCapture(event.pointerId);
      if (gesture.kind === 'resize') {
        if (cancelled) {
          this.model.cancelDrag();
          this.render(false);
        } else {
          this.apply(this.model.endDrag().resizes);
        }
        return;
      }
      this.endLift(gesture);
      if (!cancelled && gesture.moving && gesture.target !== undefined) {
        this.apply(this.model.swap(gesture.key, gesture.target).resizes);
      } else {
        this.renderGrips();
      }
    };
    document.addEventListener('pointerup', (event) => finish(event, false));
    document.addEventListener('pointercancel', (event) => finish(event, true));
    grid.addEventListener('lostpointercapture', (event) => finish(event, true));

    grid.addEventListener('dblclick', (event) => {
      const target = event.target;
      if (!(target instanceof HTMLElement) || target.closest('.pane__close') !== null) return;
      const key = target.closest('.pane__title')?.parentElement?.dataset['key'];
      if (key === undefined) return;
      event.preventDefault();
      this.toggleZoom(key);
      // The keyboard leaves the terminal, so Escape restores; a click in the terminal
      // gives it back, and from there Escape is the program's again.
      if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
    });
  }

  /**
   * The grid's keyboard shortcuts, wherever the keyboard is: Ctrl+Shift+T a new terminal,
   * Ctrl+Shift+W close the active one, Ctrl+Shift+E even out, Ctrl+Shift+Z zoom or
   * restore the active one. Escape cancels a drag in progress. Returns whether it was one.
   */
  shortcut(event: KeyboardEvent): boolean {
    if (event.type !== 'keydown') return false;
    if (event.key === 'Escape' && this.gesture !== null) {
      this.cancelGesture();
      event.preventDefault();
      return true;
    }
    if (!event.ctrlKey || !event.shiftKey || event.altKey || event.metaKey) return false;
    switch (event.code) {
      case 'KeyT':
        this.add(this.folder());
        break;
      case 'KeyW':
        this.close();
        break;
      case 'KeyE':
        this.evenOut();
        break;
      case 'KeyZ':
        this.toggleZoom();
        break;
      default:
        return false;
    }
    event.preventDefault();
    return true;
  }

  private endLift(gesture: Extract<Gesture, { kind: 'title' }>): void {
    this.ghost.hidden = true;
    this.panes.get(gesture.key)?.root.classList.remove('pane--lifted');
    if (gesture.target !== undefined) this.panes.get(gesture.target)?.root.classList.remove('pane--drop');
  }

  /** Abandon a gesture in progress: Escape, or something that changes the grid under it. */
  cancelGesture(): boolean {
    const gesture = this.gesture;
    if (gesture === null) return false;
    this.gesture = null;
    delete document.body.dataset['dragging'];
    if (this.elements.grid.hasPointerCapture(gesture.pointer)) this.elements.grid.releasePointerCapture(gesture.pointer);
    if (gesture.kind === 'resize') {
      this.model.cancelDrag();
      this.render(false);
    } else {
      this.endLift(gesture);
      this.renderGrips();
    }
    return true;
  }

  private local(event: PointerEvent): { x: number; y: number } {
    const rect = this.elements.grid.getBoundingClientRect();
    return { x: event.clientX - rect.left, y: event.clientY - rect.top };
  }

  /* ---- what the acceptance script reads ----------------------------- */

  /** A picture of the grid: geometry, sizes and counters. Nothing a terminal printed. */
  snapshot(): unknown {
    const placed = this.model.placed();
    const tiled = this.model.tiled();
    const gridRect = this.elements.grid.getBoundingClientRect();
    return {
      box: this.model.box,
      gridOnPage: { x: gridRect.left, y: gridRect.top, w: gridRect.width, h: gridRect.height },
      metrics: this.model.metrics,
      floor: this.model.floor,
      min: this.model.min,
      manual: this.model.tab.manual,
      zoomed: this.model.zoomed,
      dragging: this.model.dragging,
      tree: toStored(this.model.tab).tree,
      order: this.model.ids,
      active: this.active,
      grips: this.shown,
      calls: calls().total,
      webgl: webglContexts(),
      panes: this.model.ids.map((key) => {
        const pane = this.panes.get(key);
        const shown = placed.get(key);
        const terminal = pane?.terminal;
        const onPage = pane?.root.hidden === false ? pane.root.getBoundingClientRect() : null;
        const drawnBox = pane?.host.getBoundingClientRect();
        return {
          key,
          id: terminal?.id ?? null,
          folder: terminal?.folder ?? null,
          visible: shown !== undefined,
          rect: shown?.rect ?? tiled.get(key) ?? null,
          onPage: onPage === null ? null : { x: onPage.left - gridRect.left, y: onPage.top - gridRect.top, w: onPage.width, h: onPage.height },
          drawn: drawnBox === undefined ? null : { x: drawnBox.left - gridRect.left, y: drawnBox.top - gridRect.top, w: drawnBox.width, h: drawnBox.height },
          scale: pane?.drawn?.scale ?? null,
          fit: shown?.fit ?? null,
          told: this.model.told(key) ?? null,
          cols: terminal?.term.cols ?? null,
          rows: terminal?.term.rows ?? null,
          renderer: terminal?.renderer ?? null,
          webglLost: terminal?.webglLost ?? null,
          canvases: pane?.host.querySelectorAll('canvas').length ?? 0,
          domRows: pane?.host.querySelector('.xterm-rows') !== null,
          exit: terminal?.exit,
          stats: terminal?.counts() ?? null,
        };
      }),
    };
  }

  /** The last lines a terminal shows, for the acceptance script's shell questions. */
  text(key: string, count = 20): string[] {
    return this.panes.get(key)?.terminal.lines(count) ?? [];
  }

  /** One terminal's counters, cheaply: what arrived, what xterm has parsed, and when. */
  stats(key: string): unknown {
    return this.panes.get(key)?.terminal.counts() ?? null;
  }

  /** The key of the terminal the shell knows by `id`. */
  keyOf(id: number): string | undefined {
    for (const [key, pane] of this.panes) if (pane.terminal.id === id) return key;
    return undefined;
  }
}

function place(element: HTMLElement, rect: Rect): void {
  element.style.left = `${rect.x}px`;
  element.style.top = `${rect.y}px`;
  element.style.width = `${rect.w}px`;
  element.style.height = `${rect.h}px`;
}
