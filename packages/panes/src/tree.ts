/**
 * The layout of a grid of terminals: a tree of splits with ratios.
 *
 * N-WP23, and the model `docs/PANES.md` §"Answers" 2 settles on — the one tmux,
 * WezTerm, Windows Terminal and Terminator all use, after react-mosaic's tree. A
 * split lays its children side by side (`row`) or stacked (`column`), each child
 * taking its ratio of the split's length. Every gesture the grid needs falls out
 * of that one structure:
 *
 * - **shared borders.** A border is the boundary between two adjacent children
 *   of one split, so whatever one side gains the other loses and the screen stays
 *   full without anybody keeping it full;
 * - **swap.** Two leaves exchange ids, and no ratio moves;
 * - **corner drag.** Two boundaries, one in a `column` and one in a `row`.
 *
 * Pure and deterministic: no DOM, no Node, no clock, no randomness, and the
 * package's own build compiles it with no ambient types at all so it stays that
 * way. Every function returns a new tree and never mutates the one it was given,
 * which is what lets the page keep the tree from before a drag and throw the
 * dragged one away.
 *
 * **One normal form.** Every function here returns a tree that holds four
 * invariants, and {@link normalise} is what restores them:
 *
 * - no split has fewer than two children — one child *is* that child, and none
 *   is nothing;
 * - no split holds a split of its own direction; it is flattened into its
 *   parent, the ratios multiplied. `row[a, row[b, c]]` and `row[a, b, c]` draw
 *   the same picture, but dragging the a|b border in the first would resize
 *   `c` as well, because `b` and `c` would scale as one child;
 * - ratios are positive and sum to 1;
 * - every id appears once.
 *
 * This file is the model and nothing else. Pixels in, pixels out: the caller
 * converts the 80 × 24 cell floor into pixels, owns the pseudo-terminals, and
 * decides when a tree is stored.
 *
 * **Below the floor, the whole tab is scaled, and it is scaled as one.** When
 * the terminals do not all fit at the floor — twelve on a 1080p screen do not —
 * {@link scaleToFit} gives one factor for both axes and a *virtual* box, the
 * screen box divided by it, in which every terminal is at or above the floor.
 * Everything else here then works in virtual pixels: `layout`, `fits`,
 * `resizeEdge`, `resizeCorner` and the tab helpers all take the virtual box in
 * place of the screen's, the page draws the result scaled by `scale`, and it
 * divides a pointer's movement by `scale` before handing it in. The floor rule
 * holds in virtual space, so a tab that was frozen — every terminal under the
 * floor, none allowed to shrink — can be resized again. Not every border,
 * though: the scale is the least enlargement, so the terminals that decided it
 * sit exactly on the floor along that axis, and the borders between them stay
 * put; the borders along the other axis move. The automatic
 * grid comes out the same shape in either box: a uniform scale keeps the
 * aspect ratio, and `evenGrid` judges shape by aspect alone. Keep one scale for
 * the length of a gesture and work it out again when the gesture ends; a scale
 * that followed the pointer would zoom the grid under it.
 */

/** `row`: children side by side, left to right. `column`: stacked, top to bottom. */
export type Dir = 'row' | 'column';

/** One terminal. The id is the caller's; the tree only keeps it unique. */
export interface Leaf {
  readonly kind: 'leaf';
  readonly id: string;
}

/**
 * Two or more children sharing one rectangle along one axis.
 *
 * `ratios` is parallel to `children`: positive, summing to 1, the share of the
 * split's length each child gets.
 */
export interface Split {
  readonly kind: 'split';
  readonly dir: Dir;
  readonly children: readonly PaneNode[];
  readonly ratios: readonly number[];
}

export type PaneNode = Leaf | Split;

/** A rectangle in integer pixels. */
export interface Rect {
  readonly x: number;
  readonly y: number;
  readonly w: number;
  readonly h: number;
}

/** A size in pixels: the floor a terminal should not be made smaller than. */
export interface Size {
  readonly w: number;
  readonly h: number;
}

/**
 * One tab's grid, and whether a hand has set any size in it.
 *
 * `manual` is the whole of "automatic until the hand touches it": while it is
 * false a new terminal re-tiles the tab as an even grid; once it is true a new
 * terminal splits the largest one and every other keeps the size it was given.
 */
export interface PaneTab {
  readonly tree: PaneNode | null;
  readonly manual: boolean;
}

export type Edge = 'left' | 'right' | 'top' | 'bottom';

export type Corner = 'top-left' | 'top-right' | 'bottom-left' | 'bottom-right';

/** What a resize did: the new tree, and the part of the delta it could use. */
export interface Resized {
  readonly tree: PaneNode | null;
  readonly applied: number;
}

/** What a corner resize did, per axis. */
export interface CornerResized {
  readonly tree: PaneNode | null;
  readonly applied: { readonly dx: number; readonly dy: number };
}

/** A tab with no terminal in it, laying itself out. */
export const EMPTY_PANE_TAB: PaneTab = { tree: null, manual: false };

/**
 * How far from 1 a split's ratios may sum before they are rescaled.
 *
 * Not zero, on purpose. A resize adds `d / L` to one ratio and takes it from the
 * next, and the sum comes back off by an ulp; rescaling then would nudge every
 * *other* ratio in the split too, and a border the user did not touch would
 * creep. Twelve digits is far below a pixel on any screen.
 */
const SUM_TOLERANCE = 1e-12;

/**
 * Added before a boundary is rounded.
 *
 * Halves are the common case, not the rare one: two even children of an odd
 * width put the border at exactly `n + 0.5`. A resize and its undo bring the
 * ratio back within an ulp but not always to the same bits, and plain rounding
 * would then flip that border by a pixel. The nudge moves the point where
 * rounding changes its mind off the halves, where ratios a person can make do
 * not land.
 */
const ROUNDING_NUDGE = 1e-7;

/**
 * How deep the stored form is read. A hand-edited file can nest anything; a
 * grid of terminals nested sixty-four deep is not a layout anyone made.
 */
const MAX_STORED_DEPTH = 64;

/** Relative tolerance under which two `evenGrid` scores are the same score. */
const SCORE_TIE = 1e-9;

const ZERO_RECT: Rect = { x: 0, y: 0, w: 0, h: 0 };

function leaf(id: string): Leaf {
  return { kind: 'leaf', id };
}

function equalShares(count: number): number[] {
  return Array.from({ length: count }, () => 1 / count);
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/**
 * The ratios a split's children get: the ones given, or equal shares.
 *
 * All or nothing. One ratio that is zero, negative, not finite or not a number
 * at all says the record was edited by hand or written by something broken, and
 * the other numbers beside it are no more trustworthy than that one — so the
 * split is evened out rather than patched.
 */
function shares(raw: unknown, count: number): number[] {
  if (
    Array.isArray(raw) &&
    raw.length === count &&
    raw.every((one) => typeof one === 'number' && Number.isFinite(one) && one > 0)
  ) {
    return [...(raw as number[])];
  }
  return equalShares(count);
}

function summingToOne(ratios: readonly number[]): number[] {
  const sum = ratios.reduce((total, one) => total + one, 0);
  if (Math.abs(sum - 1) <= SUM_TOLERANCE) return [...ratios];
  return ratios.map((one) => one / sum);
}

/**
 * Restore the invariants: collapse splits of one child, drop splits of none,
 * flatten a split into a parent of the same direction, and make the ratios sum
 * to 1. Ids are not deduplicated here — every operation keeps them unique, and
 * {@link readPaneTab}, the one place a duplicate can come from, drops them.
 */
export function normalise(node: PaneNode | null): PaneNode | null {
  if (node === null || node.kind === 'leaf') return node;
  const given = shares(node.ratios, node.children.length);
  const children: PaneNode[] = [];
  const ratios: number[] = [];
  for (let index = 0; index < node.children.length; index += 1) {
    const raw = node.children[index];
    const child = raw === undefined ? null : normalise(raw);
    const share = given[index] ?? 0;
    if (child === null) continue;
    if (child.kind === 'split' && child.dir === node.dir) {
      for (let inner = 0; inner < child.children.length; inner += 1) {
        const grandchild = child.children[inner];
        if (grandchild === undefined) continue;
        children.push(grandchild);
        ratios.push(share * (child.ratios[inner] ?? 0));
      }
      continue;
    }
    children.push(child);
    ratios.push(share);
  }
  if (children.length === 0) return null;
  if (children.length === 1) return children[0] ?? null;
  return { kind: 'split', dir: node.dir, children, ratios: summingToOne(ratios) };
}

/* ------------------------------------------------------------------ *
 * Reading the tree
 * ------------------------------------------------------------------ */

/** Every terminal's id, depth first, children in order. */
export function ids(tree: PaneNode | null): string[] {
  const found: string[] = [];
  const visit = (node: PaneNode): void => {
    if (node.kind === 'leaf') {
      found.push(node.id);
      return;
    }
    for (const child of node.children) visit(child);
  };
  if (tree !== null) visit(tree);
  return found;
}

/** The child indices from the root down to a leaf; `[]` for a lone leaf. */
function pathTo(node: PaneNode, id: string): number[] | undefined {
  if (node.kind === 'leaf') return node.id === id ? [] : undefined;
  for (let index = 0; index < node.children.length; index += 1) {
    const child = node.children[index];
    if (child === undefined) continue;
    const rest = pathTo(child, id);
    if (rest !== undefined) return [index, ...rest];
  }
  return undefined;
}

function nodeAt(node: PaneNode, path: readonly number[]): PaneNode | undefined {
  let current: PaneNode | undefined = node;
  for (const index of path) {
    if (current === undefined || current.kind === 'leaf') return undefined;
    current = current.children[index];
  }
  return current;
}

/** A copy of the tree with one node replaced; everything off the path is shared. */
function replaceAt(node: PaneNode, path: readonly number[], replacement: PaneNode): PaneNode {
  const [index, ...rest] = path;
  if (index === undefined) return replacement;
  if (node.kind === 'leaf') return node;
  return {
    ...node,
    children: node.children.map((child, at) =>
      at === index ? replaceAt(child, rest, replacement) : child,
    ),
  };
}

/* ------------------------------------------------------------------ *
 * Layout
 * ------------------------------------------------------------------ */

/**
 * Where a boundary at a fractional position lands, in whole pixels.
 *
 * Boundaries are rounded and sizes are not. Rounding each child's *size* loses
 * or gains a pixel per child — three thirds of 100 round to 33 + 33 + 33 and
 * leave a one-pixel gap. Rounding the cumulative *boundaries* cannot: every
 * child ends exactly where the next one starts, and the last ends at the edge.
 */
function boundary(position: number): number {
  return Math.floor(position + 0.5 + ROUNDING_NUDGE);
}

/** The rectangles a split's children fill inside the split's own. */
function childRects(node: Split, rect: Rect): Rect[] {
  const across = node.dir === 'row';
  const start = across ? rect.x : rect.y;
  const length = across ? rect.w : rect.h;
  const rects: Rect[] = [];
  let cumulative = 0;
  let from = 0;
  const last = node.ratios.length - 1;
  node.ratios.forEach((ratio, index) => {
    cumulative += ratio;
    const to =
      index === last ? length : Math.min(length, Math.max(from, boundary(cumulative * length)));
    rects.push(
      across
        ? { x: start + from, y: rect.y, w: to - from, h: rect.h }
        : { x: rect.x, y: start + from, w: rect.w, h: to - from },
    );
    from = to;
  });
  return rects;
}

/**
 * Every terminal's rectangle inside `box`, in tree order.
 *
 * The rectangles tile the box exactly — no gap and no overlap of even one
 * pixel — provided the box is in whole pixels, which is the caller's half of
 * the contract. A child whose share rounds to nothing gets a zero-width
 * rectangle rather than being left out.
 */
export function layout(tree: PaneNode | null, box: Rect): Map<string, Rect> {
  const placed = new Map<string, Rect>();
  const visit = (node: PaneNode, rect: Rect): void => {
    if (node.kind === 'leaf') {
      placed.set(node.id, rect);
      return;
    }
    const rects = childRects(node, rect);
    node.children.forEach((child, index) => visit(child, rects[index] ?? ZERO_RECT));
  };
  if (tree !== null) visit(tree, { x: box.x, y: box.y, w: box.w, h: box.h });
  return placed;
}

/**
 * Whether every terminal is at or above the floor.
 *
 * When it is not, the page draws the grid scaled instead of reflowing it: a
 * pseudo-terminal below 80 × 24 is where agent TUIs break (`docs/PANES.md`).
 */
export function fits(tree: PaneNode | null, box: Rect, floor: Size): boolean {
  for (const rect of layout(tree, box).values()) {
    if (rect.w < floor.w || rect.h < floor.h) return false;
  }
  return true;
}

/* ------------------------------------------------------------------ *
 * Below the floor
 * ------------------------------------------------------------------ */

/** What {@link scaleToFit} returns. */
export interface Scaled {
  /** Screen pixels per virtual pixel, the same on both axes: `0 < scale <= 1`. */
  readonly scale: number;
  /** The box to lay the tree out in: the screen box over `scale`, rounded up to whole pixels. */
  readonly virtual: Size;
}

/** How far a quotient may sit above a whole number and still be read as it. */
const PIXEL_TOLERANCE = 1e-7;

/**
 * How many one-pixel steps {@link scaleToFit} takes before it settles for a
 * scale that surely fits instead of the largest one. A real grid needs tens;
 * only a share smaller than any hand could drag — a hand-edited file — needs
 * more, and it gets a slightly smaller grid rather than a hung page.
 */
const MAX_SCALE_STEPS = 100_000;

/** Smaller than this, a tab is not drawn at all; nothing asks for less but a broken file. */
const MIN_SCALE = 1e-6;

/** One terminal's share of the box on each axis, and how many splits round it there. */
interface Share {
  readonly w: number;
  readonly h: number;
  readonly roundsW: number;
  readonly roundsH: number;
}

function sharesOfBox(tree: PaneNode): Share[] {
  const found: Share[] = [];
  const visit = (node: PaneNode, share: Share): void => {
    if (node.kind === 'leaf') {
      found.push(share);
      return;
    }
    node.children.forEach((child, index) => {
      const ratio = node.ratios[index] ?? 0;
      visit(
        child,
        node.dir === 'row'
          ? { ...share, w: share.w * ratio, roundsW: share.roundsW + 1 }
          : { ...share, h: share.h * ratio, roundsH: share.roundsH + 1 },
      );
    });
  };
  visit(tree, { w: 1, h: 1, roundsW: 0, roundsH: 0 });
  return found;
}

/**
 * The one factor a tab is drawn smaller by so every terminal is at the floor.
 *
 * `1` exactly when the tree already fits the box. Otherwise the largest scale
 * whose virtual box — the box over the scale, rounded up — fits: the least the
 * grid can be enlarged. Of the scales that give the same virtual box, the one
 * returned fills the screen exactly on one axis; on the other the drawn grid
 * runs past the box by less than one screen pixel, which the page clips.
 *
 * **How it is found.** Each terminal's share of the box on each axis is the
 * product of the ratios along its path, and the rounding of its borders moves
 * it by less than a pixel per split on that axis. So two bounds come from the
 * shares alone: a scale at and above which some terminal surely ends short,
 * and one at and below which every terminal surely fits. Between them rounding
 * decides, in both directions — a terminal whose share is 639.75 pixels may
 * still be drawn 640 wide — so the search starts at the first bound, enlarges
 * the virtual box a pixel at a time on whichever axis grows first as the scale
 * comes down, and stops at the first box `fits` accepts. Every box larger than
 * the screen and smaller than that one was either tried or surely too small,
 * which is what makes the scale the largest, and not merely one that works.
 *
 * Starting from the shares' own answer — each terminal exactly at the floor —
 * would be simpler and would usually agree; the minimality test is what showed
 * it does not always, because rounding can also be generous.
 *
 * An empty tree, or a box with an empty side, has nothing to draw: scale 1.
 */
export function scaleToFit(tree: PaneNode | null, box: Size, floor: Size): Scaled {
  const whole = (value: number): number => Math.max(0, Math.ceil(value - PIXEL_TOLERANCE));
  const at = (scale: number): Size => ({ w: whole(box.w / scale), h: whole(box.h / scale) });
  const fitsIn = (size: Size): boolean => fits(tree, { x: 0, y: 0, w: size.w, h: size.h }, floor);
  const natural: Scaled = { scale: 1, virtual: at(1) };
  if (tree === null || !(box.w > 0) || !(box.h > 0) || fitsIn(natural.virtual)) return natural;

  let short = 1;
  let safe = 1;
  for (const share of sharesOfBox(tree)) {
    const axes = [
      [box.w, share.w, share.roundsW, floor.w],
      [box.h, share.h, share.roundsH, floor.h],
    ] as const;
    for (const [length, part, rounds, least] of axes) {
      if (!(least > 0)) continue;
      // Drawn under `part × virtual + rounds`; short for certain once that is a
      // pixel under the floor, allowing the up-to-a-pixel the virtual is rounded up.
      const room = least - rounds - 1 - part;
      if (room > 0) short = Math.min(short, (length * part) / room);
      // Drawn over `part × virtual − rounds`; at the floor for certain from here.
      safe = Math.min(safe, (length * part) / (least + rounds + 1));
    }
  }

  let size = at(short);
  for (let step = 0; step < MAX_SCALE_STEPS; step += 1) {
    // The axis whose length reaches the next whole pixel first, as the scale comes down.
    const across = box.w / size.w;
    const down = box.h / size.h;
    const tie = Math.abs(across - down) <= 1e-12 * Math.max(across, down);
    const grown = {
      w: size.w + (across > down || tie ? 1 : 0),
      h: size.h + (down > across || tie ? 1 : 0),
    };
    const scale = Math.max(box.w / grown.w, box.h / grown.h);
    const virtual = at(scale);
    if (fitsIn(virtual)) return { scale, virtual };
    size = virtual;
  }
  const settled = Math.max(safe, MIN_SCALE);
  return { scale: settled, virtual: at(settled) };
}

/* ------------------------------------------------------------------ *
 * Building and changing the tree
 * ------------------------------------------------------------------ */

/**
 * The automatic arrangement: an even grid, as square as the count allows.
 *
 * "Square" is measured against the floor rather than in pixels. Every column
 * count from 1 to n is tried, with as many rows as it needs, and the winner is
 * the one whose cell is furthest above the floor on its *worse* axis — so each
 * terminal is as far above its natural 80 × 24 shape as the box allows, rather
 * than being square in pixels, which for a terminal is a tall thin shape.
 *
 * Ties go to fewer rows; a tie between two column counts with the same rows
 * (n = 5 as 3 + 2 or as 4 + 1 when height decides) goes to fewer columns, whose
 * cells are wider. The grid is filled row by row in the order given, and a last
 * row with fewer terminals shares its full width among them, so it has no hole.
 *
 * Duplicate ids keep their first place. A floor of zero on either axis is read
 * as one pixel, which leaves the formula choosing by pixels alone.
 */
export function evenGrid(list: readonly string[], box: Size, floor: Size): PaneNode | null {
  const unique = [...new Set(list)];
  const count = unique.length;
  const only = unique[0];
  if (only === undefined) return null;
  if (count === 1) return leaf(only);

  const floorW = floor.w > 0 ? floor.w : 1;
  const floorH = floor.h > 0 ? floor.h : 1;
  let best = { cols: count, rows: 1, score: Number.NEGATIVE_INFINITY };
  for (let cols = 1; cols <= count; cols += 1) {
    const rows = Math.ceil(count / cols);
    const score = Math.min(box.w / cols / floorW, box.h / rows / floorH);
    const tie = Math.abs(score - best.score) <= SCORE_TIE * Math.max(1, Math.abs(score));
    const better =
      (!tie && score > best.score) ||
      (tie && (rows < best.rows || (rows === best.rows && cols < best.cols)));
    if (better) best = { cols, rows, score };
  }

  const rows: PaneNode[] = [];
  for (let start = 0; start < count; start += best.cols) {
    const members = unique.slice(start, start + best.cols).map(leaf);
    const first = members[0];
    if (first === undefined) continue;
    rows.push(
      members.length === 1
        ? first
        : { kind: 'split', dir: 'row', children: members, ratios: equalShares(members.length) },
    );
  }
  return normalise({ kind: 'split', dir: 'column', children: rows, ratios: equalShares(rows.length) });
}

/**
 * The manual arrangement's way to make room: halve the largest terminal.
 *
 * The largest by area in `layout(tree, box)` — the first in tree order on a
 * tie — is split along its longer side (`row` when it is at least as wide as it
 * is tall), and the new terminal goes after it. Nothing else changes size,
 * which is the point of the manual mode. When the parent already runs in that
 * direction the two are flattened into it, so the old terminal's ratio is
 * simply halved.
 *
 * An id already in the tree changes nothing; an empty tree becomes the new leaf.
 */
export function splitLargest(tree: PaneNode | null, newId: string, box: Rect): PaneNode {
  if (tree === null) return leaf(newId);
  if (ids(tree).includes(newId)) return tree;
  let largest: { readonly id: string; readonly rect: Rect } | undefined;
  for (const [id, rect] of layout(tree, box)) {
    if (largest === undefined || rect.w * rect.h > largest.rect.w * largest.rect.h) {
      largest = { id, rect };
    }
  }
  if (largest === undefined) return tree;
  const path = pathTo(tree, largest.id);
  if (path === undefined) return tree;
  const dir: Dir = largest.rect.w >= largest.rect.h ? 'row' : 'column';
  const halved = replaceAt(tree, path, {
    kind: 'split',
    dir,
    children: [leaf(largest.id), leaf(newId)],
    ratios: [0.5, 0.5],
  });
  return normalise(halved) ?? leaf(newId);
}

/**
 * Take a terminal out, and give its space to the one beside it.
 *
 * Its ratio goes to the **adjacent** sibling — the one before it, or the one
 * after when it was first — and not spread over all of them, because the
 * neighbour is the terminal that visibly grows into the hole and every other
 * one keeps the size the hand gave it. A parent left with one child collapses
 * into that child. An unknown id changes nothing.
 */
export function removeLeaf(tree: PaneNode | null, id: string): PaneNode | null {
  if (tree === null) return null;
  const path = pathTo(tree, id);
  if (path === undefined) return tree;
  const index = path[path.length - 1];
  if (index === undefined) return null;
  const parentPath = path.slice(0, -1);
  const parent = nodeAt(tree, parentPath);
  if (parent === undefined || parent.kind === 'leaf') return tree;
  const heir = index > 0 ? index - 1 : index + 1;
  const freed = parent.ratios[index] ?? 0;
  const remaining: Split = {
    kind: 'split',
    dir: parent.dir,
    children: parent.children.filter((_, at) => at !== index),
    ratios: parent.ratios
      .map((ratio, at) => (at === heir ? ratio + freed : ratio))
      .filter((_, at) => at !== index),
  };
  return normalise(replaceAt(tree, parentPath, remaining));
}

/**
 * Exchange two terminals' places. Structure and ratios do not move, so in the
 * automatic mode the swapped order is also the order the next re-tile fills
 * the grid in. Either id unknown, or both the same, changes nothing.
 */
export function swap(tree: PaneNode | null, a: string, b: string): PaneNode | null {
  if (tree === null || a === b) return tree;
  const present = ids(tree);
  if (!present.includes(a) || !present.includes(b)) return tree;
  const visit = (node: PaneNode): PaneNode => {
    if (node.kind === 'split') return { ...node, children: node.children.map(visit) };
    if (node.id === a) return leaf(b);
    if (node.id === b) return leaf(a);
    return node;
  };
  return visit(tree);
}

/* ------------------------------------------------------------------ *
 * Resizing
 * ------------------------------------------------------------------ */

/**
 * Drag one terminal's edge by `delta` pixels, positive to the right or down.
 *
 * The edge is a border shared with a neighbour, so it belongs to the nearest
 * ancestor split that runs along the edge's axis **and** has a child on that
 * side of this terminal's branch. A terminal's right edge in `row[a, b]` is the
 * a|b border; `b`'s right edge is the outer split's border if there is one, and
 * the screen's edge — nothing to move, `applied: 0` — if there is not.
 *
 * Only the two children on either side of that border change ratio. Everything
 * inside them scales with them, and every other ratio in the tree stays as it
 * was.
 *
 * **The clamp.** No terminal in either of the two branches ends narrower (or
 * shorter) than the floor, or than its own size before the drag if it was
 * already below the floor — a drag never pushes a terminal under 80 × 24 and
 * never makes one that is already under it smaller. `applied` is the part of
 * `delta` that was used, so the page can stop the border under the pointer.
 *
 * The minimum length of a branch along the axis is worked out first, then the
 * result is checked in real, rounded pixels and backed off a pixel at a time if
 * rounding put a terminal one pixel short. The minimum, recursively:
 *
 * - a terminal: the floor, or its size before the drag if that is smaller —
 *   and never less than one pixel, so a ratio cannot reach zero;
 * - a split across the axis: the largest of its children's minimums, since each
 *   child spans the split's whole length;
 * - a split along the axis: the largest of `minimum / ratio` over its children.
 *   Not the *sum* of the minimums: the ratios inside the branch do not change,
 *   so the branch shrinks proportionally, and it is too small as soon as its
 *   smallest-ratio child hits its floor. A sum would let a 600 + 200 pair be
 *   squeezed to 300 and leave the 200 at 75.
 */
export function resizeEdge(
  tree: PaneNode | null,
  box: Rect,
  id: string,
  edge: Edge,
  delta: number,
  floor: Size,
): Resized {
  const unchanged: Resized = { tree, applied: 0 };
  if (tree === null || !Number.isFinite(delta) || delta === 0) return unchanged;
  const path = pathTo(tree, id);
  if (path === undefined) return unchanged;
  const dir: Dir = edge === 'left' || edge === 'right' ? 'row' : 'column';
  const forward = edge === 'right' || edge === 'bottom';

  // The splits on the way down to the terminal, each with the rectangle it fills.
  const chain: { readonly split: Split; readonly rect: Rect; readonly index: number }[] = [];
  let node: PaneNode = tree;
  let rect: Rect = box;
  for (const index of path) {
    if (node.kind === 'leaf') break;
    chain.push({ split: node, rect, index });
    rect = childRects(node, rect)[index] ?? ZERO_RECT;
    node = node.children[index] ?? node;
  }

  for (let level = chain.length - 1; level >= 0; level -= 1) {
    const link = chain[level];
    if (link === undefined || link.split.dir !== dir) continue;
    const neighbour = forward ? link.index + 1 : link.index - 1;
    if (neighbour < 0 || neighbour >= link.split.children.length) continue;
    return moveBorder(tree, box, {
      at: path.slice(0, level),
      split: link.split,
      rect: link.rect,
      first: Math.min(link.index, neighbour),
      delta,
      floor,
    });
  }
  return unchanged;
}

interface Border {
  /** The path to the split that owns the border. */
  readonly at: readonly number[];
  readonly split: Split;
  readonly rect: Rect;
  /** The child before the border; the one after is `first + 1`. */
  readonly first: number;
  readonly delta: number;
  readonly floor: Size;
}

function moveBorder(tree: PaneNode, box: Rect, border: Border): Resized {
  const { at, split, rect, first, delta, floor } = border;
  const unchanged: Resized = { tree, applied: 0 };
  const row = split.dir === 'row';
  const length = row ? rect.w : rect.h;
  const before = split.children[first];
  const after = split.children[first + 1];
  const ratioBefore = split.ratios[first];
  const ratioAfter = split.ratios[first + 1];
  if (length <= 0 || before === undefined || after === undefined) return unchanged;
  if (ratioBefore === undefined || ratioAfter === undefined) return unchanged;

  const along = (one: Rect): number => (row ? one.w : one.h);
  const floorAlong = row ? floor.w : floor.h;
  const was = layout(tree, box);
  const least = (leafId: string): number => Math.min(floorAlong, along(was.get(leafId) ?? ZERO_RECT));

  const minimum = (node: PaneNode): number => {
    if (node.kind === 'leaf') return Math.max(1, least(node.id));
    const own = node.children.map(minimum);
    if (node.dir !== split.dir) return Math.max(...own);
    return Math.max(...own.map((one, index) => one / (node.ratios[index] ?? 1)));
  };
  const lowest = minimum(before) - ratioBefore * length;
  const highest = ratioAfter * length - minimum(after);
  // Never the other way: when rounding makes a branch's minimum a hair above its
  // size, the border stays put rather than jumping against the drag.
  let applied =
    delta > 0 ? Math.min(delta, Math.max(0, highest)) : Math.max(delta, Math.min(0, lowest));

  const holds = (candidate: PaneNode): boolean => {
    for (const [leafId, now] of layout(candidate, box)) {
      if (along(now) < least(leafId)) return false;
    }
    return true;
  };
  while (applied !== 0) {
    const grown = ratioBefore + applied / length;
    const shrunk = ratioAfter - applied / length;
    if (grown > 0 && shrunk > 0) {
      const ratios = split.ratios.map((ratio, index) =>
        index === first ? grown : index === first + 1 ? shrunk : ratio,
      );
      const candidate = normalise(replaceAt(tree, at, { ...split, ratios }));
      if (candidate !== null && holds(candidate)) return { tree: candidate, applied };
    }
    applied = Math.abs(applied) <= 1 ? 0 : applied - Math.sign(applied);
  }
  return unchanged;
}

/**
 * Drag a corner: the horizontal edge (top or bottom) by `dy` first, then the
 * vertical edge (left or right) by `dx`, each clamped as {@link resizeEdge}
 * clamps it. The two never interfere — one changes only heights and the other
 * only widths — so the order is a convention, not a choice that shows.
 */
export function resizeCorner(
  tree: PaneNode | null,
  box: Rect,
  id: string,
  corner: Corner,
  dx: number,
  dy: number,
  floor: Size,
): CornerResized {
  const topOrBottom: Edge = corner === 'top-left' || corner === 'top-right' ? 'top' : 'bottom';
  const leftOrRight: Edge = corner === 'top-left' || corner === 'bottom-left' ? 'left' : 'right';
  const vertical = resizeEdge(tree, box, id, topOrBottom, dy, floor);
  const horizontal = resizeEdge(vertical.tree, box, id, leftOrRight, dx, floor);
  return { tree: horizontal.tree, applied: { dx: horizontal.applied, dy: vertical.applied } };
}

/* ------------------------------------------------------------------ *
 * A tab's grid
 * ------------------------------------------------------------------ */

/**
 * A new terminal in a tab. Automatic: the whole tab is re-tiled as an even grid
 * with the newcomer last, so every terminal resizes. Manual: the largest is
 * split and nothing else moves. An id the tab already has changes nothing.
 */
export function addPane(tab: PaneTab, id: string, box: Rect, floor: Size): PaneTab {
  const present = ids(tab.tree);
  if (present.includes(id)) return tab;
  if (!tab.manual) return { tree: evenGrid([...present, id], box, floor), manual: false };
  return { tree: splitLargest(tab.tree, id, box), manual: true };
}

/**
 * A terminal closed. Automatic: the rest are re-tiled. Manual: its space goes
 * to its neighbour.
 *
 * The mode survives the tab emptying. `docs/PANES.md` has only *even out*
 * return a tab to automatic — "nothing does it silently" — and closing the last
 * terminal is not that gesture.
 */
export function closePane(tab: PaneTab, id: string, box: Rect, floor: Size): PaneTab {
  const present = ids(tab.tree);
  if (!present.includes(id)) return tab;
  if (!tab.manual) {
    return { tree: evenGrid(present.filter((one) => one !== id), box, floor), manual: false };
  }
  return { tree: removeLeaf(tab.tree, id), manual: true };
}

/**
 * A dragged edge. The tab turns manual only when the border actually moved: a
 * press on a screen edge, or a drag the clamp swallowed whole, set no size, and
 * a tab that changed nothing should not stop laying itself out.
 */
export function resizePane(
  tab: PaneTab,
  box: Rect,
  id: string,
  edge: Edge,
  delta: number,
  floor: Size,
): { readonly tab: PaneTab; readonly applied: number } {
  const moved = resizeEdge(tab.tree, box, id, edge, delta, floor);
  if (moved.applied === 0) return { tab, applied: 0 };
  return { tab: { tree: moved.tree, manual: true }, applied: moved.applied };
}

/** A dragged corner, with the same rule for when the tab turns manual. */
export function resizePaneCorner(
  tab: PaneTab,
  box: Rect,
  id: string,
  corner: Corner,
  dx: number,
  dy: number,
  floor: Size,
): { readonly tab: PaneTab; readonly applied: { readonly dx: number; readonly dy: number } } {
  const moved = resizeCorner(tab.tree, box, id, corner, dx, dy, floor);
  if (moved.applied.dx === 0 && moved.applied.dy === 0) return { tab, applied: moved.applied };
  return { tab: { tree: moved.tree, manual: true }, applied: moved.applied };
}

/**
 * Two terminals swapped. The mode stays what it was: a swap moves no border,
 * and in the automatic mode the next re-tile keeps the swapped order because
 * {@link evenGrid} fills in tree order.
 */
export function swapPanes(tab: PaneTab, a: string, b: string): PaneTab {
  return { tree: swap(tab.tree, a, b), manual: tab.manual };
}

/**
 * *Even out*: the one way back to automatic. Every hand-set size is dropped and
 * the tab is re-tiled in its current order. It is also what a caller runs in the
 * automatic mode when the box changes, since the best grid shape depends on it.
 */
export function evenOut(tab: PaneTab, box: Rect, floor: Size): PaneTab {
  return { tree: evenGrid(ids(tab.tree), box, floor), manual: false };
}

/* ------------------------------------------------------------------ *
 * The stored form
 * ------------------------------------------------------------------ */

/** What {@link toStored} writes: plain JSON, the tree in the same shape. */
export interface StoredPaneTab {
  /** For the day the shape changes. Read as this shape whatever it says, for now. */
  readonly v: 1;
  readonly manual: boolean;
  readonly tree: PaneNode | null;
}

/**
 * A tab's grid as plain JSON. A copy, so a node that picked up an extra
 * property somewhere does not carry it into the file.
 */
export function toStored(tab: PaneTab): StoredPaneTab {
  const plain = (node: PaneNode): PaneNode =>
    node.kind === 'leaf'
      ? { kind: 'leaf', id: node.id }
      : {
          kind: 'split',
          dir: node.dir,
          children: node.children.map(plain),
          ratios: [...node.ratios],
        };
  return { v: 1, manual: tab.manual, tree: tab.tree === null ? null : plain(tab.tree) };
}

/**
 * Read one tab's grid back from the stored form, whatever is in it.
 *
 * It comes from a JSON file a person can open and edit (`desktop.json`,
 * N-WP28), so this never throws and keeps whatever it can:
 *
 * - a node that is not a leaf with a non-empty string id, or a split with a
 *   known `dir` and a `children` array, is dropped — with its subtree, since a
 *   split with no direction has no layout to give its children;
 * - a split whose ratios are not one positive finite number per child gets
 *   equal shares (all or nothing, see `shares`);
 * - a duplicate id keeps its first place, depth first;
 * - nesting deeper than sixty-four is dropped;
 * - the result is normalised, so a hand-written `row` inside a `row` is
 *   flattened and ratios that do not sum to 1 are rescaled.
 *
 * Anything that is not an object at all is an empty, automatic tab. `manual`
 * is read on its own: it is `true` only when it says `true`.
 */
export function readPaneTab(value: unknown): PaneTab {
  if (!isRecord(value)) return EMPTY_PANE_TAB;
  const tree = normalise(readNode(value['tree'], new Set<string>(), 0));
  return { tree, manual: value['manual'] === true };
}

function readNode(value: unknown, seen: Set<string>, depth: number): PaneNode | null {
  if (!isRecord(value) || depth > MAX_STORED_DEPTH) return null;
  if (value['kind'] === 'leaf') {
    const id = value['id'];
    if (typeof id !== 'string' || id.length === 0 || seen.has(id)) return null;
    seen.add(id);
    return leaf(id);
  }
  const dir = value['dir'];
  const raw = value['children'];
  if (value['kind'] !== 'split' || (dir !== 'row' && dir !== 'column') || !Array.isArray(raw)) {
    return null;
  }
  const given = shares(value['ratios'], raw.length);
  const children: PaneNode[] = [];
  const ratios: number[] = [];
  raw.forEach((one: unknown, index) => {
    const child = readNode(one, seen, depth + 1);
    if (child === null) return;
    children.push(child);
    ratios.push(given[index] ?? 0);
  });
  return { kind: 'split', dir, children, ratios };
}
