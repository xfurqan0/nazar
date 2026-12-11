/**
 * N-WP26: which tab a terminal belongs to, and how a grid draws one that is not its own.
 *
 * `docs/PANES.md`, answer 4: a terminal belongs to the tab it was opened in; All shows
 * every terminal, each titled with its tab; a terminal reflows only in its own tab and is
 * drawn scaled anywhere else, so a tab switch never resizes a pseudo-terminal.
 */
import assert from 'node:assert/strict';
import test from 'node:test';

import { foreignScale, GridModel, ptyBox } from '../src/grid.ts';
import type { Metrics } from '../src/grid.ts';
import { ALL_TAB, TabBook } from '../src/tabs.ts';
import type { ShellTab } from '../src/tabs.ts';

const METRICS: Metrics = { cell: { w: 8, h: 17 }, frame: { w: 1, h: 23 }, inset: { w: 18, h: 2 } };
const SCREEN = { x: 0, y: 0, w: 1920, h: 1046 };

const all: ShellTab = { id: ALL_TAB, name: 'All', kind: 'all', fellBack: false };
const project = (id: string, name: string, fellBack = false): ShellTab => ({ id, name, kind: 'project', fellBack });
const manual = (id: string, name: string): ShellTab => ({ id, name, kind: 'manual', fellBack: false });

test('All is always there, first, and every other tab keeps the canvas order', () => {
  const book = new TabBook();
  assert.deepEqual(book.tabs().map((tab) => tab.id), [ALL_TAB]);
  book.reconcile([project('t2', 'nazar'), all, manual('t1', 'notes')]);
  assert.deepEqual(book.tabs().map((tab) => tab.id), [ALL_TAB, 't2', 't1']);
  assert.equal(book.tab(ALL_TAB)?.kind, 'all');
  assert.equal(book.tab(book.keyOf('t1') ?? '')?.fellBack, false);
});

test('a terminal belongs to the tab it was opened in, and its title names that tab', () => {
  const book = new TabBook();
  book.reconcile([all, project('t1', 'nazar'), project('t2', 'dile')]);
  const one = book.keyOf('t1') ?? '';
  const two = book.keyOf('t2') ?? '';
  assert.equal(book.open('p1', one), one);
  assert.equal(book.open('p2', two), two);
  assert.equal(book.open('p3', ALL_TAB), ALL_TAB);
  assert.deepEqual(book.members(one), ['p1']);
  assert.deepEqual(book.members(two), ['p2']);
  assert.deepEqual(book.members(ALL_TAB), ['p3']);
  assert.deepEqual(['p1', 'p2', 'p3'].map((p) => book.label(p)), ['nazar', 'dile', 'All']);
  assert.equal(book.open('p4', 'nobody~9'), ALL_TAB, 'a tab that is not live is All');
});

test('a rename renames every title, and a fall-back is only ever a project tab’s', () => {
  const book = new TabBook();
  book.reconcile([all, project('t1', 'nazar', true), { id: 't2', name: 'notes', kind: 'manual', fellBack: true }]);
  const key = book.keyOf('t1') ?? '';
  book.open('p1', key);
  assert.equal(book.tab(key)?.fellBack, true);
  assert.equal(book.tab(book.keyOf('t2') ?? '')?.fellBack, false);
  book.reconcile([all, project('t1', 'nazar-main')]);
  assert.equal(book.keyOf('t1'), key, 'the same tab');
  assert.equal(book.label('p1'), 'nazar-main');
});

test('a removed tab does not end its terminals: All takes them and they keep its name', () => {
  const book = new TabBook();
  book.reconcile([all, project('t1', 'nazar'), project('t2', 'dile')]);
  const one = book.keyOf('t1') ?? '';
  book.open('p1', one);
  book.open('p2', one);
  book.open('p3', book.keyOf('t2') ?? '');
  const { adopted, gone } = book.reconcile([all, project('t2', 'dile')]);
  assert.deepEqual(gone, [one]);
  assert.deepEqual(adopted, [
    { terminal: 'p1', from: one },
    { terminal: 'p2', from: one },
  ]);
  assert.equal(book.owner('p1'), ALL_TAB);
  assert.equal(book.label('p1'), 'nazar', 'titled with the tab’s last known name');
  assert.ok(book.orphaned('p1'));
  assert.equal(book.keyOf('t1'), undefined);
  assert.equal(book.tab(one), undefined);
});

test('an id the canvas reuses is a new tab, and does not inherit the old one’s terminals', () => {
  const book = new TabBook();
  book.reconcile([all, project('t3', 'old')]);
  const old = book.keyOf('t3') ?? '';
  book.open('p1', old);
  book.reconcile([all]);
  book.reconcile([all, project('t3', 'new')]);
  const fresh = book.keyOf('t3') ?? '';
  assert.notEqual(fresh, old);
  assert.deepEqual(book.members(fresh), []);
  assert.equal(book.owner('p1'), ALL_TAB);
  assert.equal(book.label('p1'), 'old');
});

test('closing a terminal forgets it', () => {
  const book = new TabBook();
  book.open('p1', ALL_TAB);
  book.close('p1');
  assert.equal(book.owner('p1'), undefined);
  assert.equal(book.label('p1'), '');
});

/* ---- a grid with panes that are not its own ---------------------------- */

test('a foreign pane is laid out like any other and never told a size', () => {
  const grid = new GridModel(SCREEN, METRICS);
  const first = grid.add('own');
  assert.deepEqual(first.resizes, [], 'the newcomer is opened at its size, not resized');
  const second = grid.add('visitor', { foreign: true });
  assert.ok(grid.isForeign('visitor'));
  assert.deepEqual(grid.ids, ['own', 'visitor']);
  assert.deepEqual(
    second.resizes.map((r) => r.id),
    ['own'],
    'the own pane reflows into its half; the visitor is told nothing',
  );
  assert.equal(grid.told('visitor'), undefined);
  for (const commit of [grid.evenOut(), grid.zoom('visitor'), grid.unzoom(), grid.swap('own', 'visitor')]) {
    assert.ok(commit.resizes.every((r) => r.id !== 'visitor'));
  }
  grid.resizeBox({ x: 0, y: 0, w: 1000, h: 700 });
  assert.ok(grid.commit().resizes.every((r) => r.id !== 'visitor'));
});

test('a pane adopted by the grid is told only if its size here differs', () => {
  const grid = new GridModel(SCREEN, METRICS);
  grid.add('visitor', { foreign: true });
  const here = grid.placed().get('visitor')?.fit;
  assert.ok(here !== undefined);
  assert.deepEqual(grid.adopt('visitor', { cols: here.cols, rows: here.rows }).resizes, [], 'the same size: nothing');
  assert.equal(grid.isForeign('visitor'), false);

  const other = new GridModel(SCREEN, METRICS);
  other.add('visitor', { foreign: true });
  assert.deepEqual(
    other.adopt('visitor', { cols: 80, rows: 24 }).resizes.map((r) => r.id),
    ['visitor'],
    'another size: one resize, to this grid’s',
  );
  assert.deepEqual(other.adopt('visitor', undefined).resizes, [], 'adopting twice is nothing');
});

test('a terminal outside its own tab is drawn shrunk to fit and never enlarged', () => {
  const box = ptyBox({ cols: 80, rows: 24 }, METRICS);
  assert.deepEqual(box, { w: 80 * 8 + 18, h: 24 * 17 + 2 });
  assert.equal(foreignScale(box, { w: box.w * 2, h: box.h * 2 }), 1);
  assert.equal(foreignScale(box, { w: box.w / 2, h: box.h }), 0.5);
  assert.equal(foreignScale(box, { w: box.w, h: box.h / 4 }), 0.25);
  assert.equal(foreignScale({ w: 0, h: 10 }, { w: 10, h: 10 }), 0);
  assert.equal(foreignScale(box, { w: -5, h: 10 }), 0);
});
