/**
 * The grid page's decisions, with no DOM in sight (N-WP25).
 *
 * `tree.ts` is the layout; this is what the page does with it. The page in
 * `packages/panes/web/` draws terminals, catches pointers and talks to the shell;
 * everything it has to *decide* on the way is here, so it can be tested without a
 * browser and with made-up cell sizes:
 *
 * - **how big a pseudo-terminal is** — {@link fitPane}: the floor, `paneScale`, whole
 *   columns and rows;
 * - **what a drag may shrink a pane to** — {@link dragMin}, a quarter of the floor;
 * - **where the borders can be grabbed** — {@link grips}, every shared edge and every
 *   corner where two borders cross;
 * - **which terminals draw with WebGL** — {@link webglPanes}, the fourteen largest
 *   visible ones;
 * - **when a pseudo-terminal is told its size** — {@link GridModel}: once, when a
 *   gesture ends, and only the ones whose size changed.
 *
 * Pure, like the tree: no DOM, no Node, no clock. The package's build compiles it with
 * no ambient types, so a `document` here is a compile error.
 */

import {
  addPane,
  closePane,
  EMPTY_PANE_TAB,
  evenOut,
  ids,
  layout,
  paneScale,
  resizePane,
  resizePaneCorner,
  swapPanes,
} from './tree.js';
import type { Corner, Edge, PaneTab, Rect, Size } from './tree.js';

/* ------------------------------------------------------------------ *
 * The floor
 * ------------------------------------------------------------------ */

/**
 * **The floor: 80 × 24 cells.** The one place it is written. Codex documents 80 × 24 as
 * its TUI's minimum, and Claude Code is reported to render broken on narrow terminals
 * (`docs/PANES.md`, answer 2), so no pseudo-terminal the grid opens is ever smaller. A
 * pane drawn smaller than this keeps a pseudo-terminal of at least this size and is drawn
 * scaled; a pane larger reflows to more columns and rows, never to a larger font.
 */
export const FLOOR_CELLS = { cols: 80, rows: 24 } as const;

/**
 * How many terminals draw with WebGL at once. WebView2 keeps sixteen WebGL contexts per
 * page and drops the oldest past that (N-WP22), which may be one on screen; fourteen
 * leaves two spare, so a terminal that is given a context never takes one somebody else
 * is drawing with.
 */
export const WEBGL_BUDGET = 14;

/** The drag minimum as a share of the floor: a quarter (`docs/PANES.md`, answer 2). */
export const MIN_SHARE = 1 / 4;

/**
 * What a pane spends in pixels besides its cells. The page measures the cell and owns
 * the chrome; these are the numbers it hands in.
 */
export interface Metrics {
  /**
   * One cell in CSS pixels. The page measures both renderers and gives the larger on each
   * axis, so a terminal moved from WebGL to the DOM, or back, keeps its columns and rows.
   */
  readonly cell: Size;
  /**
   * Drawn at full size whatever the pane's scale: the title bar and the borders.
   * `frame.h` is taken off the pane's height and `frame.w` off its width.
   */
  readonly frame: Size;
  /**
   * Inside the terminal's own box and scaled with it: its padding and its scrollbar.
   */
  readonly inset: Size;
}

/** The least the terminal's own box may be, before it is scaled: the floor's cells and the inset. */
export function bodyFloor(metrics: Metrics): Size {
  return {
    w: FLOOR_CELLS.cols * metrics.cell.w + metrics.inset.w,
    h: FLOOR_CELLS.rows * metrics.cell.h + metrics.inset.h,
  };
}

/**
 * The floor in pane pixels — what `tree.ts` calls `floor`, which shapes the even grid
 * and answers `fits`. It stops no drag.
 */
export function paneFloor(metrics: Metrics): Size {
  const body = bodyFloor(metrics);
  return { w: body.w + metrics.frame.w, h: body.h + metrics.frame.h };
}

/**
 * The least a drag leaves a pane at: a quarter of the floor, so the pane stays on screen
 * and its title bar can still be grabbed. What `tree.ts` calls `min`.
 */
export function dragMin(metrics: Metrics): Size {
  const floor = paneFloor(metrics);
  return { w: floor.w * MIN_SHARE, h: floor.h * MIN_SHARE };
}

/* ------------------------------------------------------------------ *
 * One pane's pseudo-terminal
 * ------------------------------------------------------------------ */

/** A pseudo-terminal's size, in cells. */
export interface PtySize {
  readonly cols: number;
  readonly rows: number;
}

/** How one pane draws its terminal. */
export interface PaneFit extends PtySize {
  /** Where the terminal is drawn: the pane less its frame. */
  readonly body: Size;
  /** Screen pixels per terminal pixel: 1 at or above the floor, less below it. */
  readonly scale: number;
  /** The terminal's own box before it is scaled; `box × scale` is `body`. */
  readonly box: Size;
}

/**
 * Whole cells in a length, with a hair of slack: `80 × 7.2246 / 7.2246` must be 80 and
 * not 79.99999.
 */
function cellsIn(length: number, cell: number): number {
  if (!(cell > 0) || !(length > 0)) return 0;
  return Math.floor(length / cell + 1e-6);
}

/**
 * The pseudo-terminal a pane of `rect` gets, and how it is drawn.
 *
 * At or above the floor the pane reflows: scale 1, and as many columns and rows as its
 * body holds — more columns, never a larger font. Below it, `paneScale` keeps a box of at
 * least the floor in the pane's own aspect and draws it smaller, so the pseudo-terminal
 * is never under 80 × 24. A pane with nothing to draw in keeps the floor and is drawn at
 * scale 0.
 */
export function fitPane(rect: Size, metrics: Metrics): PaneFit {
  const body = { w: Math.max(0, rect.w - metrics.frame.w), h: Math.max(0, rect.h - metrics.frame.h) };
  const floor = bodyFloor(metrics);
  if (!(body.w > 0) || !(body.h > 0)) {
    return { body, scale: 0, box: floor, cols: FLOOR_CELLS.cols, rows: FLOOR_CELLS.rows };
  }
  const { scale, pty } = paneScale(body, floor);
  return {
    body,
    scale,
    box: pty,
    cols: Math.max(1, cellsIn(pty.w - metrics.inset.w, metrics.cell.w)),
    rows: Math.max(1, cellsIn(pty.h - metrics.inset.h, metrics.cell.h)),
  };
}

/**
 * How a pane is drawn while a gesture is still going on: its terminal at the size it was
 * last given, shrunk to fit when the pane got smaller and never enlarged — so nothing
 * reflows until the gesture ends, and nothing spills out of its pane meanwhile.
 */
export function previewScale(committed: PaneFit, body: Size): number {
  if (!(committed.box.w > 0) || !(committed.box.h > 0)) return 0;
  return Math.max(0, Math.min(committed.scale, body.w / committed.box.w, body.h / committed.box.h));
}

/**
 * N-WP26: the box a terminal of `pty` draws in, before any scale — its cells and the inset.
 * What a terminal shown outside its own tab is drawn at.
 */
export function ptyBox(pty: PtySize, metrics: Metrics): Size {
  return {
    w: pty.cols * metrics.cell.w + metrics.inset.w,
    h: pty.rows * metrics.cell.h + metrics.inset.h,
  };
}

/**
 * N-WP26: how a terminal is drawn in a tab that is not its own — on All, for a terminal
 * opened in a project tab. Its pseudo-terminal has one size and it is its own tab's
 * (`docs/PANES.md`, answer 4), so here it is never reflowed: its box is drawn shrunk to fit
 * the slot, and never enlarged.
 */
export function foreignScale(box: Size, body: Size): number {
  if (!(box.w > 0) || !(box.h > 0)) return 0;
  return Math.max(0, Math.min(1, body.w / box.w, body.h / box.h));
}

/* ------------------------------------------------------------------ *
 * Where the borders are grabbed
 * ------------------------------------------------------------------ */

/** Something a pointer can press to resize: one shared edge, or a corner where two cross. */
export type Grip =
  | {
      readonly kind: 'edge';
      /** The pane whose edge it is; `tree.ts` finds the border from there. */
      readonly id: string;
      readonly edge: Edge;
      /** Where a press reaches it. */
      readonly hit: Rect;
    }
  | {
      readonly kind: 'corner';
      readonly id: string;
      readonly corner: Corner;
      /** The point where the two borders cross. */
      readonly at: { readonly x: number; readonly y: number };
      readonly hit: Rect;
    };

function contains(rect: Rect, x: number, y: number): boolean {
  return x >= rect.x && x < rect.x + rect.w && y >= rect.y && y < rect.y + rect.h;
}

/** The pane under a point, if any. */
export function paneAt(placed: ReadonlyMap<string, Rect>, x: number, y: number): string | undefined {
  for (const [id, rect] of placed) {
    if (rect.w > 0 && rect.h > 0 && contains(rect, x, y)) return id;
  }
  return undefined;
}

/**
 * Every grip of a laid-out grid.
 *
 * **Edges.** Each pane's right and bottom edge, when it is not the screen's: every
 * interior border is some pane's right or bottom edge, so taking only those two finds
 * each border once, and a pane's own edge is exactly the length of border it shares.
 * `tree.ts` maps the edge to the split that owns the border.
 *
 * **Corners.** Every point where an interior vertical edge meets an interior horizontal
 * one — where four panes meet, or three at a T. A corner is handed to the one pane around
 * the point whose own corner it is, so that both of the pane's edges at that corner are
 * the two borders that cross there: at a T the pane on the stem's side of it, which is
 * the only one with a corner there at all.
 *
 * `reach` is how far from a border a press still takes it, each side. Corners come after
 * edges in the list, and {@link gripAt} prefers them.
 */
export function grips(placed: ReadonlyMap<string, Rect>, box: Rect, reach: number): Grip[] {
  const right = box.x + box.w;
  const bottom = box.y + box.h;
  const vertical: { readonly x: number; readonly y0: number; readonly y1: number }[] = [];
  const horizontal: { readonly y: number; readonly x0: number; readonly x1: number }[] = [];
  const found: Grip[] = [];

  for (const [id, rect] of placed) {
    if (rect.w <= 0 || rect.h <= 0) continue;
    const x = rect.x + rect.w;
    const y = rect.y + rect.h;
    if (x < right) {
      vertical.push({ x, y0: rect.y, y1: y });
      found.push({ kind: 'edge', id, edge: 'right', hit: { x: x - reach, y: rect.y, w: 2 * reach, h: rect.h } });
    }
    if (y < bottom) {
      horizontal.push({ y, x0: rect.x, x1: x });
      found.push({ kind: 'edge', id, edge: 'bottom', hit: { x: rect.x, y: y - reach, w: rect.w, h: 2 * reach } });
    }
  }

  const seen = new Set<string>();
  for (const v of vertical) {
    for (const h of horizontal) {
      if (v.x < h.x0 || v.x > h.x1 || h.y < v.y0 || h.y > v.y1) continue;
      const key = `${v.x},${h.y}`;
      if (seen.has(key)) continue;
      seen.add(key);
      const owner = cornerOwner(placed, v.x, h.y);
      if (owner === undefined) continue;
      found.push({
        kind: 'corner',
        id: owner.id,
        corner: owner.corner,
        at: { x: v.x, y: h.y },
        hit: { x: v.x - reach * 1.5, y: h.y - reach * 1.5, w: reach * 3, h: reach * 3 },
      });
    }
  }
  return found;
}

/** The pane, of the up to four around a point, whose own corner the point is. */
function cornerOwner(
  placed: ReadonlyMap<string, Rect>,
  x: number,
  y: number,
): { readonly id: string; readonly corner: Corner } | undefined {
  const tries: readonly [number, number, Corner][] = [
    [-0.5, -0.5, 'bottom-right'],
    [0.5, -0.5, 'bottom-left'],
    [-0.5, 0.5, 'top-right'],
    [0.5, 0.5, 'top-left'],
  ];
  for (const [dx, dy, corner] of tries) {
    const id = paneAt(placed, x + dx, y + dy);
    if (id === undefined) continue;
    const rect = placed.get(id);
    if (rect === undefined) continue;
    const cx = corner.endsWith('right') ? rect.x + rect.w : rect.x;
    const cy = corner.startsWith('bottom') ? rect.y + rect.h : rect.y;
    if (cx === x && cy === y) return { id, corner };
  }
  return undefined;
}

/** The grip a press at a point takes: a corner before an edge. */
export function gripAt(list: readonly Grip[], x: number, y: number): Grip | undefined {
  let edge: Grip | undefined;
  for (const grip of list) {
    if (!contains(grip.hit, x, y)) continue;
    if (grip.kind === 'corner') return grip;
    edge ??= grip;
  }
  return edge;
}

/**
 * A grip dragged by `dx, dy` from where it was pressed, always worked out from the tab
 * the drag started with and the whole distance so far — so a drag that comes back to
 * where it began leaves the tab exactly as it was, automatic included, and no rounding
 * creeps in over a hundred pointer moves.
 */
export function dragGrip(
  start: PaneTab,
  box: Rect,
  grip: Grip,
  dx: number,
  dy: number,
  min: Size,
): { readonly tab: PaneTab; readonly applied: { readonly dx: number; readonly dy: number } } {
  if (grip.kind === 'corner') return resizePaneCorner(start, box, grip.id, grip.corner, dx, dy, min);
  const across = grip.edge === 'left' || grip.edge === 'right';
  const moved = resizePane(start, box, grip.id, grip.edge, across ? dx : dy, min);
  return { tab: moved.tab, applied: across ? { dx: moved.applied, dy: 0 } : { dx: 0, dy: moved.applied } };
}

/* ------------------------------------------------------------------ *
 * Renderers
 * ------------------------------------------------------------------ */

/** One terminal, as the renderer budget sees it. */
export interface RenderCandidate {
  readonly id: string;
  /** Its area on screen, or where it would be when it is hidden behind a zoomed one. */
  readonly area: number;
  readonly visible: boolean;
  /** False once its WebGL context was lost or could not be made: it stays on the DOM. */
  readonly eligible: boolean;
}

/**
 * Which terminals draw with WebGL: the `budget` largest visible ones, then — while the
 * budget lasts — hidden ones by the size they will come back at, so zooming in and out
 * does not throw contexts away and make them again. Ties keep the order given, which is
 * the tree's. Everything else draws with the DOM.
 */
export function webglPanes(candidates: readonly RenderCandidate[], budget = WEBGL_BUDGET): Set<string> {
  const ranked = candidates
    .map((candidate, order) => ({ candidate, order }))
    .filter(({ candidate }) => candidate.eligible && candidate.area > 0)
    .sort(
      (a, b) =>
        Number(b.candidate.visible) - Number(a.candidate.visible) ||
        b.candidate.area - a.candidate.area ||
        a.order - b.order,
    );
  return new Set(ranked.slice(0, Math.max(0, budget)).map(({ candidate }) => candidate.id));
}

/* ------------------------------------------------------------------ *
 * The grid, and when a pseudo-terminal is told
 * ------------------------------------------------------------------ */

/** One pane as drawn. */
export interface Placed {
  readonly rect: Rect;
  readonly fit: PaneFit;
}

/** A pseudo-terminal to resize, and to what. */
export interface Resize extends PtySize {
  readonly id: string;
}

/** What a gesture that has ended asks of the shell. */
export interface Committed {
  /** Every pseudo-terminal whose size changed, each exactly once. */
  readonly resizes: readonly Resize[];
}

interface Drag {
  readonly start: PaneTab;
  readonly grip: Grip;
}

/**
 * One tab's grid and the sizes its pseudo-terminals were last given.
 *
 * Every change comes in one of two kinds, and the difference is the point of the class:
 *
 * - **a preview** — a drag that has not ended, a window that is still being resized —
 *   changes the layout and nothing else; {@link placed} shows it, and the page draws
 *   each terminal at its old size, shrunk to fit ({@link previewScale});
 * - **a commit** — a drag let go, a resize settled, a terminal opened or closed, a swap,
 *   *even out*, a zoom — returns the pseudo-terminals whose size changed, each once,
 *   and remembers what they were told.
 *
 * So "a resize reaches the pseudo-terminal once, when the drag ends" is a property of
 * this class and not of the page's event handlers.
 *
 * Zoom shows one terminal over the whole grid. The others are hidden and keep running at
 * the size they had: a hidden terminal is never resized, so unzooming resizes only the
 * one that was zoomed (and anything the box changed meanwhile).
 *
 * **Foreign panes (N-WP26).** The All tab's grid holds every terminal, and most of them
 * belong to another tab, whose grid decides their size. Such a pane is *foreign* here: it
 * is laid out like any other, and never told anything — no commit resizes it, whatever
 * happens to this grid. It becomes this grid's own when its tab goes ({@link adopt}).
 */
export class GridModel {
  private current: PaneTab = EMPTY_PANE_TAB;
  private zoomedId: string | null = null;
  private drag: Drag | null = null;
  private readonly sizes = new Map<string, PtySize>();
  private readonly foreign = new Set<string>();

  constructor(
    private area: Rect,
    private measured: Metrics,
  ) {}

  /** The tab as it is now, a drag's preview included. */
  get tab(): PaneTab {
    return this.current;
  }

  get box(): Rect {
    return this.area;
  }

  get metrics(): Metrics {
    return this.measured;
  }

  get zoomed(): string | null {
    return this.zoomedId;
  }

  get dragging(): boolean {
    return this.drag !== null;
  }

  /** Every terminal's id, in tree order. */
  get ids(): string[] {
    return ids(this.current.tree);
  }

  get floor(): Size {
    return paneFloor(this.measured);
  }

  get min(): Size {
    return dragMin(this.measured);
  }

  /** The size a pseudo-terminal was last told, if it was. */
  told(id: string): PtySize | undefined {
    return this.sizes.get(id);
  }

  /** Whether a pane belongs to another tab's grid, which sizes it (N-WP26). */
  isForeign(id: string): boolean {
    return this.foreign.has(id);
  }

  /** Every visible pane: all of them, or the zoomed one over the whole box. */
  placed(): Map<string, Placed> {
    const out = new Map<string, Placed>();
    if (this.zoomedId !== null) {
      out.set(this.zoomedId, { rect: this.area, fit: fitPane(this.area, this.measured) });
      return out;
    }
    for (const [id, rect] of layout(this.current.tree, this.area)) {
      out.set(id, { rect, fit: fitPane(rect, this.measured) });
    }
    return out;
  }

  /** Where every pane is in the grid, zoom or no zoom. */
  tiled(): Map<string, Rect> {
    return layout(this.current.tree, this.area);
  }

  /** The grips of the grid as it is drawn. None while zoomed: there is one pane. */
  grips(reach: number): Grip[] {
    if (this.zoomedId !== null) return [];
    return grips(this.tiled(), this.area, reach);
  }

  /** The terminals that should draw with WebGL now. */
  webgl(eligible: (id: string) => boolean, budget = WEBGL_BUDGET): Set<string> {
    const shown = this.placed();
    const tiled = this.tiled();
    return webglPanes(
      this.ids.map((id) => {
        const rect = shown.get(id)?.rect ?? tiled.get(id);
        return {
          id,
          area: rect === undefined ? 0 : rect.w * rect.h,
          visible: shown.has(id),
          eligible: eligible(id),
        };
      }),
      budget,
    );
  }

  /* ---- commits ----------------------------------------------------- */

  /**
   * A new terminal. While the tab is automatic every terminal re-tiles; once it is
   * manual the largest is split. Zoom ends first, since the newcomer must be seen. The
   * new terminal's size comes back in `opened`, and counts as told: the shell opens it at
   * that size, so it is not resized again.
   */
  add(id: string, { foreign = false }: { readonly foreign?: boolean } = {}): Committed & { readonly opened: PtySize } {
    this.cancelDrag();
    this.zoomedId = null;
    this.current = addPane(this.current, id, this.area, this.floor);
    const fit = this.placed().get(id)?.fit ?? fitPane(this.area, this.measured);
    const opened = { cols: fit.cols, rows: fit.rows };
    if (foreign) this.foreign.add(id);
    else this.sizes.set(id, opened);
    return { opened, ...this.commit() };
  }

  /**
   * N-WP28: a tab brought back from what was remembered, its leaves already this page's
   * keys. An empty grid takes the tree as it was — re-tiled at this box if it lays itself
   * out, with its ratios if a hand set them; a grid that already holds panes takes each one
   * as a new terminal, as {@link add} would. Zoom ends. Every restored terminal's size comes
   * back in `opened` and counts as told — the shell opens it at that size — and `resizes`
   * are the panes already here whose size the newcomers changed.
   */
  restore(tab: PaneTab): Committed & { readonly opened: ReadonlyMap<string, PtySize> } {
    this.cancelDrag();
    this.zoomedId = null;
    const present = new Set(ids(this.current.tree));
    const incoming = ids(tab.tree).filter((id) => !present.has(id));
    if (this.current.tree === null) {
      this.current = tab.manual ? { tree: tab.tree, manual: true } : evenOut(tab, this.area, this.floor);
    } else {
      for (const id of incoming) this.current = addPane(this.current, id, this.area, this.floor);
    }
    const placed = this.placed();
    const opened = new Map<string, PtySize>();
    for (const id of incoming) {
      const fit = placed.get(id)?.fit ?? fitPane(this.area, this.measured);
      const size = { cols: fit.cols, rows: fit.rows };
      opened.set(id, size);
      this.sizes.set(id, size);
    }
    return { opened, ...this.commit() };
  }

  /**
   * A foreign pane becomes this grid's own — its tab went (N-WP26). `told` is the size its
   * pseudo-terminal already has, so it is resized only if this grid gives it another.
   */
  adopt(id: string, told: PtySize | undefined): Committed {
    if (!this.foreign.delete(id)) return { resizes: [] };
    if (told !== undefined) this.sizes.set(id, told);
    return this.commit();
  }

  /** A terminal closed: automatic re-tiles, manual gives the space to the neighbour. */
  close(id: string): Committed {
    this.cancelDrag();
    if (this.zoomedId === id) this.zoomedId = null;
    this.current = closePane(this.current, id, this.area, this.floor);
    this.sizes.delete(id);
    this.foreign.delete(id);
    return this.commit();
  }

  /** Two terminals swapped. The mode stays what it was. */
  swap(a: string, b: string): Committed {
    this.cancelDrag();
    if (this.zoomedId !== null) return { resizes: [] };
    this.current = swapPanes(this.current, a, b);
    return this.commit();
  }

  /** *Even out*: the one way back to automatic. */
  evenOut(): Committed {
    this.cancelDrag();
    this.current = evenOut(this.current, this.area, this.floor);
    return this.commit();
  }

  /** One terminal over the whole grid; the same one again, or another call, restores. */
  zoom(id: string): Committed {
    this.cancelDrag();
    if (!this.ids.includes(id)) return { resizes: [] };
    this.zoomedId = this.zoomedId === id ? null : id;
    return this.commit();
  }

  unzoom(): Committed {
    if (this.zoomedId === null) return { resizes: [] };
    this.zoomedId = null;
    return this.commit();
  }

  /** A new cell size — the page moved to a screen with another pixel ratio. */
  remeasure(metrics: Metrics): Committed {
    this.cancelDrag();
    this.measured = metrics;
    if (!this.current.manual) this.current = evenOut(this.current, this.area, this.floor);
    return this.commit();
  }

  /**
   * Tell the pseudo-terminals whose size changed, once each. Hidden terminals are left at
   * the size they have, and foreign ones are never told: their own tab sizes them.
   */
  commit(): Committed {
    const resizes: Resize[] = [];
    for (const [id, { fit }] of this.placed()) {
      if (this.foreign.has(id)) continue;
      const was = this.sizes.get(id);
      if (was !== undefined && was.cols === fit.cols && was.rows === fit.rows) continue;
      this.sizes.set(id, { cols: fit.cols, rows: fit.rows });
      resizes.push({ id, cols: fit.cols, rows: fit.rows });
    }
    return { resizes };
  }

  /* ---- previews ---------------------------------------------------- */

  /**
   * The grid's box changed — the window, or the split beside the canvas. A preview: the
   * page commits once the box has been still for a moment. An automatic tab re-tiles,
   * because the best grid shape depends on the box.
   */
  resizeBox(box: Rect): void {
    this.cancelDrag();
    this.area = box;
    if (!this.current.manual) this.current = evenOut(this.current, this.area, this.floor);
  }

  /** A grip pressed. Nothing changes until it moves. */
  beginDrag(grip: Grip): void {
    if (this.zoomedId !== null) return;
    this.drag = { start: this.current, grip };
  }

  /**
   * The grip moved `dx, dy` from where it was pressed. A preview; the part of the move
   * the minimum let through comes back, so the page can tell where the border stopped.
   */
  dragTo(dx: number, dy: number): { readonly dx: number; readonly dy: number } {
    if (this.drag === null) return { dx: 0, dy: 0 };
    const moved = dragGrip(this.drag.start, this.area, this.drag.grip, dx, dy, this.min);
    this.current = moved.tab;
    return moved.applied;
  }

  /** The grip let go: the preview becomes the tab, and the pseudo-terminals are told. */
  endDrag(): Committed {
    if (this.drag === null) return { resizes: [] };
    this.drag = null;
    return this.commit();
  }

  /** A drag abandoned (Escape, a lost pointer): the tab goes back to where it started. */
  cancelDrag(): void {
    if (this.drag === null) return;
    this.current = this.drag.start;
    this.drag = null;
  }
}
