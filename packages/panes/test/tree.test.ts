/**
 * The split tree, as tables and as properties.
 *
 * The tables pin what each function does on cases a person can check by hand:
 * the grid shapes for one to twelve terminals, which neighbour inherits a
 * closed terminal's space, where a drag stops. The properties are the reason
 * the model is a tree at all — every layout tiles its box with no gap and no
 * overlap, no drag pushes a terminal under the floor, a swap and a resize can
 * be undone — and they are checked over thousands of random sequences of
 * gestures rather than a handful of examples.
 *
 * The randomness is a seeded generator written here (mulberry32), so a run is
 * the same run everywhere and a failure names the seed that reproduces it:
 * `PANES_SEED=<n> npm test` in this package runs that one sequence alone.
 */
import assert from 'node:assert/strict';
import test from 'node:test';

import {
  addPane,
  closePane,
  EMPTY_PANE_TAB,
  evenGrid,
  evenOut,
  fits,
  ids,
  layout,
  normalise,
  readPaneTab,
  removeLeaf,
  resizeCorner,
  resizeEdge,
  resizePane,
  resizePaneCorner,
  scaleToFit,
  splitLargest,
  swap,
  swapPanes,
  toStored,
} from '../src/tree.ts';
import type { Corner, Dir, Edge, Leaf, PaneNode, PaneTab, Rect, Size, Split } from '../src/tree.ts';

/* ------------------------------------------------------------------ *
 * Helpers
 * ------------------------------------------------------------------ */

const L = (id: string): Leaf => ({ kind: 'leaf', id });
const split = (dir: Dir, ratios: number[], ...children: PaneNode[]): Split => ({
  kind: 'split',
  dir,
  children,
  ratios,
});
const row = (ratios: number[], ...children: PaneNode[]): Split => split('row', ratios, ...children);
const column = (ratios: number[], ...children: PaneNode[]): Split =>
  split('column', ratios, ...children);

const box = (w: number, h: number, x = 0, y = 0): Rect => ({ x, y, w, h });

/** The 80 × 24 floor at an 8 × 17 px cell: what a 1080p screen of terminals is judged by. */
const FLOOR: Size = { w: 80 * 8, h: 24 * 17 };
const HD = box(1920, 1080);
const TALL = box(1080, 1920);

/** How many terminals each row of an even grid holds, top to bottom. */
function shape(tree: PaneNode | null): number[] {
  if (tree === null) return [];
  if (tree.kind === 'leaf') return [1];
  if (tree.dir === 'row') return [tree.children.length];
  return tree.children.map((child) => (child.kind === 'leaf' ? 1 : child.children.length));
}

/** The tree without its ratios: what a resize must leave alone. */
function skeleton(tree: PaneNode | null): unknown {
  if (tree === null) return null;
  if (tree.kind === 'leaf') return tree.id;
  return { dir: tree.dir, children: tree.children.map(skeleton) };
}

/** Every split's ratios, depth first. */
function ratiosOf(tree: PaneNode | null): number[][] {
  const found: number[][] = [];
  const visit = (node: PaneNode): void => {
    if (node.kind === 'leaf') return;
    found.push([...node.ratios]);
    node.children.forEach(visit);
  };
  if (tree !== null) visit(tree);
  return found;
}

function assertClose(actual: number, expected: number, message?: string, tolerance = 1e-12): void {
  assert.ok(
    Math.abs(actual - expected) <= tolerance,
    `${message ?? 'value'}: ${actual} is not within ${tolerance} of ${expected}`,
  );
}

function assertRatios(actual: PaneNode | null, expected: number[][], tolerance = 1e-12): void {
  const got = ratiosOf(actual);
  assert.equal(got.length, expected.length, 'number of splits');
  got.forEach((ratios, index) => {
    const want = expected[index] ?? [];
    assert.equal(ratios.length, want.length, `split ${index} has ${ratios.length} ratios`);
    ratios.forEach((ratio, at) => assertClose(ratio, want[at] ?? NaN, `split ${index} ratio ${at}`, tolerance));
  });
}

function rectOf(tree: PaneNode | null, area: Rect, id: string): Rect {
  const found = layout(tree, area).get(id);
  assert.ok(found !== undefined, `${id} has no rectangle`);
  return found;
}

/** The four invariants every function promises to return. */
function assertInvariants(tree: PaneNode | null, where: string): void {
  const seen = new Set<string>();
  const visit = (node: PaneNode, parent: Dir | undefined): void => {
    if (node.kind === 'leaf') {
      assert.equal(typeof node.id, 'string', `${where}: a leaf id is not a string`);
      assert.ok(!seen.has(node.id), `${where}: id ${node.id} appears twice`);
      seen.add(node.id);
      return;
    }
    assert.ok(node.dir === 'row' || node.dir === 'column', `${where}: a split has dir ${String(node.dir)}`);
    assert.ok(node.children.length >= 2, `${where}: a split has ${node.children.length} children`);
    assert.equal(node.ratios.length, node.children.length, `${where}: ratios and children disagree`);
    assert.notEqual(node.dir, parent, `${where}: a ${node.dir} split sits inside a ${node.dir} split`);
    let sum = 0;
    for (const ratio of node.ratios) {
      assert.ok(Number.isFinite(ratio) && ratio > 0, `${where}: a ratio of ${ratio}`);
      sum += ratio;
    }
    assert.ok(Math.abs(sum - 1) < 1e-9, `${where}: ratios sum to ${sum}`);
    for (const child of node.children) visit(child, node.dir);
  };
  if (tree !== null) visit(tree, undefined);
}

/** Every rectangle inside the box, none overlapping another, together exactly its area. */
function assertTiles(tree: PaneNode | null, area: Rect, where: string): void {
  const rects = [...layout(tree, area).entries()];
  assert.deepEqual(
    rects.map(([id]) => id),
    ids(tree),
    `${where}: layout and ids disagree on the terminals`,
  );
  let total = 0;
  for (const [id, rect] of rects) {
    for (const value of [rect.x, rect.y, rect.w, rect.h]) {
      assert.ok(Number.isInteger(value), `${where}: ${id} is not in whole pixels: ${JSON.stringify(rect)}`);
    }
    assert.ok(rect.w >= 0 && rect.h >= 0, `${where}: ${id} has a negative size`);
    assert.ok(
      rect.x >= area.x &&
        rect.y >= area.y &&
        rect.x + rect.w <= area.x + area.w &&
        rect.y + rect.h <= area.y + area.h,
      `${where}: ${id} ${JSON.stringify(rect)} leaves the box ${JSON.stringify(area)}`,
    );
    total += rect.w * rect.h;
  }
  for (let one = 0; one < rects.length; one += 1) {
    for (let other = one + 1; other < rects.length; other += 1) {
      const [idA, a] = rects[one]!;
      const [idB, b] = rects[other]!;
      const overlapW = Math.min(a.x + a.w, b.x + b.w) - Math.max(a.x, b.x);
      const overlapH = Math.min(a.y + a.h, b.y + b.h) - Math.max(a.y, b.y);
      assert.ok(
        overlapW <= 0 || overlapH <= 0,
        `${where}: ${idA} ${JSON.stringify(a)} overlaps ${idB} ${JSON.stringify(b)}`,
      );
    }
  }
  if (tree !== null) assert.equal(total, area.w * area.h, `${where}: the rectangles do not cover the box`);
}

/* ------------------------------------------------------------------ *
 * layout
 * ------------------------------------------------------------------ */

test('a lone terminal fills the box, wherever the box is', () => {
  assert.deepEqual([...layout(L('a'), box(800, 600, 30, -40))], [['a', box(800, 600, 30, -40)]]);
  assert.equal(layout(null, HD).size, 0);
});

test('boundaries are rounded, sizes are not: three thirds of 100 leave no gap', () => {
  const thirds = row([1 / 3, 1 / 3, 1 / 3], L('a'), L('b'), L('c'));
  assert.deepEqual([...layout(thirds, box(100, 10)).values()].map((rect) => rect.w), [33, 34, 33]);
  // Rounding each size instead would give 33 + 33 + 33 and a one-pixel hole.
  assertTiles(thirds, box(100, 10), 'thirds');
});

test('two halves of an odd width share it without a gap or an overlap', () => {
  const halves = row([0.5, 0.5], L('a'), L('b'));
  assert.deepEqual(rectOf(halves, box(101, 10), 'a'), box(51, 10));
  assert.deepEqual(rectOf(halves, box(101, 10), 'b'), box(50, 10, 51));
});

test('a nested tree is laid out inside the box it was given, offset and all', () => {
  const tree = column([0.6, 0.4], row([0.25, 0.75], L('a'), L('b')), L('c'));
  const placed = layout(tree, box(1000, 500, 10, 20));
  assert.deepEqual([...placed.keys()], ['a', 'b', 'c']);
  assert.deepEqual(placed.get('a'), box(250, 300, 10, 20));
  assert.deepEqual(placed.get('b'), box(750, 300, 260, 20));
  assert.deepEqual(placed.get('c'), box(1000, 200, 10, 320));
});

test('ids come in tree order: depth first, children in order', () => {
  const tree = row([0.5, 0.5], column([0.5, 0.5], L('a'), L('b')), column([0.5, 0.5], L('c'), L('d')));
  assert.deepEqual(ids(tree), ['a', 'b', 'c', 'd']);
  assert.deepEqual(ids(null), []);
});

/* ------------------------------------------------------------------ *
 * normalise
 * ------------------------------------------------------------------ */

test('normalising flattens a split of the same direction, multiplying the ratios', () => {
  const nested = row([0.5, 0.5], L('a'), row([0.5, 0.5], L('b'), L('c')));
  const flat = normalise(nested);
  assert.deepEqual(skeleton(flat), { dir: 'row', children: ['a', 'b', 'c'] });
  assertRatios(flat, [[0.5, 0.25, 0.25]]);
});

test('normalising collapses a split of one child and drops a split of none', () => {
  assert.deepEqual(normalise(row([1], L('a'))), L('a'));
  assert.equal(normalise(row([])), null);
  // A collapsed child may then flatten into its grandparent.
  const tree = row([0.5, 0.5], L('a'), column([1], row([0.5, 0.5], L('b'), L('c'))));
  assertRatios(normalise(tree), [[0.5, 0.25, 0.25]]);
});

test('normalising rescales ratios that do not sum to one', () => {
  assertRatios(normalise(row([2, 6], L('a'), L('b'))), [[0.25, 0.75]]);
});

/* ------------------------------------------------------------------ *
 * evenGrid
 * ------------------------------------------------------------------ */

const names = (count: number): string[] => Array.from({ length: count }, (_, index) => `t${index + 1}`);

test('the even grid on a 1080p screen, for one to twelve terminals', () => {
  const expected: Record<number, number[]> = {
    1: [1],
    2: [2],
    3: [2, 1],
    4: [2, 2],
    5: [3, 2],
    6: [3, 3],
    7: [3, 3, 1],
    8: [3, 3, 2],
    9: [3, 3, 3],
    10: [4, 4, 2],
    11: [4, 4, 3],
    12: [4, 4, 4],
  };
  for (let count = 1; count <= 12; count += 1) {
    const tree = evenGrid(names(count), HD, FLOOR);
    assert.deepEqual(shape(tree), expected[count], `${count} terminals`);
    assert.deepEqual(ids(tree), names(count), `${count} terminals are filled row by row`);
    assertInvariants(tree, `${count} terminals`);
    assertTiles(tree, HD, `${count} terminals`);
  }
});

test('the even grid on a portrait screen, for one to twelve terminals', () => {
  const expected: Record<number, number[]> = {
    1: [1],
    2: [1, 1],
    3: [1, 1, 1],
    4: [1, 1, 1, 1],
    5: [1, 1, 1, 1, 1],
    6: [2, 2, 2],
    7: [2, 2, 2, 1],
    8: [2, 2, 2, 2],
    9: [2, 2, 2, 2, 1],
    10: [2, 2, 2, 2, 2],
    11: [2, 2, 2, 2, 2, 1],
    12: [2, 2, 2, 2, 2, 2],
  };
  for (let count = 1; count <= 12; count += 1) {
    const tree = evenGrid(names(count), TALL, FLOOR);
    assert.deepEqual(shape(tree), expected[count], `${count} terminals`);
    assertTiles(tree, TALL, `${count} terminals`);
  }
});

test('the even grid keeps every terminal as far above the floor as it can', () => {
  // Four on 1080p: 2 × 2 cells are 960 × 540, 1.32 times the floor at worst;
  // a row of four would be 480 wide, 0.75 of it.
  assert.ok(fits(evenGrid(names(4), HD, FLOOR), HD, FLOOR));
  // Nine cannot fit at 8 × 17 cells (each would be 640 × 360) — the page scales.
  assert.equal(fits(evenGrid(names(9), HD, FLOOR), HD, FLOOR), false);
});

test('a tie goes to fewer rows, then to fewer columns', () => {
  // Two terminals in exactly twice the floor: side by side and stacked both
  // leave each one exactly at the floor on its worse axis.
  assert.deepEqual(shape(evenGrid(['a', 'b'], box(1280, 816), FLOOR)), [2]);
  // Five where height decides: 3 + 2 and 4 + 1 score the same, and three
  // columns make the wider cells.
  assert.deepEqual(shape(evenGrid(names(5), box(2560, 816), FLOOR)), [3, 2]);
});

test('the last row has no hole: its terminals share the full width', () => {
  const tree = evenGrid(names(3), HD, FLOOR);
  assert.deepEqual(rectOf(tree, HD, 't3'), box(1920, 540, 0, 540));
  const seven = evenGrid(names(7), HD, FLOOR);
  assert.equal(rectOf(seven, HD, 't7').w, 1920);
});

test('an even grid of nothing is nothing, of one is a leaf, and duplicates keep their place', () => {
  assert.equal(evenGrid([], HD, FLOOR), null);
  assert.deepEqual(evenGrid(['a'], HD, FLOOR), L('a'));
  assert.deepEqual(ids(evenGrid(['a', 'b', 'a', 'c'], HD, FLOOR)), ['a', 'b', 'c']);
});

/* ------------------------------------------------------------------ *
 * splitLargest
 * ------------------------------------------------------------------ */

test('splitting a lone terminal goes along its longer side', () => {
  assert.deepEqual(splitLargest(L('a'), 'b', box(1000, 500)), row([0.5, 0.5], L('a'), L('b')));
  assert.deepEqual(splitLargest(L('a'), 'b', box(500, 1000)), column([0.5, 0.5], L('a'), L('b')));
  // A square is split side by side: `w >= h` is a row.
  assert.deepEqual(splitLargest(L('a'), 'b', box(800, 800)), row([0.5, 0.5], L('a'), L('b')));
});

test('the largest terminal is split, flattened into a parent of its direction', () => {
  const tree = row([0.7, 0.3], L('a'), L('b'));
  const grown = splitLargest(tree, 'n', box(1000, 500));
  assert.deepEqual(skeleton(grown), { dir: 'row', children: ['a', 'n', 'b'] });
  assertRatios(grown, [[0.35, 0.35, 0.3]]);
  // Nothing else changed size.
  assert.deepEqual(rectOf(grown, box(1000, 500), 'b'), rectOf(tree, box(1000, 500), 'b'));
});

test('on a tie the first terminal in tree order is the one split', () => {
  const tree = row([0.5, 0.5], L('a'), L('b'));
  const grown = splitLargest(tree, 'n', box(1000, 1000));
  // `a` is 500 × 1000, taller than wide, so it is split into a column.
  assert.deepEqual(skeleton(grown), {
    dir: 'row',
    children: [{ dir: 'column', children: ['a', 'n'] }, 'b'],
  });
  assertRatios(grown, [[0.5, 0.5], [0.5, 0.5]]);
});

test('splitting into an empty tree makes a leaf, and a known id changes nothing', () => {
  assert.deepEqual(splitLargest(null, 'a', HD), L('a'));
  const tree = row([0.5, 0.5], L('a'), L('b'));
  assert.equal(splitLargest(tree, 'b', HD), tree);
});

/* ------------------------------------------------------------------ *
 * removeLeaf
 * ------------------------------------------------------------------ */

test("a closed terminal's space goes to the one before it, or after it when it was first", () => {
  const tree = row([0.2, 0.3, 0.5], L('a'), L('b'), L('c'));
  const withoutB = removeLeaf(tree, 'b');
  assert.deepEqual(skeleton(withoutB), { dir: 'row', children: ['a', 'c'] });
  assertRatios(withoutB, [[0.5, 0.5]]);
  assertRatios(removeLeaf(tree, 'c'), [[0.2, 0.8]]);
  const withoutA = removeLeaf(tree, 'a');
  assert.deepEqual(skeleton(withoutA), { dir: 'row', children: ['b', 'c'] });
  assertRatios(withoutA, [[0.5, 0.5]]);
});

test('a parent left with one child collapses, and may flatten into its own parent', () => {
  const pair = row([0.5, 0.5], L('a'), column([0.5, 0.5], L('b'), L('c')));
  assert.deepEqual(removeLeaf(pair, 'c'), row([0.5, 0.5], L('a'), L('b')));

  const deep = row([0.5, 0.5], L('a'), column([0.5, 0.5], L('b'), row([0.5, 0.5], L('c'), L('d'))));
  const flattened = removeLeaf(deep, 'b');
  assert.deepEqual(skeleton(flattened), { dir: 'row', children: ['a', 'c', 'd'] });
  assertRatios(flattened, [[0.5, 0.25, 0.25]]);
});

test('removing the last terminal leaves nothing, and an unknown one changes nothing', () => {
  assert.equal(removeLeaf(L('a'), 'a'), null);
  const tree = row([0.5, 0.5], L('a'), L('b'));
  assert.equal(removeLeaf(tree, 'zz'), tree);
  assert.equal(removeLeaf(null, 'a'), null);
});

/* ------------------------------------------------------------------ *
 * swap
 * ------------------------------------------------------------------ */

test('a swap exchanges two ids and moves no ratio', () => {
  const tree = row([0.2, 0.8], L('a'), column([0.3, 0.7], L('b'), L('c')));
  assert.deepEqual(swap(tree, 'a', 'c'), row([0.2, 0.8], L('c'), column([0.3, 0.7], L('b'), L('a'))));
  assert.deepEqual(swap(swap(tree, 'a', 'c'), 'a', 'c'), tree);
});

test('a swap with an unknown id, or with itself, changes nothing', () => {
  const tree = row([0.5, 0.5], L('a'), L('b'));
  assert.equal(swap(tree, 'a', 'zz'), tree);
  assert.equal(swap(tree, 'a', 'a'), tree);
  assert.equal(swap(null, 'a', 'b'), null);
});

/* ------------------------------------------------------------------ *
 * resizeEdge and resizeCorner
 * ------------------------------------------------------------------ */

const NO_FLOOR: Size = { w: 100, h: 100 };

test('the shared border moves from either side', () => {
  const tree = row([0.5, 0.5], L('a'), L('b'));
  const fromA = resizeEdge(tree, box(1000, 500), 'a', 'right', 100, NO_FLOOR);
  assert.equal(fromA.applied, 100);
  assertRatios(fromA.tree, [[0.6, 0.4]]);
  const fromB = resizeEdge(tree, box(1000, 500), 'b', 'left', 100, NO_FLOOR);
  assert.equal(fromB.applied, 100);
  assertRatios(fromB.tree, [[0.6, 0.4]]);
  assert.equal(rectOf(fromB.tree, box(1000, 500), 'a').w, 600);
});

test('a screen edge, or an axis with no split, does not move', () => {
  const tree = row([0.5, 0.5], L('a'), L('b'));
  for (const [id, edge] of [
    ['a', 'left'],
    ['b', 'right'],
    ['a', 'top'],
    ['b', 'bottom'],
  ] as const) {
    const moved = resizeEdge(tree, box(1000, 500), id, edge, 50, NO_FLOOR);
    assert.equal(moved.applied, 0, `${id} ${edge}`);
    assert.equal(moved.tree, tree, `${id} ${edge}`);
  }
});

test('the border is the nearest ancestor that has a neighbour on that side', () => {
  // b is the last in its row, so its right edge is the column's border with d.
  const tree = row([0.6, 0.4], column([0.5, 0.5], row([0.5, 0.5], L('a'), L('b')), L('c')), L('d'));
  const fromB = resizeEdge(tree, box(1000, 1000), 'b', 'right', 100, NO_FLOOR);
  assert.equal(fromB.applied, 100);
  assertRatios(fromB.tree, [[0.7, 0.3], [0.5, 0.5], [0.5, 0.5]]);
  // a's right edge is the a|b border inside the inner row.
  const fromA = resizeEdge(tree, box(1000, 1000), 'a', 'right', 60, NO_FLOOR);
  assert.equal(fromA.applied, 60);
  assertRatios(fromA.tree, [[0.6, 0.4], [0.5, 0.5], [0.6, 0.4]]);
});

test('only the two ratios beside the border change; every other stays as it was', () => {
  const tree = row([0.25, 0.25, 0.5], L('a'), L('b'), L('c'));
  const moved = resizeEdge(tree, box(1000, 400), 'a', 'right', 50, NO_FLOOR);
  const ratios = ratiosOf(moved.tree)[0] ?? [];
  assertClose(ratios[0] ?? NaN, 0.3);
  assertClose(ratios[1] ?? NaN, 0.2);
  assert.equal(ratios[2], 0.5, 'c is bit for bit what it was');
});

test('a drag stops where the neighbour reaches the floor', () => {
  const tree = row([0.5, 0.5], L('a'), L('b'));
  const moved = resizeEdge(tree, box(1000, 500), 'a', 'right', 1000, NO_FLOOR);
  assert.equal(moved.applied, 400);
  assert.equal(rectOf(moved.tree, box(1000, 500), 'b').w, 100);
  const back = resizeEdge(tree, box(1000, 500), 'a', 'right', -1000, NO_FLOOR);
  assert.equal(back.applied, -400);
  assert.equal(rectOf(back.tree, box(1000, 500), 'a').w, 100);
});

test('a branch shrinks in proportion, so its floor is set by its smallest share', () => {
  // The column holds a 600 + 200 row. Summing the two floors would let it shrink
  // to 200 + 100 = 300 wide and leave b at 75; the ratios inside do not move, so
  // the column can only shrink until b — a quarter of it — is at the floor.
  const tree = row([0.8, 0.2], column([0.5, 0.5], row([0.75, 0.25], L('a'), L('b')), L('c')), L('d'));
  const area = box(1000, 600);
  const moved = resizeEdge(tree, area, 'd', 'left', -700, NO_FLOOR);
  assert.equal(moved.applied, -400);
  assert.equal(rectOf(moved.tree, area, 'b').w, 100);
  assert.equal(rectOf(moved.tree, area, 'a').w, 300);
});

test('rounding cannot leave a terminal a pixel short: the drag stops a pixel early instead', () => {
  // b holds 0.3 of the column, so the column may shrink to 100 / 0.3 = 333.3 px.
  // Rounded, the column is 333 and b's two borders round against it: 99 px.
  // The result is checked in pixels and backed off until b keeps its 100.
  const tree = row(
    [0.5, 0.5],
    column([0.5, 0.5], row([0.35, 0.3, 0.35], L('x'), L('b'), L('y')), L('c')),
    L('d'),
  );
  const area = box(1000, 600);
  const moved = resizeEdge(tree, area, 'd', 'left', -1000, NO_FLOOR);
  assertClose(moved.applied, -500 + 1000 / 3 + 1, 'applied', 1e-9);
  assert.equal(rectOf(moved.tree, area, 'b').w, 100);
  assert.equal(rectOf(moved.tree, area, 'c').w, 334);
});

test('a terminal already under the floor is never made smaller', () => {
  const floor: Size = { w: 600, h: 100 };
  const even = row([0.5, 0.5], L('a'), L('b'));
  // Both are 500 wide, under a 600 floor: neither may give anything up.
  assert.equal(resizeEdge(even, box(1000, 500), 'a', 'right', 100, floor).applied, 0);
  assert.equal(resizeEdge(even, box(1000, 500), 'a', 'right', -100, floor).applied, 0);

  const uneven = row([0.7, 0.3], L('a'), L('b'));
  // b is 300 and cannot shrink; a is 700 and can, down to the floor.
  const floorB: Size = { w: 400, h: 100 };
  assert.equal(resizeEdge(uneven, box(1000, 500), 'a', 'right', 50, floorB).applied, 0);
  assert.equal(resizeEdge(uneven, box(1000, 500), 'a', 'right', -500, floorB).applied, -300);
});

test('nothing to drag: a zero, a NaN, an unknown id or an empty tree', () => {
  const tree = row([0.5, 0.5], L('a'), L('b'));
  for (const delta of [0, Number.NaN, Number.POSITIVE_INFINITY]) {
    const moved = resizeEdge(tree, box(1000, 500), 'a', 'right', delta, NO_FLOOR);
    assert.equal(moved.applied, 0);
    assert.equal(moved.tree, tree);
  }
  assert.equal(resizeEdge(tree, box(1000, 500), 'zz', 'right', 10, NO_FLOOR).tree, tree);
  assert.deepEqual(resizeEdge(null, box(1000, 500), 'a', 'right', 10, NO_FLOOR), { tree: null, applied: 0 });
});

test('a drag and its undo bring the ratios back', () => {
  const tree = row([1 / 3, 1 / 3, 1 / 3], L('a'), L('b'), L('c'));
  const there = resizeEdge(tree, box(1001, 500), 'b', 'right', 77, NO_FLOOR);
  const back = resizeEdge(there.tree, box(1001, 500), 'b', 'right', -77, NO_FLOOR);
  assert.equal(back.applied, -77);
  assertRatios(back.tree, [[1 / 3, 1 / 3, 1 / 3]], 1e-12);
  assert.deepEqual(layout(back.tree, box(1001, 500)), layout(tree, box(1001, 500)));
});

test('a corner moves the horizontal border, then the vertical one', () => {
  const grid = column([0.5, 0.5], row([0.5, 0.5], L('a'), L('b')), row([0.5, 0.5], L('c'), L('d')));
  const area = box(1000, 1000);
  const moved = resizeCorner(grid, area, 'a', 'bottom-right', 100, 50, NO_FLOOR);
  assert.deepEqual(moved.applied, { dx: 100, dy: 50 });
  assertRatios(moved.tree, [[0.55, 0.45], [0.6, 0.4], [0.5, 0.5]]);
  assert.deepEqual(rectOf(moved.tree, area, 'a'), box(600, 550));

  const clamped = resizeCorner(grid, area, 'd', 'top-left', -450, -1000, NO_FLOOR);
  assert.deepEqual(clamped.applied, { dx: -400, dy: -400 });
  const atScreenEdge = resizeCorner(grid, area, 'a', 'top-left', 10, 10, NO_FLOOR);
  assert.deepEqual(atScreenEdge.applied, { dx: 0, dy: 0 });
  assert.equal(atScreenEdge.tree, grid);
});

/* ------------------------------------------------------------------ *
 * fits
 * ------------------------------------------------------------------ */

test('fits is every terminal at or above the floor, on both axes', () => {
  const pair = row([0.5, 0.5], L('a'), L('b'));
  assert.equal(fits(pair, box(1280, 408), FLOOR), true);
  assert.equal(fits(pair, box(1279, 408), FLOOR), false);
  assert.equal(fits(pair, box(1280, 407), FLOOR), false);
  assert.equal(fits(null, box(0, 0), FLOOR), true);
});

/* ------------------------------------------------------------------ *
 * A tab's grid
 * ------------------------------------------------------------------ */

function automaticTab(count: number): PaneTab {
  let tab = EMPTY_PANE_TAB;
  for (const id of names(count)) tab = addPane(tab, id, HD, FLOOR);
  return tab;
}

test('an automatic tab re-tiles as an even grid on every open and close', () => {
  const four = automaticTab(4);
  assert.equal(four.manual, false);
  assert.deepEqual(four.tree, evenGrid(names(4), HD, FLOOR));
  const three = closePane(four, 't2', HD, FLOOR);
  assert.deepEqual(three, { tree: evenGrid(['t1', 't3', 't4'], HD, FLOOR), manual: false });
});

test('a manual tab splits the largest on open and gives the space away on close', () => {
  const started = resizePane(automaticTab(2), HD, 't1', 'right', 200, FLOOR);
  assert.equal(started.applied, 200);
  assert.equal(started.tab.manual, true);

  const opened = addPane(started.tab, 'n', HD, FLOOR);
  assert.equal(opened.manual, true);
  assert.deepEqual(opened.tree, splitLargest(started.tab.tree, 'n', HD));
  // t2 kept the size the hand gave it.
  assert.deepEqual(rectOf(opened.tree, HD, 't2'), rectOf(started.tab.tree, HD, 't2'));

  const closed = closePane(opened, 'n', HD, FLOOR);
  assert.deepEqual(closed, { tree: removeLeaf(opened.tree, 'n'), manual: true });
});

test('a manual tab stays manual when its last terminal closes', () => {
  const manual: PaneTab = { tree: L('a'), manual: true };
  assert.deepEqual(closePane(manual, 'a', HD, FLOOR), { tree: null, manual: true });
});

test('opening a known id or closing an unknown one changes nothing', () => {
  const tab = automaticTab(2);
  assert.equal(addPane(tab, 't1', HD, FLOOR), tab);
  assert.equal(closePane(tab, 'zz', HD, FLOOR), tab);
});

test('a resize that moved nothing does not make the tab manual', () => {
  const tab = automaticTab(2);
  const screenEdge = resizePane(tab, HD, 't1', 'left', 100, FLOOR);
  assert.equal(screenEdge.tab, tab);
  const corner = resizePaneCorner(tab, HD, 't1', 'top-left', 100, 100, FLOOR);
  assert.equal(corner.tab, tab);
  const moved = resizePaneCorner(tab, HD, 't1', 'bottom-right', 100, 100, FLOOR);
  assert.deepEqual(moved.applied, { dx: 100, dy: 0 });
  assert.equal(moved.tab.manual, true);
});

test('a swap keeps the mode, and an automatic tab keeps the swapped order when it re-tiles', () => {
  const swapped = swapPanes(automaticTab(3), 't1', 't3');
  assert.equal(swapped.manual, false);
  assert.deepEqual(ids(swapped.tree), ['t3', 't2', 't1']);
  assert.deepEqual(ids(addPane(swapped, 't4', HD, FLOOR).tree), ['t3', 't2', 't1', 't4']);
  assert.equal(swapPanes({ tree: L('a'), manual: true }, 'a', 'b').manual, true);
});

test('even out returns a tab to automatic, in its current order', () => {
  const manual = resizePane(automaticTab(3), HD, 't1', 'right', 100, FLOOR).tab;
  const swapped = swapPanes(manual, 't1', 't2');
  assert.deepEqual(evenOut(swapped, HD, FLOOR), {
    tree: evenGrid(['t2', 't1', 't3'], HD, FLOOR),
    manual: false,
  });
});

/* ------------------------------------------------------------------ *
 * The stored form
 * ------------------------------------------------------------------ */

const roundTrip = (tab: PaneTab): PaneTab =>
  readPaneTab(JSON.parse(JSON.stringify(toStored(tab))) as unknown);

test('a stored tab reads back as itself', () => {
  const tab: PaneTab = {
    tree: row([0.3, 0.7], L('a'), column([0.25, 0.75], L('b'), L('c'))),
    manual: true,
  };
  assert.deepEqual(toStored(tab), { v: 1, ...tab });
  assert.deepEqual(roundTrip(tab), tab);
  assert.deepEqual(roundTrip(EMPTY_PANE_TAB), EMPTY_PANE_TAB);
  assert.deepEqual(roundTrip({ tree: null, manual: true }), { tree: null, manual: true });
});

test('anything that is not an object is an empty, automatic tab', () => {
  for (const value of [undefined, null, 0, 'tree', true, [], [{ tree: L('a') }]]) {
    assert.deepEqual(readPaneTab(value), EMPTY_PANE_TAB, JSON.stringify(value));
  }
  assert.deepEqual(readPaneTab({}), EMPTY_PANE_TAB);
  // `manual` is true only when it says true.
  assert.equal(readPaneTab({ manual: 'true', tree: L('a') }).manual, false);
  assert.deepEqual(readPaneTab({ manual: true, tree: 'oops' }), { tree: null, manual: true });
});

test('a malformed node is dropped and its siblings keep their shares', () => {
  const stored = {
    tree: {
      kind: 'split',
      dir: 'row',
      ratios: [0.2, 0.3, 0.5],
      children: [L('a'), { kind: 'leaf' }, L('c')],
    },
  };
  const read = readPaneTab(stored);
  assert.deepEqual(skeleton(read.tree), { dir: 'row', children: ['a', 'c'] });
  assertRatios(read.tree, [[0.2 / 0.7, 0.5 / 0.7]]);

  for (const bad of [
    { kind: 'leaf', id: '' },
    { kind: 'leaf', id: 7 },
    { kind: 'pane', id: 'a' },
    { kind: 'split', dir: 'diagonal', children: [L('a'), L('b')] },
    { kind: 'split', dir: 'row', children: 'a,b' },
    { kind: 'split', dir: 'row', children: [] },
  ]) {
    assert.equal(readPaneTab({ tree: bad }).tree, null, JSON.stringify(bad));
  }
});

test('ratios that are not one positive finite number per child become equal shares', () => {
  const children = [L('a'), L('b')];
  for (const ratios of [[0.5, 0], [0.5, -0.5], [Number.NaN, 0.5], [Number.POSITIVE_INFINITY, 1], ['0.5', 0.5], [1], undefined, 'even']) {
    const read = readPaneTab({ tree: { kind: 'split', dir: 'column', children, ratios } });
    assertRatios(read.tree, [[0.5, 0.5]]);
  }
  // Positive ratios that merely do not sum to one are kept and rescaled.
  assertRatios(readPaneTab({ tree: { kind: 'split', dir: 'row', children, ratios: [2, 6] } }).tree, [[0.25, 0.75]]);
});

test('a duplicate id keeps its first place', () => {
  const read = readPaneTab({
    tree: { kind: 'split', dir: 'row', ratios: [0.5, 0.5], children: [L('a'), column([0.5, 0.5], L('a'), L('b'))] },
  });
  assert.deepEqual(read.tree, row([0.5, 0.5], L('a'), L('b')));
});

test('a hand-written tree is normalised as it is read', () => {
  const read = readPaneTab({
    manual: true,
    tree: row([1, 1], L('a'), row([1, 1], L('b'), column([1], L('c')))),
  });
  assert.deepEqual(skeleton(read.tree), { dir: 'row', children: ['a', 'b', 'c'] });
  assertRatios(read.tree, [[0.5, 0.25, 0.25]]);
});

test('nesting past sixty-four levels is dropped rather than followed', () => {
  let deep: unknown = L('bottom');
  for (let level = 0; level < 10_000; level += 1) {
    deep = { kind: 'split', dir: level % 2 === 0 ? 'row' : 'column', children: [deep, L(`x${level}`)] };
  }
  const read = readPaneTab({ tree: deep });
  assertInvariants(read.tree, 'deep');
  assert.ok(!ids(read.tree).includes('bottom'));
});

/* ------------------------------------------------------------------ *
 * Properties, over random sequences of gestures
 * ------------------------------------------------------------------ */

/** mulberry32: small, fast, and the same sequence on every machine. */
function generator(seed: number): () => number {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

interface Random {
  next(): number;
  int(lo: number, hi: number): number;
  pick<T>(list: readonly T[]): T;
  chance(p: number): boolean;
}

function random(seed: number): Random {
  const next = generator(seed);
  return {
    next,
    int: (lo, hi) => lo + Math.floor(next() * (hi - lo + 1)),
    pick: <T>(list: readonly T[]): T => {
      // By index, not by value: the garbage lists hold `undefined` on purpose.
      if (list.length === 0) throw new Error('picked from an empty list');
      return list[Math.floor(next() * list.length)] as T;
    },
    chance: (p) => next() < p,
  };
}

const EDGES: readonly Edge[] = ['left', 'right', 'top', 'bottom'];
const CORNERS: readonly Corner[] = ['top-left', 'top-right', 'bottom-left', 'bottom-right'];

function randomBox(rand: Random): Rect {
  const x = rand.int(-200, 200);
  const y = rand.int(-200, 200);
  // Mostly screens; sometimes a sliver, where rounding has the most to say.
  if (rand.chance(0.1)) return box(rand.int(0, 60), rand.int(0, 60), x, y);
  return box(rand.int(300, 3840), rand.int(200, 2160), x, y);
}

function randomFloor(rand: Random): Size {
  const kind = rand.int(0, 3);
  if (kind === 0) return { w: 80 * rand.int(6, 10), h: 24 * rand.int(12, 20) };
  if (kind === 1) return { w: rand.int(10, 200), h: rand.int(10, 150) };
  if (kind === 2) return { w: 0, h: 0 };
  return { w: rand.int(100, 700), h: rand.int(50, 450) };
}

function randomDelta(rand: Random): number {
  const kind = rand.int(0, 3);
  if (kind === 0) return rand.int(-30, 30);
  if (kind === 1) return rand.int(-400, 400);
  if (kind === 2) return rand.int(-5000, 5000);
  return Math.round((rand.next() * 200 - 100) * 1000) / 1000;
}

interface Stats {
  resizes: number;
  moved: number;
  clamped: number;
  /** Resizes that started from a fitting tree and moved a border: what (3) is about. */
  fittingMoved: number;
  undone: number;
  garbage: number;
}

const along = (rect: Rect, dir: Dir): number => (dir === 'row' ? rect.w : rect.h);

/**
 * The clamp, checked from the outside: on the axis that moved no terminal ends
 * under `min(floor, its size before)`, and on the other axis nothing moved.
 */
function assertClamp(
  before: PaneNode | null,
  after: PaneNode | null,
  area: Rect,
  floor: Size,
  axes: readonly Dir[],
  where: string,
): void {
  const was = layout(before, area);
  const now = layout(after, area);
  for (const [id, rect] of now) {
    const old = was.get(id);
    assert.ok(old !== undefined, `${where}: ${id} appeared from nowhere`);
    for (const dir of ['row', 'column'] as const) {
      const floorAlong = dir === 'row' ? floor.w : floor.h;
      if (axes.includes(dir)) {
        assert.ok(
          along(rect, dir) >= Math.min(floorAlong, along(old, dir)),
          `${where}: ${id} went from ${along(old, dir)} to ${along(rect, dir)} against a floor of ${floorAlong}`,
        );
      } else {
        assert.equal(along(rect, dir), along(old, dir), `${where}: ${id} changed on the axis nobody dragged`);
      }
    }
  }
}

function changedRatios(before: PaneNode | null, after: PaneNode | null): number {
  const a = ratiosOf(before).flat();
  const b = ratiosOf(after).flat();
  return a.filter((ratio, index) => ratio !== b[index]).length;
}

function checkStep(tab: PaneTab, area: Rect, where: string, rand: Random): void {
  assert.equal(typeof tab.manual, 'boolean', `${where}: manual is not a boolean`);
  // (2) the invariants, and (1) the tiling.
  assertInvariants(tab.tree, where);
  assertTiles(tab.tree, area, where);
  // (4) a swap twice is nothing.
  const present = ids(tab.tree);
  if (present.length >= 2) {
    const a = rand.pick(present);
    const b = rand.pick(present);
    assert.deepEqual(swap(swap(tab.tree, a, b), a, b), tab.tree, `${where}: swapping ${a} and ${b} twice`);
  }
  // (6) the stored form reads back as the tab.
  assert.deepEqual(roundTrip(tab), tab, `${where}: the stored form did not round-trip`);
}

function resizeStep(tab: PaneTab, area: Rect, floor: Size, rand: Random, stats: Stats, where: string): PaneTab {
  const present = ids(tab.tree);
  const id = rand.chance(0.05) ? 'nobody' : rand.pick(present);
  const edge = rand.pick(EDGES);
  const delta = randomDelta(rand);
  const fitted = fits(tab.tree, area, floor);
  const { tab: next, applied } = resizePane(tab, area, id, edge, delta, floor);
  stats.resizes += 1;

  assert.ok(Math.abs(applied) <= Math.abs(delta), `${where}: applied ${applied} of ${delta}`);
  assert.ok(applied === 0 || Math.sign(applied) === Math.sign(delta), `${where}: applied against the drag`);
  assert.equal(next.manual, applied !== 0 ? true : tab.manual, `${where}: the mode after a resize`);
  assert.deepEqual(skeleton(next.tree), skeleton(tab.tree), `${where}: a resize changed the structure`);
  assert.ok(changedRatios(tab.tree, next.tree) <= 2, `${where}: more than two ratios changed`);
  const dir: Dir = edge === 'left' || edge === 'right' ? 'row' : 'column';
  assertClamp(tab.tree, next.tree, area, floor, [dir], where);
  // (3) a tree that fitted still fits.
  if (fitted) {
    if (applied !== 0) stats.fittingMoved += 1;
    assert.ok(fits(next.tree, area, floor), `${where}: a resize broke a fitting tree`);
  }
  if (applied !== 0) stats.moved += 1;
  if (applied !== delta) stats.clamped += 1;

  // (5) an unclamped drag and its unclamped undo bring every ratio back.
  if (applied !== 0 && applied === delta) {
    const back = resizeEdge(next.tree, area, id, edge, -delta, floor);
    if (back.applied === -delta) {
      stats.undone += 1;
      assert.deepEqual(skeleton(back.tree), skeleton(tab.tree), `${where}: the undo changed the structure`);
      const want = ratiosOf(tab.tree).flat();
      ratiosOf(back.tree)
        .flat()
        .forEach((ratio, index) =>
          assertClose(ratio, want[index] ?? NaN, `${where}: ratio ${index} after the undo`, 1e-9),
        );
    }
  }
  return next;
}

function cornerStep(tab: PaneTab, area: Rect, floor: Size, rand: Random, where: string): PaneTab {
  const id = rand.pick(ids(tab.tree));
  const corner = rand.pick(CORNERS);
  const fitted = fits(tab.tree, area, floor);
  const { tab: next } = resizePaneCorner(tab, area, id, corner, randomDelta(rand), randomDelta(rand), floor);
  assert.deepEqual(skeleton(next.tree), skeleton(tab.tree), `${where}: a corner changed the structure`);
  assertClamp(tab.tree, next.tree, area, floor, ['row', 'column'], where);
  if (fitted) assert.ok(fits(next.tree, area, floor), `${where}: a corner broke a fitting tree`);
  return next;
}

/** Break a stored tab the ways a hand, a crash or a bad merge would. */
function vandalise(tab: PaneTab, rand: Random): unknown {
  const text = JSON.stringify(toStored(tab));
  if (rand.chance(0.3)) {
    const cut = text.slice(0, rand.int(0, text.length));
    try {
      return JSON.parse(cut) as unknown;
    } catch {
      return cut;
    }
  }
  const stored = JSON.parse(text) as Record<string, unknown>;
  const nodes: Record<string, unknown>[] = [stored];
  const collect = (value: unknown): void => {
    if (typeof value !== 'object' || value === null) return;
    if (!Array.isArray(value)) nodes.push(value as Record<string, unknown>);
    for (const child of Object.values(value)) collect(child);
  };
  collect(stored['tree']);
  const target = rand.pick(nodes);
  const key = rand.pick(['kind', 'id', 'dir', 'children', 'ratios', 'tree', 'manual']);
  const what = rand.int(0, 3);
  if (what === 0) delete target[key];
  else if (what === 1) target[key] = garbage(rand, 0);
  else if (what === 2 && Array.isArray(target['children'])) {
    target['children'] = (target['children'] as unknown[]).slice(0, rand.int(0, 2));
  } else if (Array.isArray(target['ratios'])) {
    const ratios = target['ratios'] as unknown[];
    ratios[rand.int(0, ratios.length)] = garbage(rand, 3);
  }
  return stored;
}

/** A random value, JSON or not, shaped enough like a tree to get past the first checks. */
function garbage(rand: Random, depth: number): unknown {
  const kind = depth > 4 ? rand.int(0, 4) : rand.int(0, 10);
  switch (kind) {
    case 0:
      return null;
    case 1:
      return rand.pick([undefined, true, false]);
    case 2:
      return rand.pick([0, -1, 0.5, 1, 2, 1e308, -1e-308, Number.NaN, Number.POSITIVE_INFINITY, rand.next()]);
    case 3:
      return rand.pick(['leaf', 'split', 'row', 'column', '', 'a', 'b', '__proto__', 'x'.repeat(rand.int(0, 50))]);
    case 4:
      return rand.pick([{}, [], [[]], { kind: 'leaf' }]);
    case 5:
      return Array.from({ length: rand.int(0, 4) }, () => garbage(rand, depth + 1));
    case 6: {
      const record: Record<string, unknown> = {};
      for (let count = rand.int(0, 5); count > 0; count -= 1) {
        record[rand.pick(['kind', 'id', 'dir', 'children', 'ratios', 'tree', 'manual', 'v'])] = garbage(rand, depth + 1);
      }
      return record;
    }
    case 7:
      return { kind: 'leaf', id: rand.pick(['a', 'b', 'c', '', 7, null]) };
    case 8:
      return {
        kind: 'split',
        dir: rand.pick(['row', 'column', 'diagonal', 1]),
        children: Array.from({ length: rand.int(0, 4) }, () => garbage(rand, depth + 1)),
        ratios: rand.chance(0.5)
          ? Array.from({ length: rand.int(0, 4) }, () => rand.pick([0.5, 0.25, 0, -1, Number.NaN, '1', 3]))
          : garbage(rand, depth + 1),
      };
    case 9:
      return { tree: garbage(rand, depth + 1), manual: garbage(rand, depth + 1) };
    default:
      return { v: 1, manual: rand.chance(0.5), tree: garbage(rand, depth + 1) };
  }
}

const STEPS = 60;
const SEQUENCES = 300;
const ONLY_SEED = process.env['PANES_SEED'];

function withSeed(seed: number, run: () => void): void {
  try {
    run();
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    throw new Error(`failed with seed ${seed} (rerun it alone with PANES_SEED=${seed})\n${message}`, {
      cause: error,
    });
  }
}

function runSequence(seed: number, stats: Stats): void {
  const rand = random(seed);
  let area = randomBox(rand);
  const floor = randomFloor(rand);
  let tab: PaneTab = EMPTY_PANE_TAB;
  let made = 0;
  for (let step = 0; step < STEPS; step += 1) {
    const present = ids(tab.tree);
    const roll = rand.next();
    let retiles = false;
    let where = `step ${step}`;
    if (present.length === 0 || (roll < 0.3 && present.length < 16)) {
      made += 1;
      tab = addPane(tab, `p${made}`, area, floor);
      where += ' (add)';
      retiles = true;
    } else if (roll < 0.45) {
      tab = closePane(tab, rand.pick(present), area, floor);
      where += ' (close)';
      retiles = true;
    } else if (roll < 0.55) {
      tab = swapPanes(tab, rand.pick(present), rand.chance(0.1) ? 'nobody' : rand.pick(present));
      where += ' (swap)';
    } else if (roll < 0.8) {
      where += ' (edge)';
      tab = resizeStep(tab, area, floor, rand, stats, where);
    } else if (roll < 0.9) {
      where += ' (corner)';
      tab = cornerStep(tab, area, floor, rand, where);
    } else if (roll < 0.95) {
      tab = evenOut(tab, area, floor);
      where += ' (even out)';
      retiles = true;
    } else {
      // The window changed size. The tree stays as it was: re-tiling on a new box
      // is the caller's call (`evenOut`), and every property must hold regardless.
      area = randomBox(rand);
      where += ' (window resized)';
    }
    if (retiles && !tab.manual) {
      assert.deepEqual(tab.tree, evenGrid(ids(tab.tree), area, floor), `${where}: an automatic tab is not an even grid`);
    }
    checkStep(tab, area, where, rand);

    // (6) the reader never throws, and what it returns holds the invariants.
    const broken = rand.chance(0.5) ? vandalise(tab, rand) : garbage(rand, 0);
    let read: PaneTab | undefined;
    assert.doesNotThrow(() => {
      read = readPaneTab(broken);
    }, `${where}: the reader threw`);
    assert.ok(read !== undefined && typeof read.manual === 'boolean', `${where}: the reader returned no tab`);
    assertInvariants(read.tree, `${where} (read back)`);
    stats.garbage += 1;
  }
}

test('properties over random sequences of gestures: tiling, invariants, floor, swap, undo, storage', () => {
  const stats: Stats = { resizes: 0, moved: 0, clamped: 0, fittingMoved: 0, undone: 0, garbage: 0 };
  const seeds =
    ONLY_SEED === undefined
      ? Array.from({ length: SEQUENCES }, (_, index) => index + 1)
      : [Number(ONLY_SEED)];
  for (const seed of seeds) withSeed(seed, () => runSequence(seed, stats));
  if (ONLY_SEED !== undefined) return;

  // A property that was never exercised was never checked. These floors are
  // about half of what the 300 seeds reach, and only fail if a change to the
  // generator stops it reaching the cases that matter.
  assert.ok(stats.resizes > 2000, `only ${stats.resizes} resizes`);
  assert.ok(stats.moved > 750, `only ${stats.moved} resizes moved a border`);
  assert.ok(stats.clamped > 1500, `only ${stats.clamped} resizes were clamped`);
  assert.ok(stats.fittingMoved > 600,`only ${stats.fittingMoved} resizes moved a border in a fitting tree`);
  assert.ok(stats.undone > 450, `only ${stats.undone} resizes were undone`);
  assert.ok(stats.garbage > 10_000, `only ${stats.garbage} broken records were read`);
});

test('the reader survives pure garbage', () => {
  for (let seed = 1; seed <= 2000; seed += 1) {
    withSeed(seed, () => {
      const rand = random(seed * 7919);
      const value = garbage(rand, 0);
      const read = readPaneTab(value);
      assert.equal(typeof read.manual, 'boolean');
      assertInvariants(read.tree, 'garbage');
    });
  }
});

/* ------------------------------------------------------------------ *
 * scaleToFit
 * ------------------------------------------------------------------ */

const asRect = (size: { readonly w: number; readonly h: number }): Rect => box(size.w, size.h);

test('twelve terminals on 1080p are drawn at three quarters, and their rows can be resized again', () => {
  const tree = evenGrid(names(12), HD, FLOOR);
  assert.equal(fits(tree, HD, FLOOR), false, 'twelve do not fit 1080p at 8 × 17 px cells');
  const { scale, virtual } = scaleToFit(tree, HD, FLOOR);
  // Four columns need 4 × 640 = 2560 virtual pixels; 1920 / 2560 is the scale.
  assert.equal(scale, 0.75);
  assert.deepEqual(virtual, { w: 2560, h: 1440 });
  assert.ok(fits(tree, asRect(virtual), FLOOR));
  // On the screen every border was frozen; in the virtual box a row border moves.
  assert.equal(resizeEdge(tree, HD, 't1', 'bottom', 50, FLOOR).applied, 0);
  const rows = resizeEdge(tree, asRect(virtual), 't1', 'bottom', 50, FLOOR);
  assert.equal(rows.applied, 50);
  assert.ok(fits(rows.tree, asRect(virtual), FLOOR));
  // The columns decided the scale, so at it they sit exactly on the floor and
  // their borders still cannot move: the least enlargement leaves no room there.
  assert.equal(resizeEdge(tree, asRect(virtual), 't1', 'right', 50, FLOOR).applied, 0);
  assert.equal(resizeEdge(tree, asRect(virtual), 't1', 'right', -50, FLOOR).applied, 0);
});

test('a uniform scale keeps the even grid the same shape', () => {
  for (let count = 1; count <= 12; count += 1) {
    const tree = evenGrid(names(count), HD, FLOOR);
    const { virtual } = scaleToFit(tree, HD, FLOOR);
    assert.deepEqual(shape(evenGrid(names(count), asRect(virtual), FLOOR)), shape(tree), `${count} terminals`);
  }
});

test('a tree that fits is drawn at exactly 1, in the screen box itself', () => {
  assert.deepEqual(scaleToFit(evenGrid(names(4), HD, FLOOR), HD, FLOOR), { scale: 1, virtual: { w: 1920, h: 1080 } });
  assert.deepEqual(scaleToFit(null, HD, FLOOR), { scale: 1, virtual: { w: 1920, h: 1080 } });
  // Nothing is drawn in an empty box, so there is nothing to scale.
  assert.deepEqual(scaleToFit(evenGrid(names(4), HD, FLOOR), { w: 0, h: 1080 }, FLOOR), {
    scale: 1,
    virtual: { w: 0, h: 1080 },
  });
});

/** A tree as the grid page could hold one: re-tiled or split, then dragged about. */
function randomTree(rand: Random): PaneNode | null {
  const list = names(rand.int(0, 16));
  let tree: PaneNode | null = rand.chance(0.4)
    ? evenGrid(list, randomBox(rand), randomFloor(rand))
    : list.reduce<PaneNode | null>((grown, id) => splitLargest(grown, id, randomBox(rand)), null);
  for (let drags = rand.int(0, 6); drags > 0; drags -= 1) {
    const present = ids(tree);
    if (present.length < 2) break;
    tree = resizeEdge(tree, HD, rand.pick(present), rand.pick(EDGES), rand.int(-300, 300), { w: 60, h: 60 }).tree;
  }
  return tree;
}

test('scaleToFit over random trees: one factor, a virtual box that fits, and none smaller that does', () => {
  let scaled = 0;
  for (let seed = 1; seed <= 600; seed += 1) {
    withSeed(seed, () => {
      const rand = random(seed * 104_729);
      const tree = randomTree(rand);
      const area = rand.chance(0.15)
        ? box(rand.int(1, 60), rand.int(1, 60))
        : box(rand.int(200, 3840), rand.int(150, 2160));
      const floor = randomFloor(rand);
      const { scale, virtual } = scaleToFit(tree, area, floor);

      assert.ok(scale > 0 && scale <= 1, `scale ${scale}`);
      assert.ok(Number.isInteger(virtual.w) && Number.isInteger(virtual.h), `virtual ${JSON.stringify(virtual)}`);
      assert.deepEqual(
        virtual,
        { w: Math.ceil(area.w / scale - 1e-7), h: Math.ceil(area.h / scale - 1e-7) },
        'the virtual box is the screen box over the scale, rounded up',
      );
      // Drawn at `scale`, it covers the screen and runs past it by under a pixel.
      for (const [drawn, screen] of [
        [virtual.w * scale, area.w],
        [virtual.h * scale, area.h],
      ] as const) {
        assert.ok(drawn >= screen - 1e-6 && drawn < screen + 1, `drawn ${drawn} on a screen of ${screen}`);
      }
      assert.ok(fits(tree, asRect(virtual), floor), `the tree does not fit ${JSON.stringify(virtual)}`);
      assert.equal(scale === 1, fits(tree, area, floor), 'scale is 1 exactly when the screen is enough');
      if (scale === 1) return;
      scaled += 1;

      // Minimal: one or two pixels less on either axis, at the same aspect, is short.
      const axes: readonly (readonly [number, number])[] = [
        [area.w, virtual.w],
        [area.h, virtual.h],
      ];
      for (const less of [1, 2]) {
        for (const [screen, current] of axes) {
          if (current - less < 1) continue;
          const larger: number = screen / (current - less);
          if (larger > 1) continue;
          const smaller: Size = { w: Math.ceil(area.w / larger - 1e-7), h: Math.ceil(area.h / larger - 1e-7) };
          assert.equal(
            fits(tree, asRect(smaller), floor),
            false,
            `${JSON.stringify(smaller)} also fits, so ${JSON.stringify(virtual)} is not the least enlargement`,
          );
        }
      }
    });
  }
  assert.ok(scaled > 200, `only ${scaled} of the random trees needed scaling`);
});
