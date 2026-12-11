#!/usr/bin/env node
/**
 * The differential check for `crates/nazar-core`: the Rust port against the built
 * TypeScript it replaces, on the same generated inputs, compared exactly.
 *
 * Dev-only. Run `npm run build` once so `packages/*\/dist` exists, then:
 *
 *   node scripts/core-differential.mjs [--scale N] [--seed S]
 *
 * It generates cases with a seeded generator — non-ASCII, astral characters, lone
 * surrogates, every JavaScript whitespace and NEL, invisibles, long strings, strings at and
 * around every cut length (80, 200, 300), Windows and POSIX paths with the home directory
 * in any case and on either separator, secrets of every shape the redaction knows, the
 * harness wrappers, and hand-built snapshots with numbers across the whole `f64` range —
 * runs each through the TypeScript in this process and through
 * `cargo run --example oracle` in one batch, and compares the outputs.
 *
 * Wire functions are compared as the JSON text the canvas receives. The one mapping applied
 * before comparing is the crate's representation rule (`crates/nazar-core/src/js.rs`): a
 * lone surrogate in the TypeScript output is compared as U+FFFD, and the cases where that
 * mattered are counted separately so the number is visible.
 *
 * Inputs never come from this machine: every path is a placeholder, every home is
 * synthetic. Exit code 1 on any difference.
 */
import { spawnSync } from 'node:child_process';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

// Lane A: Claude live sessions and history.
import { canonical, laneA } from './core-differential-lane-a.mjs';

const root = path.join(path.dirname(fileURLToPath(import.meta.url)), '..');
const load = (relative) => import(pathToFileURL(path.join(root, relative)).href);

const core = await load('packages/core/dist/index.js');
const redaction = await load('packages/server/dist/redact.js');
const snapshot = await load('packages/server/dist/snapshot.js');

const argument = (name, fallback) => {
  const at = process.argv.indexOf(name);
  return at === -1 ? fallback : Number(process.argv[at + 1]);
};
const SCALE = argument('--scale', 1);
const SEED = argument('--seed', 20261212);

/* ------------------------------------------------------------------ *
 * A seeded generator
 * ------------------------------------------------------------------ */

let state = SEED >>> 0;
function rnd() {
  // mulberry32
  state = (state + 0x6d2b79f5) >>> 0;
  let t = state;
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
}
const int = (lo, hi) => lo + Math.floor(rnd() * (hi - lo + 1));
const pick = (list) => list[Math.floor(rnd() * list.length)];
const chance = (p) => rnd() < p;
const maybe = (p, make) => (chance(p) ? make() : undefined);

const ALNUM = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789';
const run = (n, alphabet = ALNUM) => {
  let out = '';
  for (let i = 0; i < n; i += 1) out += alphabet[Math.floor(rnd() * alphabet.length)];
  return out;
};

const WHITESPACE = [
  '\t', '\n', '\v', '\f', '\r', ' ', '\u00a0', '\u1680', '\u2000', '\u200a', '\u2028',
  '\u2029', '\u202f', '\u205f', '\u3000', '\ufeff', '\u0085',
];
const INVISIBLE = ['\u0000', '\u0007', '\u001b', '\u007f', '\u0090', '\u00ad', '\u200b', '\u200e', '\u202e', '\u2060', '\u2066'];
const BMP = ['ö', 'ç', 'ü', 'é', 'ß', 'Σ', 'σ', 'ς', 'ı', 'ſ', '\u212a', 'Ω', '中', '日本', 'e\u0301', 'Ünï', 'ŞĞ', '\ufffd'];
const ASTRAL = ['\u{1F4CA}', '\u{1F600}', '\u{1D518}', '\u{10FFFF}', '\u{20000}'];
const LONE = ['\ud83d', '\udc00', '\udbff'];
const PUNCT = ['/', '\\', ':', '.', '-', '_', '=', '"', "'", '&', '@', '?', '#', '[', ']', '<', '>', '(', ')', '~', '+', ','];
const SECRETS = [
  () => `sk-ant-${run(int(4, 30), `${ALNUM}_-`)}`,
  () => `sk-${pick(['', 'proj-', 'live-', 'test-'])}${run(int(10, 30), `${ALNUM}_-`)}`,
  () => `${pick(['ghp', 'gho', 'ghu', 'ghs', 'ghr', 'github_pat'])}_${run(int(10, 30), `${ALNUM}_`)}`,
  () => `xox${pick(['a', 'b', 'p', 'r', 's', 'z'])}-${run(int(4, 20), `${ALNUM}-`)}`,
  () => `AIza${run(int(10, 25), `${ALNUM}_-`)}`,
  () => `AKIA${run(int(8, 20), 'ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789')}`,
  () => `eyJ${run(int(4, 12), `${ALNUM}_-`)}.${run(int(4, 12), `${ALNUM}_-`)}.${run(int(4, 12), `${ALNUM}_-`)}`,
  () => `${pick(['Bearer', 'bearer', 'BEARER', 'Bearer\u00a0'])}${pick([' ', '\t', '  ', '\u0085', '\ufeff'])}${run(int(4, 20), `${ALNUM}._~+/=-`)}`,
  () => `${pick(['', 'my_', 'access_', 'X', 'ſ'])}${pick(['token', 'TOKEN', 'api_key', 'Api-Key', 'apikey', 'secret', 'password', 'passwd', 'pwd', 'credential', 'auth', 'to\u212aen', 'authority'])}`,
  () => pick([':', '=', ' = ', ': ', ' ', '\u2028', '\u0085']),
  () => pick(['"quoted value"', "'single quoted'", '"unterminated', `${run(int(1, 12))}`]),
  () => `${pick(['https', 'git+ssh', 'HTTP', 'x', '9x', 's3'])}://${run(int(1, 8))}:${run(int(1, 10))}@${run(int(1, 8))}`,
];
const WRAPPERS = [
  '<system-reminder>', '</system-reminder>', '<command-name>', '</command-name>', '<command-args>',
  '</command-args>', '<command-message>', '<local-command-stdout>', '</local-command-stdout>',
  '<local-command-stderr>', '<environment_context>', '</environment_context>', '<skill>', '</skill>',
  '<user_instructions>', '<recommended_plugins>', '<realtime_delegation>', '</realtime_delegation>',
  '[Request interrupted by user]', '[Request interrupted by user for tool use]',
  '[Request cancelled by user', ']',
];

/** Synthetic home directories. None of them is this machine's. */
const HOMES = [
  'C:\\Users\\example', 'C:/Users/example/', 'C:\\Users\\example\\', '/home/example',
  '/Users/\u00dcn\u00efc\u00f6d\u00e9', 'C:\\Users\\\u0130smail', 'D:\\\u03a9mega\\home', '', '/', 'C:\\Users\\EXAMPLE',
];
const randomCase = (text) =>
  [...text].map((c) => (chance(0.5) ? c.toUpperCase() : c.toLowerCase())).join('');
const homeIn = (home) => {
  let text = home.replace(/[\\/]+$/, '');
  if (chance(0.5)) text = text.replace(/\\/g, '/');
  else if (chance(0.5)) text = text.replace(/\//g, '\\');
  return chance(0.4) ? randomCase(text) : text;
};

/** How many dotted capital Is a string may hold: past the home's own length the
 * TypeScript `collapseHomeAnywhere` never returns, which the port documents and stops. */
let dottedBudget = 0;

function piece(home) {
  const kind = rnd();
  if (kind < 0.25) return run(int(1, 12));
  if (kind < 0.35) return pick(PUNCT);
  if (kind < 0.42) return pick(WHITESPACE);
  if (kind < 0.47) return pick(INVISIBLE);
  if (kind < 0.55) {
    const c = pick(BMP);
    return c;
  }
  if (kind < 0.6) {
    if (dottedBudget > 0) {
      dottedBudget -= 1;
      return '\u0130';
    }
    return 'I';
  }
  if (kind < 0.66) return pick(ASTRAL);
  if (kind < 0.68) return pick(LONE);
  if (kind < 0.82) return pick(SECRETS)();
  if (kind < 0.9) return homeIn(home ?? pick(HOMES)) + pick(['', '/', '\\', '/proj', '\\proj\\x']);
  return pick(WRAPPERS);
}

function text(maxPieces, home) {
  dottedBudget = 2;
  let out = '';
  const n = int(0, maxPieces);
  for (let i = 0; i < n; i += 1) out += piece(home);
  return out;
}

/** A string of exactly `length` code units, sometimes with an astral character straddling
 * the cut at `cut`. */
function around(cut, home) {
  const length = cut + int(-2, 2);
  let out = '';
  dottedBudget = 2;
  while (out.length < length + 4) out += piece(home);
  out = out.slice(0, length);
  if (chance(0.5) && cut >= 1 && out.length > cut) {
    out = `${out.slice(0, cut - 1)}\u{1F4CA}${out.slice(cut + 1)}`;
  }
  return out;
}

const anyText = (home) =>
  pick([
    () => text(6, home),
    () => text(25, home),
    () => around(80, home),
    () => around(200, home),
    () => around(300, home),
    () => 'x'.repeat(int(0, 400)),
  ])();

function number() {
  return pick([
    () => int(0, 1000),
    () => int(0, 2 ** 53 - 1),
    () => 1_700_000_000_000 + int(0, 1e11),
    () => 1_700_000_000_000 + rnd() * 1e11,
    // Dyadic fractions near the 17-digit limit: where two shortest spellings tie.
    () => 1_700_000_000_000 + int(0, 1e11) + int(0, 4095) / 4096,
    () => int(0, 2 ** 50) + pick([0.25, 0.75, 0.125, 0.375, 0.5]),
    () => rnd() * 10 ** int(-12, 25) * (chance(0.1) ? -1 : 1),
    () => Number((rnd() * 100).toFixed(int(0, 8))),
    () =>
      pick([
        0, -0, 1e21, 1e21 - 65536, 999999999999999900000, 1e-6, 1e-7, 0.000001, 0.0000015,
        1.5e-7, 123e-20, 5e-324, 1.7976931348623157e308, 0.1, 0.30000000000000004, 9.60050075,
        2 ** 53, 2 ** 64, 1e300,
      ]),
  ])();
}
const count = () => pick([() => int(0, 10), () => int(0, 1e6), () => int(0, 2 ** 53 - 1)])();

/* ------------------------------------------------------------------ *
 * Hand-built snapshots
 * ------------------------------------------------------------------ */

const tokens = () => {
  const out = {};
  for (const key of ['in', 'out', 'cacheRead', 'cacheWrite']) if (chance(0.6)) out[key] = number();
  return out;
};
const label = (home) => (chance(0.7) ? pick(['opus', 'claude-opus-5[1m]', 'Grep', 'high', 'interactive', 'token-counter', '2.1.263']) : anyText(home));

function agent(sessionId, home) {
  const out = {
    id: `agent-${run(17, '0123456789abcdef')}`,
    sessionId,
    spawnDepth: chance(0.8) ? int(1, 4) : number(),
    agentType: label(home),
    state: pick(['running', 'done', 'unknown']),
  };
  const set = (key, make) => {
    if (chance(0.5)) out[key] = make();
  };
  set('parentAgentId', () => `agent-${run(17, '0123456789abcdef')}`);
  set('model', () => label(home));
  set('modelId', () => label(home));
  set('description', () => anyText(home));
  set('task', () => anyText(home));
  set('toolUseId', () => `toolu_${run(24)}`);
  set('workflowRunId', () => run(8));
  set('orphan', () => chance(0.5));
  set('startedAt', number);
  set('endedAt', number);
  set('durationMs', number);
  set('toolCalls', count);
  set('effort', () => label(home));
  set('tokens', tokens);
  set('currentTool', () => label(home));
  set('lastWriteAt', number);
  set('writeAgeMs', number);
  set('doneSignal', () => pick(['parent-result', 'session-gone', 'quiet-turn']));
  return out;
}

function node(sessionId, home, depth) {
  return {
    agent: agent(sessionId, home),
    children: depth > 0 ? Array.from({ length: int(0, 2) }, () => node(sessionId, home, depth - 1)) : [],
  };
}

function sessionView(home) {
  const id = chance(0.8) ? `00000000-0000-4000-8000-${run(12, '0123456789')}` : `pid-${int(1, 99999)}`;
  const out = {
    id,
    provider: pick(['claude', 'codex']),
    pid: int(0, 4294967295),
    status: pick(['busy', 'idle', 'waiting', 'unknown']),
    state: pick(['alive', 'unknown']),
    source: pick(['files', 'command', 'files+command']),
    lastSeenAt: number(),
    agents: Array.from({ length: int(0, 3) }, () => agent(id, home)),
    roots: Array.from({ length: int(0, 2) }, () => node(id, home, 2)),
    orphans: Array.from({ length: int(0, 2) }, () => run(8)),
    treeRead: chance(0.5),
  };
  const set = (key, make) => {
    if (chance(0.5)) out[key] = make();
  };
  set('cwd', () => homeIn(home) + pick(['', '\\proj\\nazar', '/proj/x']) + (chance(0.3) ? anyText(home) : ''));
  set('name', () => anyText(home));
  set('kind', () => label(home));
  set('waitingFor', () => label(home));
  set('model', () => label(home));
  set('effort', () => label(home));
  set('version', () => label(home));
  set('startedAt', number);
  set('lastWriteAt', number);
  set('statusUpdatedAt', number);
  set('currentTool', () => label(home));
  set('task', () => anyText(home));
  set('toolCalls', count);
  set('transcriptAt', number);
  set('writeAgeMs', number);
  set('tokens', tokens);
  set('treeTokens', tokens);
  set('contextWindow', () => {
    const window = {};
    for (const key of ['used', 'size', 'percent']) if (chance(0.6)) window[key] = number();
    return window;
  });
  set('costUsd', number);
  set('capturedAt', number);
  set('captureBlockedBy', () => 'project statusLine');
  return out;
}

function quota(home) {
  const out = {
    source: pick(['limits.json', 'statusline']),
    providers: Array.from({ length: int(0, 3) }, () => {
      const provider = {
        name: label(home),
        configured: chance(0.5),
        windows: Array.from({ length: int(0, 3) }, () => {
          const window = { key: label(home), state: label(home) };
          if (chance(0.5)) window.percent = number();
          if (chance(0.5)) window.resetsAt = number();
          if (chance(0.5)) window.windowMinutes = number();
          if (chance(0.5)) window.error = anyText(home);
          if (chance(0.5)) window.model = label(home);
          if (chance(0.5)) window.detailed = chance(0.5);
          return window;
        }),
      };
      if (chance(0.5)) provider.plan = label(home);
      if (chance(0.5)) provider.source = label(home);
      if (chance(0.5)) provider.sourceAt = number();
      if (chance(0.5)) provider.binding = label(home);
      return provider;
    }),
  };
  if (chance(0.5)) out.updatedAt = number();
  return out;
}

function stateSnapshot(home) {
  const out = {
    generatedAt: number(),
    sessions: Array.from({ length: int(0, 3) }, () => sessionView(home)),
    commandAvailable: chance(0.5),
    warnings: count(),
  };
  if (chance(0.5)) out.quota = quota(home);
  if (chance(0.4)) {
    out.empty = {
      reason: pick(['noConfigDir', 'noSessions', 'staleSessions']),
      agentsOk: chance(0.5),
      sessionFiles: count(),
      wrapper: chance(0.5),
    };
  }
  return out;
}

function summary(home) {
  const out = {
    sessionId: run(12),
    project: chance(0.5) ? anyText(home) : `~/${run(10)}`,
    transcriptBytes: count(),
    lastWriteAt: number(),
    hydrated: chance(0.5),
  };
  if (chance(0.5)) out.agentCount = count();
  if (chance(0.5)) out.firstWriteAt = number();
  if (chance(0.5)) out.durationMs = number();
  if (chance(0.5)) out.model = label(home);
  if (chance(0.5)) out.tokens = tokens();
  if (chance(0.5)) out.treeTokens = tokens();
  return out;
}

function history(home) {
  const id = run(12);
  const out = {
    sessionId: id,
    project: anyText(home),
    agentCount: count(),
    agents: Array.from({ length: int(0, 3) }, () => agent(id, home)),
    roots: Array.from({ length: int(0, 2) }, () => node(id, home, 2)),
    orphans: Array.from({ length: int(0, 2) }, () => run(8)),
    dedupeFallbacks: count(),
    bytesRead: count(),
  };
  const set = (key, make) => {
    if (chance(0.5)) out[key] = make();
  };
  set('cwd', () => homeIn(home) + '/proj');
  set('firstWriteAt', number);
  set('lastWriteAt', number);
  set('durationMs', number);
  set('model', () => label(home));
  set('effort', () => label(home));
  set('task', () => anyText(home));
  set('toolCalls', count);
  set('tokens', tokens);
  set('treeTokens', tokens);
  return out;
}

function message(home) {
  const block = () =>
    pick([
      () => ({ type: 'text', text: anyText(home) }),
      () => ({ type: 'tool_result', content: anyText(home) }),
      () => ({ type: 'image' }),
      () => ({ type: 'text', text: 7 }),
      () => anyText(home),
      () => null,
      () => 3,
      () => [anyText(home)],
    ])();
  return pick([
    () => anyText(home),
    () => ({ role: 'user', content: anyText(home) }),
    () => ({ role: 'user', content: Array.from({ length: int(0, 4) }, block) }),
    () => ({ content: 7 }),
    () => null,
    () => 42,
    () => [anyText(home)],
  ])();
}

/* ------------------------------------------------------------------ *
 * Time stamps
 * ------------------------------------------------------------------ */

/**
 * The boundary `crates/nazar-core/src/date.rs` documents: strings inside it must parse
 * exactly as `Date.parse` parses them; strings outside it must give `None`, whatever V8
 * makes of them (local-time forms and the legacy parser's guesses).
 */
// `-000000` is not a year: V8's strict parser rejects it and its legacy parser then guesses.
const STAMP_DATE = '(?:\\d{4}|\\+\\d{6}|-(?!000000)\\d{6})(?:-\\d{2}(?:-\\d{2})?)?';
const STAMP_TIME = '\\d{2}:\\d{2}(?::\\d{2}(?:\\.\\d+)?)?';
const STAMP_SUPPORTED = new RegExp(
  `^(?:${STAMP_DATE}|${STAMP_DATE}[Tt]${STAMP_TIME}(?:[Zz]|[+-]\\d{2}:\\d{2}|[+-]\\d{4})|[1-9]\\d{3}-\\d{2}-\\d{2} ${STAMP_TIME}(?:[Zz]|[+-](?:[01]\\d|2[0-3]):?[0-5]\\d))$`,
);

const pad = (n, width) => String(Math.abs(n)).padStart(width, '0');
const sometimes = (p, odd, usual) => (chance(p) ? odd() : usual());

function stampText() {
  const year = pick([
    () => int(1970, 2100),
    () => int(1000, 9999),
    () => int(0, 999),
    () => int(-271821, 275760),
    () => pick([1900, 2000, 2100, 2024, 2025, 2026, 1969, -271821, 275760, 0, -1]),
  ])();
  const yearText =
    year >= 0 && year <= 9999 && chance(0.85)
      ? pad(year, 4)
      : chance(0.03)
        ? '-000000'
        : `${year < 0 ? '-' : '+'}${pad(year, 6)}`;
  const month = sometimes(0.1, () => pick([0, 13, 99]), () => int(1, 12));
  const day = sometimes(0.3, () => pick([0, 29, 30, 31, 32]), () => int(1, 28));
  const two = (n) => (chance(0.04) ? String(n) : chance(0.03) ? pad(n, 3) : pad(n, 2));
  let out = yearText;
  const parts = pick([1, 2, 3, 3, 3, 3]);
  if (parts >= 2) out += `-${two(month)}`;
  if (parts >= 3) out += `-${two(day)}`;
  if (chance(0.15)) return mutate(out);
  out += pick(['T', 'T', 'T', 't', ' ', ' ']);
  const hour = sometimes(0.1, () => pick([24, 24, 25]), () => int(0, 23));
  const minute = sometimes(0.08, () => pick([0, 60]), () => int(0, 59));
  out += `${two(hour)}:${two(minute)}`;
  if (chance(0.8)) {
    const second = sometimes(0.06, () => pick([0, 60]), () => int(0, 59));
    out += `:${two(second)}`;
    if (chance(0.7)) {
      const zeros = chance(0.2) ? '0'.repeat(int(1, 6)) : '';
      out += `.${zeros}${run(int(0, 25), '0123456789')}`;
    }
  }
  const hh = sometimes(0.1, () => pick([24, 25, 99]), () => int(0, 23));
  const mm = sometimes(0.1, () => pick([60, 99]), () => int(0, 59));
  out += pick([
    () => 'Z',
    () => 'Z',
    () => 'z',
    () => `${pick(['+', '-'])}${pad(hh, 2)}:${pad(mm, 2)}`,
    () => `${pick(['+', '-'])}${pad(hh, 2)}${pad(mm, 2)}`,
    () => `${pick(['+', '-'])}${pad(hh, 2)}`,
    () => '',
    () => pick([' Z', ' GMT', 'UTC', '+00:00Z']),
  ])();
  return chance(0.1) ? mutate(out) : out;
}

function mutate(text) {
  return pick([
    () => ` ${text}`,
    () => `${text} `,
    () => `${text}x`,
    () => text.replace('.', ','),
    () => text.slice(0, int(0, text.length)),
    () => text.replace(/\d(?=\D|$)/, ''),
    () => `${text}0`,
  ])();
}

function legacyText() {
  const ms = int(-2e12, 4e12);
  return pick([
    () => new Date(ms).toUTCString(),
    () => new Date(ms).toISOString(),
    () => new Date(ms).toISOString().replace('T', ' '),
    () => new Date(ms).toISOString().replace('Z', ''),
    () => new Date(ms).toISOString().slice(0, 16),
    () => `${pick(['Jan', 'Feb', 'Sep', 'Dec'])} ${int(1, 31)} ${int(1900, 2100)}`,
    () => `${int(1900, 2100)}/${pad(int(1, 12), 2)}/${pad(int(1, 28), 2)}`,
    () => String(ms),
    () => text(3),
    () => '',
  ])();
}

function edgeText() {
  return pick([
    '+275760-09-13T00:00:00Z', '+275760-09-13T00:00:00.001Z', '+275760-09-13T00:00:00-00:01',
    '+275760-09-12T23:59:59+00:01', '-271821-04-20T00:00:00Z', '-271821-04-19T23:59:59.999Z',
    '-271821-04-20T00:00:00+00:01', '-271821-04-20T00:01:00+00:01', '2024-02-29', '2023-02-29',
    '1900-02-29', '2000-02-29', '2100-02-29', '2024-02-29T23:59:59.999Z', '2024-02-29 12:00:00+14:00',
    '2026-09-09T24:00:00.000Z', '2026-09-09T24:00:00.001Z', '1969-12-31T23:59:59.999Z',
    '1970-01-01T00:00:00.000+00:00', '0000-01-01T00:00:00Z', '0099-12-31T23:59:59.999Z',
  ]);
}

const anyStamp = () =>
  pick([stampText, stampText, stampText, legacyText, edgeText])();

/* ------------------------------------------------------------------ *
 * The cases, and what the TypeScript says about each
 * ------------------------------------------------------------------ */

const PLATFORMS = ['win32', 'linux'];
const wireOptions = (c) => ({ home: c.home, task: c.task });
const quotaWindowKey = (value) => snapshot.toWireQuotaWindow({ key: value, state: 'ok' }).key;

/** `codex-rollout.ts`'s private `stamp()`, verbatim. */
function codexStamp(value) {
  if (typeof value !== 'string' || value.length === 0) return undefined;
  const ms = Date.parse(value);
  return Number.isFinite(ms) ? ms : undefined;
}
const stampValue = () =>
  pick([
    anyStamp,
    anyStamp,
    anyStamp,
    () => `${new Date(int(0, 4e12)).toISOString().slice(0, 20)}${run(int(170, 260), '0123456789')}Z`,
    () => int(0, 4e12),
    () => null,
    () => '',
  ])();

const OPS = {
  date: {
    count: 6000,
    make: () => ({ text: anyStamp() }),
    boundary: (c) => c.text,
    ts: (c) => {
      const ms = Date.parse(c.text);
      return Number.isFinite(ms) ? ms : null;
    },
  },
  'codex-stamp': {
    count: 1000,
    make: () => ({ value: stampValue() }),
    boundary: (c) => (typeof c.value === 'string' && c.value.length > 0 ? c.value : undefined),
    ts: (c) => codexStamp(c.value) ?? null,
  },
  'read-stamp': {
    count: 1000,
    make: () => ({ value: stampValue() }),
    boundary: (c) =>
      typeof c.value === 'string' && c.value.length > 0 ? c.value.slice(0, 200) : undefined,
    ts: (c) => core.readStamp(c.value) ?? null,
  },
  'resets-at': {
    count: 1000,
    make: () => ({
      value: pick([
        () => int(0, 2e9),
        () => int(1e12 - 5, 1e12 + 5),
        () => int(0, 4e12),
        () => rnd() * 2e9,
        () => pick([0, -1, -0.5, 1e12, 1e12 + 0.5, 2 ** 53, 1e300, 0.001]),
        () => String(int(0, 2e9)),
        () => null,
      ])(),
    }),
    ts: (c) => core.readResetsAt(c.value) ?? null,
  },
  slug: {
    count: 2000,
    make: () => ({
      cwd: chance(0.3) ? around(200) : chance(0.5) ? homeIn(pick(HOMES)) + text(8) : text(30),
      platform: pick(PLATFORMS),
    }),
    ts: (c) => [
      core.projectSlugFor(c.cwd, c.platform),
      core.projectSlugIsTruncated(c.cwd, c.platform),
      core.projectSlugHash(c.cwd),
    ],
  },
  display: {
    count: 500,
    make: () => {
      const home = pick(HOMES);
      const platform = pick(PLATFORMS);
      const slug = chance(0.6)
        ? core.projectSlugFor(homeIn(home) + pick(['', '/proj', '\\x\\y', run(3)]), platform)
        : text(6);
      return { slug, home, platform };
    },
    ts: (c) => core.projectDisplayFor(c.slug, c.home, c.platform),
  },
  redact: {
    count: 3000,
    make: () => {
      const home = pick(HOMES);
      const c = { value: anyText(home), home, prose: chance(0.5) };
      const head = pick([undefined, undefined, 80, 300, 0, 1, int(2, 120)]);
      if (head !== undefined) c.head = head;
      return c;
    },
    ts: (c) => redaction.redact(c.value, { home: c.home, head: c.head, prose: c.prose }),
  },
  secrets: {
    count: 1500,
    make: () => ({ value: anyText(), prose: chance(0.5) }),
    ts: (c) => redaction.redactSecrets(c.value, c.prose),
  },
  collapse: {
    count: 1500,
    make: () => {
      const home = pick(HOMES);
      return { value: anyText(home), home, anywhere: chance(0.5) };
    },
    ts: (c) =>
      c.anywhere
        ? redaction.collapseHomeAnywhere(c.value, c.home)
        : redaction.collapseHome(c.value, c.home),
  },
  clean: {
    count: 2000,
    make: () => ({ raw: anyText() }),
    ts: (c) => core.cleanTaskText(c.raw) ?? null,
  },
  strip: {
    count: 1000,
    make: () => ({ raw: anyText() }),
    ts: (c) => core.stripHarnessText(c.raw),
  },
  extract: {
    count: 1000,
    make: () => ({ message: message() }),
    ts: (c) => core.extractTaskText(c.message) ?? null,
  },
  clip: {
    count: 1000,
    make: () => ({ value: pick([() => around(80), () => anyText()])() }),
    ts: (c) => quotaWindowKey(c.value),
  },
  number: {
    count: 2000,
    make: () => ({ value: number() }),
    ts: (c) => JSON.stringify(c.value),
  },
  state: {
    count: 1500,
    wire: true,
    make: () => {
      const home = pick(HOMES);
      return { snapshot: stateSnapshot(home), home, task: chance(0.5) };
    },
    ts: (c) => snapshot.toWireState(c.snapshot, wireOptions(c)),
  },
  ended: {
    count: 500,
    wire: true,
    make: () => {
      const home = pick(HOMES);
      const ended = { id: run(10), at: number() };
      if (chance(0.6)) ended.name = anyText(home);
      if (chance(0.6)) ended.cwd = homeIn(home) + pick(['', '/proj', '\\proj']);
      return { ended, home, task: chance(0.5) };
    },
    ts: (c) => snapshot.toWireSessionEnded(c.ended, wireOptions(c)),
  },
  history: {
    count: 500,
    wire: true,
    make: () => {
      const home = pick(HOMES);
      return { history: history(home), home, task: chance(0.5) };
    },
    ts: (c) => snapshot.toWireHistory(c.history, wireOptions(c)),
  },
  page: {
    count: 300,
    wire: true,
    make: () => {
      const home = pick(HOMES);
      const page = {
        generatedAt: number(),
        total: count(),
        offset: count(),
        sessions: Array.from({ length: int(0, 4) }, () => summary(home)),
        projects: Array.from({ length: int(0, 3) }, () => anyText(home)),
        listMs: number(),
        warnings: count(),
      };
      if (chance(0.5)) page.nextOffset = count();
      return { page, home, task: chance(0.5) };
    },
    ts: (c) => snapshot.toWireHistoryPage(c.page, wireOptions(c)),
  },
  ids: {
    count: 200,
    wire: true,
    make: () => ({
      ids: {
        generatedAt: number(),
        sessionIds: Array.from({ length: int(0, 5) }, () => run(10)),
        total: count(),
        listMs: number(),
        warnings: count(),
      },
    }),
    // `http.ts`'s `/api/history/ids` body, field for field.
    ts: (c) => ({
      generatedAt: c.ids.generatedAt,
      sessionIds: c.ids.sessionIds,
      total: c.ids.total,
      listMs: c.ids.listMs,
      warnings: c.ids.warnings,
    }),
  },
};

// Lane A: its ops join the table; its generated directories go when the run does.
const laneAOps = laneA({ int, pick, chance, maybe, run, anyText, around, number, count, anyStamp, STAMP_SUPPORTED, core, snapshot });
Object.assign(OPS, laneAOps.ops);
process.on('exit', () => laneAOps.cleanup());

/** Lone surrogates become U+FFFD, the crate's representation rule. */
function wellFormed(value, mark) {
  if (typeof value === 'string') {
    if (value.isWellFormed()) return value;
    mark.changed = true;
    return value.toWellFormed();
  }
  if (Array.isArray(value)) return value.map((item) => wellFormed(item, mark));
  if (value !== null && typeof value === 'object') {
    const out = {};
    for (const [key, item] of Object.entries(value)) out[key] = wellFormed(item, mark);
    return out;
  }
  return value;
}

const cases = [];
for (const [op, spec] of Object.entries(OPS)) {
  const n = Math.max(1, Math.round(spec.count * SCALE));
  for (let i = 0; i < n; i += 1) cases.push({ op, ...spec.make() });
}

/*
 * Two TypeScript answers per case. The first is for the input exactly as generated, lone
 * surrogates included. The second is for the input with the representation rule already
 * applied, which is what the Rust side actually receives: `json::parse_lossy` reads a lone
 * surrogate escape as U+FFFD. The two differ only where a function looks at the code
 * unit's *value* — the slug hash does — and the cases that need the second answer are
 * counted in their own column rather than hidden.
 */
const shape = (spec, out) => {
  const mark = { changed: false };
  const fixed = wellFormed(out, mark);
  let value = spec.wire ? JSON.stringify(fixed) : fixed;
  // Lane A: `mixed` is exact wire text plus values compared with keys sorted.
  if (spec.mixed) value = { wire: JSON.stringify(fixed.wire), meta: canonical(fixed.meta) };
  else if (spec.canonical) value = canonical(fixed);
  return { value, lone: mark.changed };
};
const answer = (spec, c) => shape(spec, spec.ts(c));
/** How the Rust answer is laid out before it is compared (lane A's sorted keys). */
const normalize = (spec, out) =>
  spec.mixed ? { wire: out?.wire, meta: canonical(out?.meta) } : spec.canonical ? canonical(out) : out;
await laneAOps.settle(cases);
let stampsInside = 0;
let stampsInsideValid = 0;
const expected = cases.map((c) => {
  const spec = OPS[c.op];
  // Lane A: a case the port answers differently by design is compared with that answer.
  if (spec.decide !== undefined) {
    const decided = spec.decide(c, spec.ts(c));
    if (decided !== undefined) return { ...shape(spec, decided), decided: true };
  }
  const raw = answer(spec, c);
  // A time stamp outside the documented boundary must be refused, whatever V8 says; the
  // ones V8 would have read are counted, so the boundary's cost is visible.
  const subject = spec.boundary?.(c);
  if (subject !== undefined && !STAMP_SUPPORTED.test(subject)) {
    return { value: null, lone: false, refused: raw.value !== null };
  }
  if (subject !== undefined) {
    stampsInside += 1;
    if (raw.value !== null) stampsInsideValid += 1;
  }
  const inputMark = { changed: false };
  const wellFormedCase = wellFormed(c, inputMark);
  return { ...raw, ruled: inputMark.changed ? answer(spec, wellFormedCase).value : undefined };
});

/* ------------------------------------------------------------------ *
 * The Rust side, in one batch
 * ------------------------------------------------------------------ */

const input = `${cases.map((c) => JSON.stringify(c)).join('\n')}\n`;
const rust = spawnSync(
  'cargo',
  ['run', '-q', '-p', 'nazar-core', '--example', 'oracle', '--features', 'deserialize'],
  { cwd: root, input, encoding: 'utf8', maxBuffer: 1 << 30 },
);
if (rust.status !== 0) {
  process.stderr.write(rust.stderr);
  process.stderr.write(`\nthe Rust oracle failed (exit ${rust.status})\n`);
  process.exit(2);
}
const answers = rust.stdout.split('\n').filter((line) => line.length > 0).map((line) => JSON.parse(line));
if (answers.length !== cases.length) {
  process.stderr.write(`expected ${cases.length} answers, got ${answers.length}\n`);
  process.exit(2);
}

/* ------------------------------------------------------------------ *
 * Compare
 * ------------------------------------------------------------------ */

const tally = new Map();
const differences = [];
cases.forEach((c, index) => {
  const row = tally.get(c.op) ?? { cases: 0, same: 0, ruled: 0, lone: 0, refused: 0, different: 0, decided: 0 };
  tally.set(c.op, row);
  row.cases += 1;
  const want = expected[index];
  const got = answers[index];
  if (want.lone) row.lone += 1;
  if (want.refused) row.refused += 1;
  if (want.decided) row.decided += 1;
  const matches = (value) =>
    got.error === undefined && JSON.stringify(normalize(OPS[c.op], got.out)) === JSON.stringify(value);
  if (matches(want.value)) {
    row.same += 1;
  } else if (want.ruled !== undefined && matches(want.ruled)) {
    row.ruled += 1;
  } else {
    row.different += 1;
    differences.push({
      index,
      op: c.op,
      case: c,
      typescript: want.value,
      rust: 'out' in got ? got.out : `error: ${got.error}`,
    });
  }
});

let total = 0;
let totalDifferent = 0;
let totalLone = 0;
let totalRuled = 0;
let totalRefused = 0;
process.stdout.write(`core differential, seed ${SEED}, scale ${SCALE}\n\n`);
process.stdout.write(
  'op            cases    same  same-on-ruled-input  different  output-had-lone-surrogate  refused-though-V8-reads-it\n',
);
for (const [op, row] of tally) {
  total += row.cases;
  totalDifferent += row.different;
  totalLone += row.lone;
  totalRuled += row.ruled;
  totalRefused += row.refused;
  process.stdout.write(
    `${op.padEnd(12)} ${String(row.cases).padStart(6)} ${String(row.same).padStart(7)} ${String(row.ruled).padStart(20)} ${String(row.different).padStart(10)} ${String(row.lone).padStart(26)} ${String(row.refused).padStart(27)}\n`,
  );
}
process.stdout.write(
  `\n${stampsInside} time stamps lie inside the documented boundary and were compared exactly (${stampsInsideValid} of them valid, the rest NaN in V8).`,
);
process.stdout.write(
  `\n${totalRefused} time stamps lie outside the documented boundary (local time, legacy forms) and V8 reads them; the port refuses them by design and must, so they count as same.\n`,
);
process.stdout.write(
  `\n${total} cases: ${total - totalDifferent - totalRuled} identical, ${totalRuled} identical once the input's lone surrogates are U+FFFD (the slug hash), ${totalDifferent} different. ${totalLone} TypeScript outputs carried a lone surrogate and were compared as U+FFFD.\n`,
);
// Lane A: cases answered by a documented decision rather than by equality.
const decided = [...tally].filter(([, row]) => row.decided > 0);
if (decided.length > 0) {
  process.stdout.write(
    `\nDecided by design (a pid no process can have is refused, crates/nazar-core/src/session_file.rs), compared with that answer and counted as same: ${decided.map(([op, row]) => `${op} ${row.decided}`).join(', ')}.\n`,
  );
}
// The generated directories live under the temporary directory; their path is not shown.
const tmp = JSON.stringify(laneAOps.root).slice(1, -1);
const shown = new Map();
for (const difference of differences) {
  const already = shown.get(difference.op) ?? 0;
  if (already >= 2) continue;
  shown.set(difference.op, already + 1);
  process.stdout.write(`\n#${difference.index} ${difference.op}\n  case: ${JSON.stringify(difference.case).replaceAll(tmp, '<tmp>').slice(0, 600)}\n  ts:   ${JSON.stringify(difference.typescript).slice(0, 600)}\n  rust: ${JSON.stringify(difference.rust).slice(0, 600)}\n`);
}
process.exit(totalDifferent === 0 ? 0 : 1);
