/**
 * N-WP27: what the canvas tells the desktop shell about its sessions, so the shell can link
 * each one to the terminal pane it runs in. The rules that keep it to live, local metadata
 * are tested here as a table; the link itself is `crates/nazar-shell/src/link.rs`'s.
 */
import assert from 'node:assert/strict';

import '../test/install-strings.ts';
import test from 'node:test';

import { RECENT_WRITE_MS } from '../src/activity.ts';
import { MAX_SHELL_SESSIONS, shellSessions } from '../src/pane-link.ts';
import type { PaneSessionLike } from '../src/pane-link.ts';

const NOW = 1_788_000_000_000;

function session(over: Partial<PaneSessionLike> & { id: string }): PaneSessionLike {
  return {
    provider: 'claude',
    pid: 4242,
    status: 'idle',
    state: 'alive',
    cwd: '~\\src\\project',
    startedAt: NOW - 60_000,
    ...over,
  };
}

test('a local Claude session is sent with its pid, the card name and the card state', () => {
  const [one] = shellSessions([session({ id: 'a' })], {}, NOW);
  assert.deepEqual(one, {
    id: 'a',
    provider: 'claude',
    pid: 4242,
    name: 'project',
    state: 'idle',
    startedAt: NOW - 60_000,
  });
  assert.equal('cwd' in (one as object), false, 'a Claude session is linked by its pid; its folder is not sent');
});

test('the name is the person’s rename when there is one, as the card shows it', () => {
  const [one] = shellSessions([session({ id: 'a' })], { a: 'the importer' }, NOW);
  assert.equal(one?.name, 'the importer');
});

test('the state is the card’s: waiting beats busy, a fresh write is working', () => {
  const states = shellSessions(
    [
      session({ id: 'w', status: 'busy', waitingFor: 'permission' }),
      session({ id: 'b', status: 'busy' }),
      session({ id: 'r', status: 'idle', transcriptAt: NOW - RECENT_WRITE_MS + 1 }),
      session({ id: 'u', state: 'unknown' }),
    ],
    {},
    NOW,
  ).map((one) => `${one.id}:${one.state}`);
  assert.deepEqual(states, ['w:waiting', 'b:working', 'r:working', 'u:unknown']);
});

test('a Codex session is sent with its redacted folder and start time, and no pid', () => {
  const [one] = shellSessions([session({ id: 'x', provider: 'codex', pid: 0, cwd: '~\\proj' })], {}, NOW);
  assert.deepEqual(one, {
    id: 'x',
    provider: 'codex',
    pid: 0,
    name: 'proj',
    state: 'idle',
    cwd: '~\\proj',
    startedAt: NOW - 60_000,
  });
});

test('a session from another machine is never sent', () => {
  assert.deepEqual(shellSessions([session({ id: 'r', host: 'laptop' })], {}, NOW), []);
});

test('a history tree sends nothing', () => {
  assert.deepEqual(shellSessions([session({ id: 'h' })], {}, NOW, true), []);
});

test('a provider that cannot be linked, and a Claude card with no process, are not sent', () => {
  const sent = shellSessions(
    [
      session({ id: 'hermes', provider: 'hermes', pid: 0 }),
      session({ id: 'nopid', pid: 0 }),
      session({ id: 'odd', pid: 1.5 }),
      session({ id: 'ok' }),
    ],
    {},
    NOW,
  );
  assert.deepEqual(
    sent.map((one) => one.id),
    ['ok'],
  );
});

test('the list is bounded, and the same input gives the same list', () => {
  const many = Array.from({ length: MAX_SHELL_SESSIONS + 10 }, (_, n) => session({ id: `s${n}` }));
  assert.equal(shellSessions(many, {}, NOW).length, MAX_SHELL_SESSIONS);
  assert.equal(
    JSON.stringify(shellSessions(many, {}, NOW)),
    JSON.stringify(shellSessions(many, {}, NOW)),
    'a list that did not change is not sent again',
  );
});
