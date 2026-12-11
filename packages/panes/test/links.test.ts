/**
 * N-WP27: what a pane linked to a session draws, and *show this pane* acted on once.
 */
import assert from 'node:assert/strict';
import test from 'node:test';

import { badgeFor, freshReveal, linksByTerminal } from '../src/links.ts';
import type { PaneLink } from '../src/links.ts';

const link = (over: Partial<PaneLink> = {}): PaneLink => ({
  terminal: 3,
  name: 'importer',
  provider: 'claude',
  state: 'working',
  count: 1,
  ...over,
});

test('a pane nothing runs in shows no session', () => {
  assert.equal(badgeFor(undefined), null);
});

test('a linked pane shows the card name, the agent and the state, in words too', () => {
  const badge = badgeFor(link());
  assert.deepEqual(
    { name: badge?.name, mark: badge?.mark, state: badge?.state, more: badge?.more },
    { name: 'importer', mark: 'Claude', state: 'working', more: 0 },
  );
  assert.match(badge?.title ?? '', /importer · Claude · working/u);
  assert.equal(badgeFor(link({ provider: 'codex' }))?.mark, 'Codex');
});

test('a waiting session says so, and a count says how many more there are', () => {
  const badge = badgeFor(link({ state: 'waiting', count: 3 }));
  assert.equal(badge?.state, 'waiting');
  assert.equal(badge?.more, 2);
  assert.match(badge?.title ?? '', /waiting for you · 3 sessions run in this terminal; the one shown waits for you/u);
  assert.match(badgeFor(link({ count: 2 }))?.title ?? '', /the one shown started last/u);
});

test('a state nobody knows is unknown, and a nonsense count is one', () => {
  assert.equal(badgeFor(link({ state: 'busy' }))?.state, 'unknown');
  assert.equal(badgeFor(link({ count: 0 }))?.more, 0);
  assert.equal(badgeFor(link({ count: Number.NaN }))?.more, 0);
});

test('a card with no name is called by its agent', () => {
  assert.equal(badgeFor(link({ name: '' }))?.name, 'Claude');
});

test('links are found by terminal, the first entry winning', () => {
  const found = linksByTerminal([link({ terminal: 1, name: 'a' }), link({ terminal: 1, name: 'b' }), link({ terminal: 2 })]);
  assert.equal(found.get(1)?.name, 'a');
  assert.equal(found.size, 2);
  assert.equal(linksByTerminal(undefined).size, 0);
});

test('a show-this-pane request is acted on once', () => {
  assert.deepEqual(freshReveal({ terminal: 4, serial: 2 }, 1), { terminal: 4, serial: 2 });
  assert.equal(freshReveal({ terminal: 4, serial: 2 }, 2), null, 'already handled');
  assert.equal(freshReveal(null, 0), null);
  assert.equal(freshReveal(undefined, 0), null);
});
