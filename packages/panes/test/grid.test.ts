/**
 * The grid page's decisions: the floor, a pane's pseudo-terminal, the grips, the
 * renderer budget, and the rule that a pseudo-terminal is told its size once per gesture.
 *
 * The cells are N-WP23's 8 × 17 px and the frame is what the page draws — a 22 px title
 * bar and a 1 px border — so the numbers here are the ones the page sees on 1080p. The
 * properties run over seeded random sequences, as `tree.test.ts` does: `PANES_SEED=<n>`
 * runs one alone.
 */
import assert from 'node:assert/strict';
import test from 'node:test';

import {
  bodyFloor,
  dragGrip,
  dragMin,
  fitPane,
  FLOOR_CELLS,
  gripAt,
  GridModel,
  grips,
  MIN_SHARE,
  paneAt,
  paneFloor,
  previewScale,
  WEBGL_BUDGET,
  webglPanes,
} from '../src/grid.ts';
import type { Grip, Metrics, PtySize } from '../src/grid.ts';
import { EMPTY_PANE_TAB, evenGrid, evenOut, ids, layout, resizePane, swap } from '../src/tree.ts';
import type { Dir, Leaf, PaneNode, Rect, Size, Split } from '../src/tree.ts';

const L = (id: string): Leaf => ({ kind: 'leaf', id });
const split = (dir: Dir, ratios: number[], ...children: PaneNode[]): Split => ({ kind: 'split', dir, children, ratios });
const row = (ratios: number[], ...children: PaneNode[]): Split => split('row', ratios, ...children);
const column = (ratios: number[], ...children: PaneNode[]): Split => split('column', ratios, ...children);
const box = (w: number, h: number, x = 0, y = 0): Rect => ({ x, y, w, h });

/** What the page measures on the maintainer's machine, give or take a fraction of a cell. */
const METRICS: Metrics = { cell: { w: 8, h: 17 }, frame: { w: 1, h: 23 }, inset: { w: 18, h: 2 } };
/** 1920 × 1080 less the page's toolbar. */
const GRID = box(1920, 1048);

const names = (count: number, from = 1): string[] => Array.from({ length: count }, (_, i) => `p${i + from}`);

/* ------------------------------------------------------------------ *
 * A seeded generator, as in tree.test.ts
 * ------------------------------------------------------------------ */

function random(seed: number) {
  let state = seed >>> 0;
  const next = (): number => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
  return {
    next,
    int: (lo: number, hi: number): number => lo + Math.floor(next() * (hi - lo + 1)),
    chance: (p: number): boolean => next() < p,
    pick: <T>(list: readonly T[]): T => {
      const one = list[Math.floor(next() * list.length)];
      if (one === undefined) throw new Error('pick from an empty list');
      return one;
    },
  };
}

function seeds(count: number): number[] {
  const only = process.env['PANES_SEED'];
  if (only !== undefined && only !== '') return [Number(only)];
  return Array.from({ length: count }, (_, i) => i + 1);
}

function withSeed(seed: number, run: () => void): void {
  try {
    run();
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    throw new Error(`seed ${seed} (PANES_SEED=${seed} reproduces it): ${message}`, { cause: error });
  }
}

/* ------------------------------------------------------------------ *
 * The floor
 * ------------------------------------------------------------------ */

test('the floor is 80 × 24 cells, and the pane floor and the drag minimum come from the measured cell', () => {
  assert.deepEqual(FLOOR_CELLS, { cols: 80, rows: 24 });
  assert.deepEqual(bodyFloor(METRICS), { w: 80 * 8 + 18, h: 24 * 17 + 2 });
  assert.deepEqual(paneFloor(METRICS), { w: 80 * 8 + 18 + 1, h: 24 * 17 + 2 + 23 });
  assert.equal(MIN_SHARE, 1 / 4);
  assert.deepEqual(dragMin(METRICS), { w: 659 / 4, h: 433 / 4 });
  // A cell measured at another pixel ratio moves every number with it.
  const wide: Metrics = { ...METRICS, cell: { w: 7.2246, h: 16 } };
  assert.equal(paneFloor(wide).w, 80 * 7.2246 + 19);
});

/* ------------------------------------------------------------------ *
 * One pane's pseudo-terminal
 * ------------------------------------------------------------------ */

test('a pane above the floor reflows: scale 1, and as many cells as its body holds', () => {
  const fit = fitPane({ w: 1920, h: 1048 }, METRICS);
  assert.equal(fit.scale, 1);
  assert.deepEqual(fit.body, { w: 1919, h: 1025 });
  assert.deepEqual(fit.box, fit.body);
  assert.equal(fit.cols, Math.floor((1919 - 18) / 8));
  assert.equal(fit.rows, Math.floor((1025 - 2) / 17));
  // Exactly on the floor is still the floor, not one cell short of it.
  const exact = fitPane(paneFloor(METRICS), METRICS);
  assert.deepEqual([exact.scale, exact.cols, exact.rows], [1, 80, 24]);
});

test('a pane below the floor keeps a pseudo-terminal of at least 80 × 24 and is drawn smaller', () => {
  // One of twelve on 1080p: 480 × 349.
  const fit = fitPane({ w: 480, h: 349 }, METRICS);
  assert.ok(fit.scale < 1);
  assert.equal(fit.scale, Math.min(479 / 658, 326 / 410));
  assert.ok(fit.cols >= 80 && fit.rows >= 24, `${fit.cols} × ${fit.rows}`);
  assert.equal(fit.cols, 80, 'the width set the scale, so the columns are exactly the floor');
  assert.ok(Math.abs(fit.box.w * fit.scale - fit.body.w) < 1e-9 && Math.abs(fit.box.h * fit.scale - fit.body.h) < 1e-9);
});

test('a pane with no room to draw keeps the floor and is drawn at nothing', () => {
  for (const rect of [{ w: 1, h: 400 }, { w: 400, h: 23 }, { w: 0, h: 0 }]) {
    const fit = fitPane(rect, METRICS);
    assert.deepEqual([fit.scale, fit.cols, fit.rows], [0, 80, 24], JSON.stringify(rect));
  }
});

test('fitPane over random panes and cells: never under the floor, never a larger font, always inside its pane', () => {
  for (const seed of seeds(4000)) {
    withSeed(seed, () => {
      const rand = random(seed * 7919);
      const metrics: Metrics = {
        cell: { w: 4 + rand.next() * 12, h: 8 + rand.next() * 20 },
        frame: { w: rand.int(0, 3), h: rand.int(0, 40) },
        inset: { w: rand.int(0, 30), h: rand.int(0, 10) },
      };
      const rect = { w: rand.int(0, 3000), h: rand.int(0, 2000) };
      const fit = fitPane(rect, metrics);
      assert.ok(fit.cols >= FLOOR_CELLS.cols && fit.rows >= FLOOR_CELLS.rows, `${fit.cols} × ${fit.rows}`);
      assert.ok(fit.scale >= 0 && fit.scale <= 1, `scale ${fit.scale}`);
      if (fit.scale > 0) {
        assert.ok(fit.box.w * fit.scale <= fit.body.w + 1e-6 && fit.box.h * fit.scale <= fit.body.h + 1e-6, 'drawn outside its pane');
        // The cells it was given fit in the box it is drawn in.
        assert.ok(fit.cols * metrics.cell.w + metrics.inset.w <= fit.box.w + 1e-6, 'columns overflow the box');
        assert.ok(fit.rows * metrics.cell.h + metrics.inset.h <= fit.box.h + 1e-6, 'rows overflow the box');
      }
      const floor = paneFloor(metrics);
      const above = rect.w >= floor.w && rect.h >= floor.h;
      if (above) assert.equal(fit.scale, 1, 'a pane at or above the floor is never shrunk');
    });
  }
});

test('during a gesture a terminal is shrunk to fit its pane, never enlarged', () => {
  const committed = fitPane({ w: 800, h: 600 }, METRICS);
  assert.equal(committed.scale, 1);
  assert.equal(previewScale(committed, { w: committed.body.w * 2, h: committed.body.h }), 1);
  assert.equal(previewScale(committed, { w: committed.body.w / 2, h: committed.body.h }), 0.5);
  const scaled = fitPane({ w: 480, h: 349 }, METRICS);
  assert.equal(previewScale(scaled, { w: 2000, h: 2000 }), scaled.scale);
  assert.equal(previewScale(scaled, { w: 0, h: 100 }), 0);
});

/* ------------------------------------------------------------------ *
 * Grips
 * ------------------------------------------------------------------ */

test('a 2 × 2 grid has four edges and one corner where four panes meet', () => {
  const tree = column([0.5, 0.5], row([0.5, 0.5], L('a'), L('b')), row([0.5, 0.5], L('c'), L('d')));
  const placed = layout(tree, box(1000, 800));
  const found = grips(placed, box(1000, 800), 4);
  const edges = found.filter((g) => g.kind === 'edge').map((g) => g.kind === 'edge' && `${g.id}:${g.edge}`);
  assert.deepEqual(edges.sort(), ['a:bottom', 'a:right', 'b:bottom', 'c:right']);
  const corners = found.filter((g) => g.kind === 'corner');
  assert.equal(corners.length, 1);
  const corner = corners[0];
  assert.ok(corner?.kind === 'corner');
  assert.deepEqual([corner.id, corner.corner, corner.at], ['a', 'bottom-right', { x: 500, y: 400 }]);

  // A press: the corner wins near the crossing, an edge along a border, nothing inside a pane.
  assert.equal(gripAt(found, 501, 399)?.kind, 'corner');
  assert.deepEqual(pick(gripAt(found, 500, 100)), 'a:right');
  assert.deepEqual(pick(gripAt(found, 250, 402)), 'a:bottom');
  assert.deepEqual(pick(gripAt(found, 750, 398)), 'b:bottom');
  assert.deepEqual(pick(gripAt(found, 503, 700)), 'c:right');
  assert.equal(gripAt(found, 250, 200), undefined);
  assert.equal(paneAt(placed, 250, 200), 'a');
  assert.equal(paneAt(placed, 999, 799), 'd');
  assert.equal(paneAt(placed, 1000, 800), undefined);
});

function pick(grip: Grip | undefined): string | undefined {
  if (grip === undefined) return undefined;
  return grip.kind === 'edge' ? `${grip.id}:${grip.edge}` : `${grip.id}:${grip.corner}`;
}

test('a corner at a T belongs to the pane on the stem side, whose two edges both cross there', () => {
  // a across the top; b and c below it. The b|c border stops at a's bottom.
  const t = column([0.5, 0.5], L('a'), row([0.5, 0.5], L('b'), L('c')));
  const found = grips(layout(t, box(1000, 800)), box(1000, 800), 4);
  const corner = found.find((g) => g.kind === 'corner');
  assert.ok(corner?.kind === 'corner');
  assert.deepEqual([corner.id, corner.corner, corner.at], ['b', 'top-right', { x: 500, y: 400 }]);

  // a and b stacked on the left, c down the whole right side.
  const side = row([0.5, 0.5], column([0.5, 0.5], L('a'), L('b')), L('c'));
  const other = grips(layout(side, box(1000, 800)), box(1000, 800), 4).filter((g) => g.kind === 'corner');
  assert.equal(other.length, 1, 'two vertical edges meeting one horizontal one at one point is one corner');
  assert.deepEqual(other.map(pick), ['a:bottom-right']);

  // Dragging that corner moves both borders at the point.
  const dragged = dragGrip({ tree: side, manual: false }, box(1000, 800), other[0] as Grip, 100, 50, { w: 50, h: 50 });
  assert.deepEqual(dragged.applied, { dx: 100, dy: 50 });
  assert.deepEqual(layout(dragged.tab.tree, box(1000, 800)).get('a'), box(600, 450));
  assert.equal(dragged.tab.manual, true);
});

test('twelve panes on 1080p have every border and every crossing as a grip', () => {
  const tree = evenGrid(names(12), GRID, paneFloor(METRICS));
  const placed = layout(tree, GRID);
  const found = grips(placed, GRID, 4);
  // Three rows of four: three vertical edges per row, and the bottom edges of two rows.
  assert.equal(found.filter((g) => g.kind === 'edge' && g.edge === 'right').length, 9);
  assert.equal(found.filter((g) => g.kind === 'edge' && g.edge === 'bottom').length, 8);
  // Each of the three column borders crosses each of the two row borders.
  const corners = found.filter((g) => g.kind === 'corner');
  assert.equal(corners.length, 6);
  for (const corner of corners) {
    assert.ok(corner.kind === 'corner' && corner.corner === 'bottom-right', 'in an even grid the pane above-left owns the crossing');
  }
});

test('a drag is worked out from where it started: back to zero is the tab it started with', () => {
  const start = { tree: evenGrid(names(4), box(1600, 900), paneFloor(METRICS)), manual: false };
  const placed = layout(start.tree, box(1600, 900));
  const edge = grips(placed, box(1600, 900), 4).find((g) => g.kind === 'edge' && g.edge === 'right');
  assert.ok(edge !== undefined);
  const out = dragGrip(start, box(1600, 900), edge, 120, 0, dragMin(METRICS));
  assert.equal(out.applied.dx, 120);
  assert.equal(out.tab.manual, true);
  assert.deepEqual(out.tab, resizePane(start, box(1600, 900), edge.id, 'right', 120, dragMin(METRICS)).tab);
  const back = dragGrip(start, box(1600, 900), edge, 0, 0, dragMin(METRICS));
  assert.equal(back.tab, start);
  // A vertical move of a vertical edge moves nothing.
  assert.equal(dragGrip(start, box(1600, 900), edge, 0, 80, dragMin(METRICS)).tab, start);
});

/* ------------------------------------------------------------------ *
 * Renderers
 * ------------------------------------------------------------------ */

test('WebGL goes to the fourteen largest visible terminals, the rest to the DOM', () => {
  const sixteen = names(16).map((id, i) => ({ id, area: 1000 + (i % 4) * 10, visible: true, eligible: true }));
  const chosen = webglPanes(sixteen);
  assert.equal(WEBGL_BUDGET, 14);
  assert.equal(chosen.size, 14);
  // The two smallest of the four smallest (area 1000) lose, in tree order: p9 and p13.
  assert.deepEqual(names(16).filter((id) => !chosen.has(id)), ['p9', 'p13']);
  // Twelve all get it.
  assert.equal(webglPanes(sixteen.slice(0, 12)).size, 12);
  // A terminal whose context was lost stays on the DOM, and its place goes to the next.
  const lost = webglPanes(sixteen.map((c) => (c.id === 'p2' ? { ...c, eligible: false } : c)));
  assert.equal(lost.has('p2'), false);
  assert.equal(lost.size, 14);
  // Visible ones first, whatever their size.
  const zoomed = webglPanes(
    names(16).map((id) => ({ id, area: id === 'p16' ? 10 : 1000, visible: id === 'p16', eligible: true })),
  );
  assert.equal(zoomed.has('p16'), true);
  assert.equal(zoomed.size, 14);
});

/* ------------------------------------------------------------------ *
 * The model: once per gesture
 * ------------------------------------------------------------------ */

function grow(count: number, area: Rect = GRID): { model: GridModel; opened: Map<string, PtySize> } {
  const model = new GridModel(area, METRICS);
  const opened = new Map<string, PtySize>();
  for (const id of names(count)) opened.set(id, model.add(id).opened);
  return { model, opened };
}

/** What every visible pane's pseudo-terminal should be told, from scratch. */
function fitsOf(model: GridModel): Map<string, PtySize> {
  return new Map([...model.placed()].map(([id, p]) => [id, { cols: p.fit.cols, rows: p.fit.rows }]));
}

test('a new terminal re-tiles an automatic tab, and only the terminals whose size changed are told', () => {
  const model = new GridModel(GRID, METRICS);
  const first = model.add('p1');
  assert.deepEqual(first.resizes, [], 'the first terminal opens at its size; nobody else exists');
  assert.equal(first.opened.cols, Math.floor((1919 - 18) / 8));
  for (const id of names(11, 2)) {
    const before = new Map(model.ids.map((one) => [one, model.told(one)]));
    const { resizes, opened } = model.add(id);
    assert.equal(resizes.some((r) => r.id === id), false, 'the newcomer opens at its size and is not resized');
    assert.deepEqual(opened, fitsOf(model).get(id));
    const changed = model.ids.filter((one) => one !== id && JSON.stringify(before.get(one)) !== JSON.stringify(fitsOf(model).get(one)));
    assert.deepEqual(resizes.map((r) => r.id).sort(), changed.sort(), `adding ${id}`);
    assert.equal(new Set(resizes.map((r) => r.id)).size, resizes.length, 'nobody is told twice');
  }
  assert.equal(model.tab.manual, false);
  // Twelve on 1080p: four by three, every one under the floor and scaled, every pty 80 × 24 or more.
  assert.deepEqual(ids(model.tab.tree), names(12));
  for (const [id, { fit }] of model.placed()) {
    assert.ok(fit.scale < 1, `${id} is drawn scaled`);
    assert.ok(fit.cols >= 80 && fit.rows >= 24, `${id}: ${fit.cols} × ${fit.rows}`);
  }
});

test('a drag tells nothing while it moves, and each changed terminal exactly once when it ends', () => {
  const { model } = grow(12);
  const before = fitsOf(model);
  const grip = model.grips(4).find((g) => g.kind === 'edge' && g.id === 'p1' && g.edge === 'right');
  assert.ok(grip !== undefined);
  model.beginDrag(grip);
  for (const dx of [10, 40, 80, 100]) {
    assert.equal(model.dragTo(dx, 0).dx, dx);
    assert.equal(model.dragging, true);
    // Nothing is told mid-drag: what the ptys were told is still what they had.
    for (const id of model.ids) assert.deepEqual(model.told(id), before.get(id));
  }
  const { resizes } = model.endDrag();
  assert.deepEqual(resizes.map((r) => r.id).sort(), ['p1', 'p2'], 'the two panes beside the border');
  assert.equal(model.tab.manual, true, 'the first manual drag turns the tab manual');
  assert.deepEqual(model.endDrag().resizes, [], 'ending twice tells nobody twice');
  assert.deepEqual(model.commit().resizes, [], 'and a commit after it finds nothing to tell');
});

test('a drag brought back to where it started tells nobody and leaves the tab automatic', () => {
  const { model } = grow(6);
  const grip = model.grips(4).find((g) => g.kind === 'corner');
  assert.ok(grip !== undefined);
  model.beginDrag(grip);
  model.dragTo(90, 60);
  model.dragTo(0, 0);
  assert.deepEqual(model.endDrag().resizes, []);
  assert.equal(model.tab.manual, false);
});

test('a corner drag where four panes meet tells every pane in both rows, once', () => {
  const { model } = grow(12);
  const corner = model.grips(4).find((g) => g.kind === 'corner' && g.id === 'p2');
  assert.ok(corner?.kind === 'corner');
  const before = fitsOf(model);
  model.beginDrag(corner);
  assert.deepEqual(model.dragTo(60, 40), { dx: 60, dy: 40 });
  const { resizes } = model.endDrag();
  const after = fitsOf(model);
  const changed = model.ids.filter((id) => JSON.stringify(before.get(id)) !== JSON.stringify(after.get(id)));
  // The row border moved, so the first two rows change height, and the p2|p3 border moved
  // too. p2 itself grew on both axes in nearly its own aspect, so its scaled pty keeps its
  // 80 × 26: a pane under the floor is told only when its cells change, not its pixels.
  const told = resizes.map((r) => r.id).sort();
  assert.deepEqual(told, changed.sort());
  assert.deepEqual(told, ['p1', 'p3', 'p4', 'p5', 'p6', 'p7', 'p8']);
  assert.deepEqual(before.get('p2'), after.get('p2'));
  assert.equal(new Set(told).size, told.length);
});

test('a cancelled drag puts the tab back', () => {
  const { model } = grow(4);
  const start = model.tab;
  const grip = model.grips(4)[0];
  assert.ok(grip !== undefined);
  model.beginDrag(grip);
  model.dragTo(50, 50);
  model.cancelDrag();
  assert.equal(model.tab, start);
  assert.equal(model.dragging, false);
});

test('zoom tells only the zoomed terminal, hides the rest at their size, and unzoom tells it back', () => {
  const { model } = grow(12);
  const before = fitsOf(model);
  const zoomed = model.zoom('p5');
  assert.deepEqual(zoomed.resizes.map((r) => r.id), ['p5']);
  assert.deepEqual([...model.placed().keys()], ['p5']);
  assert.deepEqual(model.placed().get('p5')?.rect, GRID);
  assert.equal(model.placed().get('p5')?.fit.scale, 1, 'one terminal over the grid is above the floor and reflows');
  for (const id of model.ids) {
    if (id !== 'p5') assert.deepEqual(model.told(id), before.get(id), `${id} is hidden at its size`);
  }
  assert.deepEqual(model.grips(4), [], 'no grips while zoomed');
  // Gestures that need the grid wait for it.
  assert.deepEqual(model.swap('p1', 'p2').resizes, []);
  model.beginDrag({ kind: 'edge', id: 'p1', edge: 'right', hit: box(0, 0) });
  assert.equal(model.dragging, false);

  const back = model.zoom('p5');
  assert.deepEqual(back.resizes, [{ id: 'p5', ...before.get('p5')! }]);
  assert.equal(model.zoomed, null);
  model.zoom('p7');
  assert.deepEqual(model.unzoom().resizes.map((r) => r.id), ['p7']);
  assert.deepEqual(model.unzoom().resizes, []);
});

test('close: an automatic tab re-tiles, a manual one gives the space to the neighbour only', () => {
  const auto = grow(5).model;
  const closed = auto.close('p5');
  assert.equal(auto.told('p5'), undefined);
  assert.deepEqual(ids(auto.tab.tree), names(4));
  assert.ok(closed.resizes.length > 0);

  const { model } = grow(12);
  const grip = model.grips(4).find((g) => g.kind === 'edge' && g.id === 'p1' && g.edge === 'right');
  assert.ok(grip !== undefined);
  model.beginDrag(grip);
  model.dragTo(100, 0);
  model.endDrag();
  const { resizes } = model.close('p3');
  assert.deepEqual(resizes.map((r) => r.id), ['p2'], "p3's space goes to the one before it");
  assert.equal(model.tab.manual, true);
  // Closing the zoomed one ends the zoom.
  model.zoom('p4');
  model.close('p4');
  assert.equal(model.zoomed, null);
});

test('even out returns the tab to automatic and tells the terminals it moved', () => {
  const { model } = grow(12);
  const auto = fitsOf(model);
  const grip = model.grips(4).find((g) => g.kind === 'corner');
  assert.ok(grip !== undefined);
  model.beginDrag(grip);
  model.dragTo(-70, 30);
  const moved = model.endDrag().resizes.map((r) => r.id).sort();
  const { resizes } = model.evenOut();
  assert.equal(model.tab.manual, false);
  assert.deepEqual(resizes.map((r) => r.id).sort(), moved, 'exactly the ones the drag had moved go back');
  for (const id of model.ids) assert.deepEqual(model.told(id), auto.get(id));
});

test('a swap keeps the mode and tells the two only when their sizes differ', () => {
  const { model } = grow(12);
  assert.deepEqual(model.swap('p1', 'p6').resizes, [], 'two panes of one size swap without a resize');
  assert.deepEqual(ids(model.tab.tree), ids(swap(evenGrid(names(12), GRID, paneFloor(METRICS)), 'p1', 'p6')));
  assert.equal(model.tab.manual, false);
  const grip = model.grips(4).find((g) => g.kind === 'edge' && g.id === 'p6' && g.edge === 'right');
  assert.ok(grip !== undefined);
  model.beginDrag(grip);
  model.dragTo(150, 0);
  model.endDrag();
  const { resizes } = model.swap('p6', 'p3');
  assert.deepEqual(resizes.map((r) => r.id).sort(), ['p3', 'p6']);
  assert.equal(model.tab.manual, true);
});

test('a settled box re-tiles an automatic tab; a manual tab keeps its ratios', () => {
  const { model } = grow(6);
  model.resizeBox(box(1000, 1600));
  const shape = model.tab.tree;
  assert.deepEqual(shape, evenOut({ tree: shape, manual: false }, box(1000, 1600), paneFloor(METRICS)).tree);
  const { resizes } = model.commit();
  assert.deepEqual(resizes.map((r) => r.id).sort(), names(6).sort());
  assert.deepEqual(model.commit().resizes, []);
});

test('sixteen terminals: fourteen WebGL, the two smallest on the DOM; zoom keeps every context', () => {
  const { model } = grow(16);
  const chosen = model.webgl(() => true);
  assert.equal(chosen.size, 14);
  assert.equal(model.webgl(() => true, 14).size, 14);
  model.zoom('p16');
  const zoomed = model.webgl(() => true);
  assert.equal(zoomed.has('p16'), true);
  assert.equal(zoomed.size, 14);
});

/* ------------------------------------------------------------------ *
 * Properties: random gestures through the model
 * ------------------------------------------------------------------ */

test('properties over random gestures: told once per change, never under the floor, tiling, hidden left alone', () => {
  for (const seed of seeds(250)) {
    withSeed(seed, () => {
      const rand = random(seed * 104_729);
      const area = box(rand.int(600, 3840), rand.int(400, 2160));
      const model = new GridModel(area, METRICS);
      let next = 1;
      for (let step = 0; step < 40; step += 1) {
        const before = new Map(model.ids.map((id) => [id, model.told(id)]));
        const zoomedBefore = model.zoomed;
        const present = model.ids;
        const roll = rand.next();
        let resizes: readonly { readonly id: string; readonly cols: number; readonly rows: number }[] = [];
        let opened: string | undefined;
        if (present.length === 0 || (roll < 0.25 && present.length < 20)) {
          opened = `p${next++}`;
          resizes = model.add(opened).resizes;
        } else if (roll < 0.35) {
          resizes = model.close(rand.pick(present)).resizes;
        } else if (roll < 0.45) {
          resizes = model.swap(rand.pick(present), rand.pick(present)).resizes;
        } else if (roll < 0.5) {
          resizes = model.evenOut().resizes;
        } else if (roll < 0.58) {
          resizes = model.zoom(rand.pick(present)).resizes;
        } else if (roll < 0.62) {
          resizes = model.unzoom().resizes;
        } else if (roll < 0.68) {
          model.resizeBox(box(rand.int(600, 3840), rand.int(400, 2160)));
          resizes = model.commit().resizes;
        } else {
          const list = model.grips(4);
          if (list.length > 0) {
            model.beginDrag(rand.pick(list));
            const moves = rand.int(1, 6);
            for (let m = 0; m < moves; m += 1) {
              model.dragTo(rand.int(-600, 600), rand.int(-400, 400));
              // Mid-drag, nobody has been told anything new.
              for (const id of model.ids) assert.deepEqual(model.told(id), before.get(id), 'told mid-drag');
            }
            resizes = rand.chance(0.1) ? (model.cancelDrag(), []) : model.endDrag().resizes;
          }
        }

        const told = resizes.map((r) => r.id);
        assert.equal(new Set(told).size, told.length, 'a terminal told twice in one gesture');
        const placed = model.placed();
        for (const [id, { fit }] of placed) {
          assert.deepEqual(model.told(id), { cols: fit.cols, rows: fit.rows }, `${id} was not told its size`);
          assert.ok(fit.cols >= 80 && fit.rows >= 24, `${id}: ${fit.cols} × ${fit.rows}`);
          const was = before.get(id);
          const changed = was === undefined ? id !== opened : was.cols !== fit.cols || was.rows !== fit.rows;
          assert.equal(told.includes(id), changed && id !== opened, `${id}: told ${told.includes(id)}, changed ${changed}`);
        }
        for (const id of told) assert.ok(placed.has(id), `${id} was told while hidden`);
        // A terminal hidden before and after a gesture keeps the size it had.
        if (zoomedBefore !== null && model.zoomed !== null) {
          for (const id of model.ids) {
            if (!placed.has(id) && before.has(id)) assert.deepEqual(model.told(id), before.get(id), `${id} moved while hidden`);
          }
        }
        if (model.zoomed === null) assertTiles(model.tiled(), model.box);
      }
    });
  }
});

function assertTiles(placed: ReadonlyMap<string, Rect>, area: Rect): void {
  let sum = 0;
  const list = [...placed.values()];
  for (const one of list) {
    assert.ok(one.x >= area.x && one.y >= area.y && one.x + one.w <= area.x + area.w && one.y + one.h <= area.y + area.h, 'outside the box');
    sum += one.w * one.h;
  }
  if (list.length > 0) assert.equal(sum, area.w * area.h, 'a gap or an overlap');
  for (let i = 0; i < list.length; i += 1) {
    for (let j = i + 1; j < list.length; j += 1) {
      const a = list[i] as Rect;
      const b = list[j] as Rect;
      const w = Math.min(a.x + a.w, b.x + b.w) - Math.max(a.x, b.x);
      const h = Math.min(a.y + a.h, b.y + b.h) - Math.max(a.y, b.y);
      assert.ok(w <= 0 || h <= 0, 'two panes overlap');
    }
  }
}

test('an empty model has nothing to draw, nothing to grip and nothing to tell', () => {
  const model = new GridModel(GRID, METRICS);
  assert.equal(model.placed().size, 0);
  assert.deepEqual(model.grips(4), []);
  assert.deepEqual(model.commit().resizes, []);
  assert.deepEqual(model.evenOut().resizes, []);
  assert.deepEqual(model.zoom('nobody').resizes, []);
  assert.deepEqual(model.close('nobody').resizes, []);
  assert.deepEqual(model.tab, EMPTY_PANE_TAB);
  const size: Size = model.floor;
  assert.deepEqual(size, paneFloor(METRICS));
});

/* ------------------------------------------------------------------ *
 * N-WP28: a tab brought back
 * ------------------------------------------------------------------ */

test('restore: an empty grid takes a hand-set tree as it was, and every terminal opens at its fit', () => {
  const model = new GridModel(GRID, METRICS);
  const tree = row([0.3, 0.7], L('p1'), column([0.25, 0.75], L('p2'), L('p3')));
  const { opened, resizes } = model.restore({ tree, manual: true });
  assert.deepEqual(model.tab, { tree, manual: true }, 'the shape and the ratios, untouched');
  assert.deepEqual(resizes, [], 'nobody was here to be resized');
  assert.deepEqual([...opened.keys()], ['p1', 'p2', 'p3']);
  for (const [id, size] of opened) {
    assert.deepEqual(size, fitsOf(model).get(id), id);
    assert.deepEqual(model.told(id), size, `${id} counts as told`);
  }
  assert.deepEqual(model.commit().resizes, [], 'a commit after it tells nobody again');
});

test('restore: an automatic tab is re-tiled at this box, in its order', () => {
  const model = new GridModel(GRID, METRICS);
  const tree = row([0.9, 0.1], L('p1'), L('p2'));
  model.restore({ tree, manual: false });
  assert.equal(model.tab.manual, false);
  assert.deepEqual(model.ids, ['p1', 'p2']);
  assert.deepEqual(model.tab, evenOut({ tree, manual: false }, GRID, model.floor), 'laid out again, not as stored');
});

test('restore: a grid that already holds panes takes the restored ones as new terminals', () => {
  const { model } = grow(2);
  const before = fitsOf(model);
  const { opened, resizes } = model.restore({ tree: row([0.5, 0.5], L('r1'), L('r2')), manual: true });
  assert.deepEqual(model.ids.slice(0, 2), [...before.keys()]);
  assert.deepEqual(new Set(model.ids), new Set([...before.keys(), 'r1', 'r2']));
  assert.deepEqual([...opened.keys()], ['r1', 'r2']);
  assert.ok(resizes.every((one) => before.has(one.id)), 'only the panes already here are resized');
  assert.ok(resizes.length > 0, 'and an automatic grid re-tiles them');
  assert.equal(model.zoomed, null);
});
