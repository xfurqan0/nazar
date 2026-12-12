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
/* ------------------------------------------------------------------ *
 * Lane B: the other sources (codex_rollout, statusline_captures, limits_file, quota,
 * project_settings). Pure ops join the batch as `b-…`; readers driven across passes run
 * in a second, live oracle (`--lane-b-live`) before the batch. `--real` instead compares
 * the two over this machine's own stores, printing hashes and counts only.
 * ------------------------------------------------------------------ */

const laneB = await (async () => {
  const fs = await import('node:fs');
  const os = await import('node:os');
  const crypto = await import('node:crypto');
  const { spawn } = await import('node:child_process');

  /** Object keys sorted, `undefined` dropped: the oracle writes the same form. */
  const canon = (value) => {
    if (Array.isArray(value)) return value.map(canon);
    if (value instanceof Map) return canon([...value.entries()]);
    if (value !== null && typeof value === 'object') {
      const out = {};
      for (const key of Object.keys(value).sort()) {
        if (value[key] !== undefined) out[key] = canon(value[key]);
      }
      return out;
    }
    return value;
  };
  const wireText = (value) => JSON.stringify(wellFormed(value, { changed: false }));

  /* ---- generators ---- */

  // Thread ids avoid `i` and `I`: `localeCompare` on a Turkish machine sorts `I` as dotless
  // `ı`, and the port's fixed collation is the English one (`codex_rollout::collate`).
  const ID_ALPHABET = '0123456789abcdefghjklmnopqrstuvwxyzABCDEFGHJKLMNOPQRSTUVWXYZ-_';
  const uuid = () =>
    [8, 4, 4, 4, 12].map((n) => run(n, chance(0.85) ? '0123456789abcdef' : '0123456789abcdefABCDEF')).join('-');
  const threadId = () => pick([uuid, uuid, uuid, () => run(int(1, 40), ID_ALPHABET)])();
  const anything = () =>
    pick([() => null, () => int(-5, 5), () => true, () => [], () => ({}), () => anyText(), number])();
  const wrong = (make, p = 0.1) => (chance(p) ? anything() : make());
  /** Drops each undefined or, sometimes, present key, so fields go missing. The keys that
   * decide what a record is (`type`, `role`, the versions, `configured`, `state`) go
   * missing far less often, or almost nothing would be read. */
  const RARELY_DROPPED = new Set(['type', 'role', 'schemaVersion', 'sessionId', 'configured', 'state', 'statusLine', 'payload']);
  const fields = (record, drop = 0.15) => {
    const out = {};
    for (const [key, value] of Object.entries(record)) {
      if (value === undefined || chance(RARELY_DROPPED.has(key) ? 0.02 : drop)) continue;
      out[key] = value;
    }
    return out;
  };
  const VERSIONS = [1, 1, 1, 1, 1, 1, 1, 1, 1.0, 2, 0, '1', 1.5, null];
  /** A time stamp inside the boundary `date.rs` documents, or one V8 cannot read either. */
  const safeStamp = (cut) => {
    for (;;) {
      const value = stampValue();
      if (typeof value !== 'string' || value.length === 0) return value;
      const subject = cut ? value.slice(0, 200) : value;
      if (STAMP_SUPPORTED.test(subject) || Number.isNaN(Date.parse(subject))) return value;
    }
  };
  const tokenCount = () => pick([() => int(0, 1e6), number, () => -int(1, 100), () => pick(['5', null, 1e308, -1e308])])();
  const usage = () =>
    wrong(() =>
      fields({
        input_tokens: tokenCount(),
        cached_input_tokens: tokenCount(),
        cache_write_input_tokens: tokenCount(),
        output_tokens: tokenCount(),
        total_tokens: tokenCount(),
      }, 0.3),
    );
  const shortText = () => pick([() => label(), () => anyText(), () => 'x'.repeat(int(195, 205)), () => ''])();
  const userText = () =>
    pick([
      () => anyText(),
      () => `<environment_context>${anyText()}</environment_context>${chance(0.5) ? anyText() : ''}`,
      () => `<user_instructions>${run(8)}`,
      () => 'task placeholder',
    ])();

  /** A human turn as Codex writes one: the only record that can carry prose. */
  const userTurn = () => ({
    type: 'response_item',
    payload: fields({
      type: 'message',
      role: 'user',
      content: Array.from({ length: int(1, 3) }, () =>
        pick([() => ({ type: 'input_text', text: userText() }), () => ({ type: 'input_image', image_url: '[redacted]' })])(),
      ),
    }),
  });

  /** One rollout record, shaped like the ones Codex writes, fields missing or mistyped. */
  function codexRecord(ids) {
    const someId = () => (ids.length > 0 && chance(0.7) ? pick(ids) : threadId());
    const at = safeStamp(false);
    const event = (payload) => ({ type: 'event_msg', payload });
    const item = (payload) => ({ type: 'response_item', payload });
    const record = chance(0.1) ? userTurn() : pick([
      () => ({
        type: 'session_meta',
        payload: wrong(() =>
          fields({
            id: wrong(someId),
            timestamp: safeStamp(false),
            cwd: wrong(() => pick(['/proj/demo', anyText()])),
            originator: 'codex_cli_rs',
            cli_version: wrong(shortText),
            source: pick([
              'exec', 'vscode', '', () => anyText(), 3, null,
              { subagent: { thread_spawn: fields({ parent_thread_id: wrong(someId), depth: 1 }) } },
              { subagent: 1 }, { other: 1 }, [],
            ].map((v) => (typeof v === 'function' ? v : () => v)))(),
            parent_thread_id: chance(0.3) ? wrong(someId) : undefined,
            base_instructions: pick([
              () => ({ text: '[redacted]', provenance: fields({ type: 'model', model: wrong(shortText) }) }),
              () => ({ provenance: 'x' }), () => null, () => 'str',
            ])(),
          }),
        ),
      }),
      () => ({
        type: 'turn_context',
        payload: wrong(() =>
          fields({
            turn_id: wrong(uuid), cwd: wrong(() => pick(['/proj/demo', anyText()])),
            model: wrong(shortText), effort: wrong(() => pick(['high', 'low', shortText()])),
            approval_policy: 'on-request',
          }),
        ),
      }),
      () => ({ type: 'token_usage_record', payload: wrong(() => fields({ thread_token_usage: usage(), usage: usage() })) }),
      () => event(wrong(() => fields({ type: 'task_started', turn_id: wrong(uuid) }))),
      () => event(wrong(() => fields({ type: pick(['task_complete', 'turn_aborted']), turn_id: wrong(uuid), last_agent_message: '[redacted]' }))),
      () => event(wrong(() => fields({ type: 'token_count', info: wrong(() => fields({ total_token_usage: usage(), last_token_usage: usage() })) }))),
      () => event(wrong(() => fields({ type: 'thread_settings_applied', thread_settings: wrong(() => fields({ cwd: wrong(anyText), model: wrong(shortText), reasoning_effort: wrong(shortText) })) }))),
      () =>
        event(
          wrong(() =>
            fields({
              type: 'item_completed',
              item: wrong(() =>
                fields({
                  type: pick(['CommandExecution', 'FileChange', 'McpToolCall', 'McpToolCall', 'Extension', 'CollabAgentToolCall', 'ImageView', 'Reasoning', 'AgentMessage', 'SubAgentActivity', 3, null]),
                  tool: wrong(shortText), command: ['[redacted]'], stdout: '[redacted]',
                }),
              ),
            }),
          ),
        ),
      () => event(fields({ type: pick(['agent_message', 'exec_command_begin', 7]), message: '[redacted]' })),
      () => item(wrong(() => fields({ type: pick(['custom_tool_call', 'function_call']), name: wrong(() => pick(['exec', 'shell', shortText()])), input: '[redacted]', arguments: '[redacted]' }))),
      () => item(wrong(() => fields({ type: pick(['custom_tool_call_output', 'function_call_output']), output: '[redacted]' }))),
      () =>
        item(
          wrong(() =>
            fields({
              type: 'message',
              role: pick(['user', 'user', 'assistant', 'developer', 5]),
              content: wrong(() =>
                Array.from({ length: int(0, 3) }, () =>
                  pick([
                    () => ({ type: 'input_text', text: userText() }),
                    () => ({ type: 'input_text', text: 7 }),
                    () => ({ type: 'input_image', image_url: '[redacted]' }),
                    () => ({ type: 'output_text', text: '[redacted]' }),
                    () => userText(),
                    () => null,
                  ])(),
                ),
              ),
            }),
          ),
        ),
      () => item(fields({ type: pick(['reasoning', 'web_search_call', null]), summary: [{ type: 'summary_text', text: '[redacted]' }] })),
      () => ({ type: pick(['compacted', 'unknown', 5, null]), payload: anything() }),
    ])();
    if (at !== undefined && chance(0.92)) record.timestamp = at;
    if (chance(0.05)) delete record.payload;
    return record;
  }

  /** One line of a rollout: almost always JSON, sometimes the garbage a tailer can hand over. */
  function codexLine(ids) {
    const text = JSON.stringify(codexRecord(ids));
    return pick([
      () => text, () => text, () => text, () => text, () => text, () => text,
      () => text.slice(0, int(0, text.length)),
      () => pick(['', '{', 'null', '[]', '"a string"', '{"payload":1}', '1e400', `{"type":"session_meta","payload":${'['.repeat(140)}`]),
    ])();
  }

  const rateWindow = () =>
    wrong(() =>
      fields({
        used_percentage: pick([() => int(0, 100), number, () => -1, () => '5', () => null])(),
        resets_at: pick([() => int(0, 2e9), () => int(1e12 - 5, 1e12 + 5), () => 0, () => -1, () => rnd() * 2e9, () => '1', () => 2 ** 53])(),
      }),
    );
  function captureDoc(sessionId) {
    return fields({
      schemaVersion: pick(VERSIONS),
      sessionId: wrong(() => sessionId ?? pick([uuid(), uuid(), '', anyText()]), 0.05),
      wrapper: wrong(shortText),
      updatedAt: safeStamp(true),
      payload: wrong(() =>
        fields({
          session_id: sessionId,
          cwd: 'NAZAR-SENTINEL-cwd',
          transcript_path: 'NAZAR-SENTINEL-transcript',
          model: wrong(() => fields({ id: wrong(shortText), display_name: wrong(shortText) })),
          effort: wrong(() => fields({ level: wrong(() => pick(['high', 'medium', shortText()])) })),
          cost: wrong(() => fields({ total_cost_usd: pick([number, () => -1, () => '1', () => 9.60050075])() })),
          context_window: wrong(() =>
            fields({ total_input_tokens: tokenCount(), context_window_size: tokenCount(), used_percentage: pick([number, () => -0.5, () => 16])() }),
          ),
          rate_limits: wrong(() => fields({ five_hour: rateWindow(), seven_day: rateWindow(), spend_limit: rateWindow() })),
        }),
      ),
    }, 0.08);
  }
  const captureText = (sessionId) => {
    const text = JSON.stringify(captureDoc(sessionId));
    return chance(0.1) ? pick(['', '{', 'null', '[]', text.slice(0, int(0, text.length)), `\ufeff${text}`]) : text;
  };

  /** A JSON object written as text, so a key can appear twice. */
  const objectText = (entries) => `{${entries.map(([k, v]) => `${JSON.stringify(k)}:${typeof v === 'string' && v.startsWith('\u0000raw:') ? v.slice(5) : JSON.stringify(v)}`).join(',')}}`;
  const raw = (text) => `\u0000raw:${text}`;
  const providerKey = () => pick(['claude', 'codex', 'claude', '0', '2', '10', '01', '4294967295', run(int(1, 6)), anyText()]);
  const windowKey = () => pick(['five_hour', 'seven_day', 'seven_day_fable', 'primary', 'secondary', '1', '0', run(int(1, 6)), anyText()]);
  function limitsWindow() {
    return fields({
      state: pick(['ok', 'ok', 'ok', 'ok', 'stale', 'error', '', 'degraded', 3, undefined, () => anyText()].map((v) => (typeof v === 'function' ? v() : v))),
      percent: pick([() => int(0, 100), () => rnd() * 100, () => -1, () => 100, () => 100.0001, () => -0, () => 1e308, () => '5', () => null])(),
      resetsAt: safeStamp(true),
      windowMinutes: pick([300, 10080, 0, -5, 1e9, '300', null, 0.5, 43200]),
      error: wrong(shortText),
      model: wrong(shortText),
      detailed: pick([true, false, 'true', 1, undefined]),
    });
  }
  function limitsText() {
    const providers = Array.from({ length: int(0, 4) }, () => [
      providerKey(),
      wrong(() =>
        raw(
          objectText(
            Object.entries(
              fields({
                configured: pick([true, true, true, true, false, 'true', null, undefined]),
                plan: wrong(shortText),
                source: wrong(() => pick(['endpoint', 'rollout', 'statusline', shortText()])),
                sourceAt: safeStamp(true),
                binding: wrong(shortText),
              }),
            ).concat(
              chance(0.9)
                ? [['windows', wrong(() => raw(objectText(Array.from({ length: int(0, 4) }, () => [windowKey(), wrong(limitsWindow)]))))]]
                : [],
            ),
          ),
        ),
        0.05,
      ),
    ]);
    const top = Object.entries(
      fields({
        schemaVersion: pick([...VERSIONS, 1e308]),
        updatedAt: safeStamp(true),
      }, 0.05),
    ).concat(chance(0.95) ? [['providers', chance(0.95) ? raw(objectText(providers)) : anything()]] : []);
    const text = objectText(top);
    return chance(0.08) ? pick(['', '{ half', '[]', 'null', `\ufeff${text}`, text.slice(0, int(0, text.length))]) : text;
  }

  const WRAPPER = 'nazar-statusline';
  const command = () =>
    pick([
      WRAPPER, `${WRAPPER} --chain`, `sh -c "${WRAPPER}"`, 'starship prompt', '', 'x'.repeat(300) + WRAPPER,
      'y'.repeat(190) + WRAPPER, () => anyText(), () => 5, () => null,
    ].map((v) => (typeof v === 'function' ? v : () => v)))();
  function settingsText() {
    const doc = fields({
      statusLine: pick([
        () => fields({ type: 'command', command: command() }),
        () => ({ command: command() }), () => command(), () => null, () => [], () => ({}), () => 7,
      ])(),
      permissions: { allow: ['Bash(NAZAR-SENTINEL)'] },
      env: { SECRET: 'NAZAR-SENTINEL' },
    }, 0.2);
    const text = JSON.stringify(doc, null, chance(0.5) ? 2 : 0);
    return chance(0.1) ? pick(['', '{ "statusLine": { "comm', '[]', '"a string"', text.slice(0, int(0, text.length))]) : text;
  }

  /* ---- trees on disk ---- */

  const temps = [];
  const tempDir = (label) => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), `nazar-diff-b-${label}-`));
    temps.push(dir);
    return dir;
  };
  const cleanUp = () => {
    for (const dir of temps.splice(0)) fs.rmSync(dir, { recursive: true, force: true });
  };
  process.on('exit', cleanUp);
  const setMtime = (file, ms) => fs.utimesSync(file, ms / 1000, ms / 1000);

  const BASE_NOW = 1_788_756_000_000;
  const age = (silence) =>
    pick([() => int(0, 5000), () => silence + int(-2000, 2000), () => int(0, 300_000), () => int(1e6, 1e8), () => -int(0, 5000)])();

  /** Rollout text for one thread: a session_meta first, usually, then a stream. */
  function rolloutText(ids, lines) {
    const out = [];
    if (chance(0.85)) out.push(JSON.stringify({ timestamp: safeStamp(false), type: 'session_meta', payload: { id: ids[0], timestamp: safeStamp(false), cwd: chance(0.8) ? '/proj/demo' : anyText(), cli_version: '0.0.0', source: pick(['exec', 'vscode', { subagent: { thread_spawn: { parent_thread_id: pick(ids) } } }]), base_instructions: { text: '[redacted]', provenance: { model: 'gpt-0-demo' } } } }));
    for (let i = 0; i < lines; i += 1) out.push(codexLine(ids));
    const eol = chance(0.15) ? '\r\n' : '\n';
    let text = out.join(eol);
    if (chance(0.8)) text += eol;
    if (chance(0.05)) text = `\ufeff${text}`;
    return text;
  }

  /** A Codex home: `sessions/<y>/<m>/<d>/rollout-*` plus locks, mtimes around the silence. */
  function codexStore(silence, now) {
    const root = tempDir('codex');
    const sessionsDir = path.join(root, 'sessions');
    const locksDir = path.join(root, 'thread-writer-locks');
    const threads = Array.from({ length: int(1, 6) }, threadId);
    const files = [];
    if (chance(0.92)) {
      fs.mkdirSync(sessionsDir);
      if (chance(0.1)) fs.writeFileSync(path.join(sessionsDir, 'notes.txt'), 'x');
      for (const year of [...new Set(Array.from({ length: int(1, 3) }, () => pick(['2025', '2026', '2027', 'notes', '0999'])))]) {
        const yearDir = path.join(sessionsDir, year);
        fs.mkdirSync(yearDir);
        for (const month of [...new Set(Array.from({ length: int(0, 3) }, () => pick(['01', '09', '10', '12', 'x'])))]) {
          const monthDir = path.join(yearDir, month);
          fs.mkdirSync(monthDir);
          if (chance(0.1)) fs.writeFileSync(path.join(monthDir, 'stray'), 'a file where a day should be');
          for (const day of [...new Set(Array.from({ length: int(0, 5) }, () => String(int(1, 31)).padStart(2, '0')))]) {
            const dayDir = path.join(monthDir, day);
            fs.mkdirSync(dayDir);
            for (let n = int(0, 4); n > 0; n -= 1) {
              const own = pick(threads);
              const other = pick(threads);
              const name = pick([
                () => `rollout-2026-09-09T04-00-0${int(0, 9)}-${own}.jsonl`,
                () => `rollout-2026-09-09T04-00-0${int(0, 9)}-${other}_${own}.jsonl`,
                () => `rollout-2026-09-09T04-00-0${int(0, 9)}-${own}.jsonl.zst`,
                () => `rollout-${run(int(1, 8))}.jsonl`,
                () => `notes-${run(4)}.jsonl`,
              ])();
              const file = path.join(dayDir, name);
              if (fs.existsSync(file)) continue;
              fs.writeFileSync(file, rolloutText([chance(0.85) ? own : threadId(), ...threads], int(0, 25)));
              setMtime(file, now - age(silence));
              files.push({ file, ids: [own, ...threads] });
            }
          }
        }
      }
    }
    if (chance(0.88)) {
      fs.mkdirSync(locksDir);
      for (const id of threads) if (chance(0.5)) fs.writeFileSync(path.join(locksDir, `${id}.lock`), '');
      if (chance(0.3)) fs.writeFileSync(path.join(locksDir, '.coordination.lock'), '');
      if (chance(0.1)) fs.writeFileSync(path.join(locksDir, 'stray.txt'), '');
    }
    return { root, sessionsDir, locksDir, threads, files };
  }

  /* ---- what the TypeScript says ---- */

  const views = (sessions) =>
    sessions.map((session) => ({
      ...session,
      roots: [],
      orphans: [],
      treeRead: true,
      ...(session.lastWriteAt === undefined ? {} : { transcriptAt: session.lastWriteAt }),
    }));
  const codexPass = (codex, now, home) => {
    const sessions = codex.snapshot();
    return {
      scan: codex.scan(),
      sessions: [...sessions],
      wire: wireText(snapshot.toWireState({ generatedAt: now, sessions: views(sessions), commandAvailable: false, warnings: 0 }, { home, task: true })),
    };
  };
  const captureScan = (scan) => ({
    configured: scan.configured,
    warnings: scan.warnings,
    newestAt: scan.newestAt,
    captures: [...scan.captures.entries()],
    newest: core.newestCapture(scan)?.sessionId,
  });
  const quotaAnswer = (quota) =>
    quota === undefined ? null : { raw: quota, wire: wireText(snapshot.toWireQuota(quota)) };
  const codexOptions = (c, now) => ({
    sessionsDir: c.sessionsDir,
    locksDir: c.locksDir,
    watch: false,
    ...(c.days === undefined ? {} : { days: c.days }),
    ...(c.silenceMs === undefined ? {} : { silenceMs: c.silenceMs }),
    taskText: c.task,
    now,
  });

  const ops = {
    'b-codex-line': {
      count: 6000,
      make: () => {
        const ids = Array.from({ length: int(0, 3) }, threadId);
        return { raw: codexLine(ids), task: chance(0.5) };
      },
      ts: (c) => canon(core.extractCodexLine(c.raw, { taskText: c.task }) ?? null),
    },
    'b-capture': {
      count: 3000,
      make: () => {
        const c = { raw: captureText() };
        if (chance(0.7)) c.fileAt = pick([BASE_NOW + rnd() * 1e6, 0, -1, 1.5]);
        return c;
      },
      ts: (c) => canon(core.parseStatuslineCapture(c.raw, c.fileAt) ?? null),
    },
    'b-limits': {
      count: 3000,
      make: () => ({ raw: limitsText() }),
      ts: (c) => canon(core.parseLimitsDocument(c.raw)),
    },
    'b-binding': {
      count: 1500,
      make: () => ({
        windows: Array.from({ length: int(0, 5) }, () => {
          const w = { key: pick(['a', 'b', 'five_hour', 'seven_day', 'A', '\u{1F4CA}', 'é', run(int(0, 3))]), state: 'ok' };
          if (chance(0.8)) w.percent = pick([10, 40, 40, 0, 100, rnd() * 100, -0]);
          if (chance(0.7)) w.windowMinutes = pick([300, 10080, 300, 0.5, 1e9]);
          return w;
        }),
      }),
      ts: (c) => canon(core.bindingWindow(c.windows) ?? null),
    },
    'b-quota': {
      count: 2000,
      make: () => {
        const c = { capturesConfigured: chance(0.8) };
        if (chance(0.6)) c.limits = limitsText();
        if (chance(0.5)) c.fileAt = BASE_NOW - int(0, 1e6);
        const ids = Array.from({ length: int(1, 3) }, uuid);
        c.captures = Array.from({ length: int(0, 4) }, () => [captureText(pick(ids)), chance(0.6) ? BASE_NOW - int(0, 1e6) : null]);
        return c;
      },
      ts: (c) => {
        let limits = { configured: false };
        if (c.limits !== undefined) {
          const parsed = core.parseLimitsDocument(c.limits);
          limits = { configured: true, ...('error' in parsed ? { error: parsed.error } : { document: parsed.document }), ...(c.fileAt === undefined ? {} : { fileAt: c.fileAt }) };
        }
        const captures = new Map();
        for (const [text, fileAt] of c.captures) {
          const capture = core.parseStatuslineCapture(text, fileAt ?? undefined);
          if (capture !== undefined) captures.set(capture.sessionId, capture);
        }
        return canon(quotaAnswer(core.selectQuota(limits, { configured: c.capturesConfigured, captures, warnings: 0 })));
      },
    },
    'b-status-line': {
      count: 2000,
      make: () => ({ raw: settingsText(), file: pick(['f', 'C:\\proj\\.claude\\settings.json', '/proj/.claude/settings.local.json']) }),
      ts: (c) => canon(core.statusLineOf(c.raw, c.file) ?? null),
    },
    'b-project': {
      count: 300,
      make: () => {
        const cwd = tempDir('project');
        if (chance(0.85)) {
          fs.mkdirSync(path.join(cwd, '.claude'));
          for (const name of ['settings.json', 'settings.local.json']) {
            const target = path.join(cwd, '.claude', name);
            if (chance(0.1)) fs.mkdirSync(target);
            else if (chance(0.7)) fs.writeFileSync(target, settingsText());
          }
        }
        return { cwd };
      },
      ts: async (c) => canon(await core.readProjectStatusLines(c.cwd)),
    },
    'b-captures-dir': {
      count: 300,
      make: () => {
        const dir = tempDir('captures');
        if (chance(0.1)) return { dir: path.join(dir, 'absent') };
        const ids = Array.from({ length: int(1, 4) }, uuid);
        for (let n = int(0, 6); n > 0; n -= 1) {
          const id = pick(ids);
          const name = pick([`${id}.json`, `${id}.json`, `copy-${id}.json`, 'chain.json', 'notes.txt', `${run(4)}.json`]);
          const file = path.join(dir, name);
          if (fs.existsSync(file)) continue;
          if (chance(0.05)) {
            fs.mkdirSync(file);
            continue;
          }
          fs.writeFileSync(file, captureText(chance(0.8) ? id : undefined));
          setMtime(file, BASE_NOW - int(0, 1e7) + rnd());
        }
        return { dir };
      },
      ts: async (c) => canon(captureScan(await core.readCapturesDir(c.dir))),
    },
    'b-limits-file': {
      count: 300,
      make: () => {
        const dir = tempDir('limits');
        const file = path.join(dir, 'limits.json');
        if (chance(0.1)) fs.mkdirSync(file);
        else if (chance(0.9)) {
          fs.writeFileSync(file, limitsText());
          setMtime(file, BASE_NOW - int(0, 1e7) + rnd());
        }
        return { file };
      },
      ts: async (c) => canon(await core.readLimitsFile(c.file)),
    },
    'b-codex-store': {
      count: 600,
      make: () => {
        const silenceMs = pick([undefined, undefined, 0, 1000, 90_000, int(0, 200_000)]);
        const now = BASE_NOW + int(0, 1e6);
        const store = codexStore(silenceMs ?? 90_000, now);
        return {
          sessionsDir: store.sessionsDir,
          locksDir: store.locksDir,
          days: pick([undefined, undefined, 0, 1, 2, 3, 7, 10]),
          silenceMs,
          task: chance(0.5),
          now,
          home: pick(HOMES),
        };
      },
      ts: async (c) => {
        const codex = new core.CodexSessions(codexOptions(c, () => c.now));
        await codex.refresh();
        return canon(codexPass(codex, c.now, c.home));
      },
    },
  };

  /** A few rollouts past the 4 MiB read cap, so a pass drains in slices. */
  const bigStores = () => {
    const out = [];
    for (let k = 0; k < Math.max(1, Math.round(2 * SCALE)); k += 1) {
      const now = BASE_NOW;
      const store = codexStore(90_000, now);
      if (store.files.length === 0 || !fs.existsSync(store.sessionsDir)) continue;
      const { file, ids } = store.files[0];
      const filler = JSON.stringify({ timestamp: '2026-09-09T04:03:00.000Z', type: 'response_item', payload: { type: 'function_call', name: 'exec', arguments: 'x'.repeat(4000) } });
      const lines = [];
      for (let size = 0; size < 9 * 1024 * 1024; size += filler.length + 1) lines.push(filler);
      lines.push(...Array.from({ length: 20 }, () => codexLine(ids)));
      fs.appendFileSync(file, `\n${lines.join('\n')}\n`);
      setMtime(file, now - 1000);
      if (fs.existsSync(store.locksDir)) fs.writeFileSync(path.join(store.locksDir, `${ids[0]}.lock`), '');
      out.push({ op: 'b-codex-store', sessionsDir: store.sessionsDir, locksDir: store.locksDir, task: true, now, home: pick(HOMES) });
    }
    return out;
  };

  /* ---- the live oracle ---- */

  function liveOracle() {
    const child = spawn(
      'cargo',
      ['run', '-q', '-p', 'nazar-core', '--example', 'oracle', '--features', 'deserialize', '--', '--lane-b-live'],
      { cwd: root, stdio: ['pipe', 'pipe', 'inherit'] },
    );
    // Split on LF alone: `readline` also breaks at U+2028 and U+2029, which a JSON string
    // may carry raw.
    const waiting = [];
    let pending = '';
    child.stdout.setEncoding('utf8');
    child.stdout.on('data', (chunk) => {
      pending += chunk;
      for (let at = pending.indexOf('\n'); at >= 0; at = pending.indexOf('\n')) {
        const line = pending.slice(0, at);
        pending = pending.slice(at + 1);
        if (line.length > 0) waiting.shift()?.(JSON.parse(line));
      }
    });
    return {
      ask: (request) =>
        new Promise((resolve) => {
          waiting.push(resolve);
          child.stdin.write(`${JSON.stringify(request)}\n`);
        }),
      close: () =>
        new Promise((resolve) => {
          child.on('close', resolve);
          child.stdin.end();
        }),
    };
  }

  const tally = { cases: 0, passes: 0, same: 0, different: 0 };
  const shown = [];
  const compare = (label, want, got) => {
    tally.passes += 1;
    const fixed = JSON.stringify(wellFormed(want, { changed: false }));
    if (got.error === undefined && JSON.stringify(got.out) === fixed) {
      tally.same += 1;
      return;
    }
    tally.different += 1;
    if (shown.length < 3) shown.push(`${label}\n  ts:   ${fixed.slice(0, 600)}\n  rust: ${JSON.stringify(got).slice(0, 600)}`);
  };

  /** Readers driven across passes while the script changes what they read. */
  async function liveScenarios(oracle) {
    const n = Math.max(1, Math.round(250 * SCALE));
    for (let s = 0; s < n; s += 1) {
      tally.cases += 1;
      const id = `s${s}`;
      const kind = pick(['codex', 'codex', 'codex', 'captures', 'limits']);
      if (kind === 'codex') {
        const silenceMs = pick([undefined, 1000, 90_000, 60_000]);
        const silence = silenceMs ?? 90_000;
        let now = BASE_NOW + int(0, 1e6);
        const store = codexStore(silence, now);
        const c = { sessionsDir: store.sessionsDir, locksDir: store.locksDir, days: pick([undefined, 2, 7]), silenceMs, task: chance(0.5) };
        let clock = now;
        const codex = new core.CodexSessions(codexOptions(c, () => clock));
        let changed = false;
        codex.on('change', () => {
          changed = true;
        });
        await oracle.ask({ op: 'codex-open', id, ...c });
        const home = pick(HOMES);
        for (let step = int(2, 6); step > 0; step -= 1) {
          const files = store.files.filter((f) => fs.existsSync(f.file));
          const target = files.length > 0 ? pick(files) : undefined;
          const mutate = pick(['append', 'append', 'rewrite', 'remove', 'touch', 'lock', 'unlock', 'add', 'none']);
          if (target !== undefined && mutate === 'append') {
            fs.appendFileSync(target.file, `${Array.from({ length: int(1, 6) }, () => codexLine(target.ids)).join('\n')}${chance(0.8) ? '\n' : ''}`);
            setMtime(target.file, now - int(0, 3000));
          } else if (target !== undefined && mutate === 'rewrite') {
            fs.writeFileSync(target.file, rolloutText(target.ids, int(0, 6)));
            setMtime(target.file, now - age(silence));
          } else if (target !== undefined && mutate === 'remove') {
            fs.rmSync(target.file);
          } else if (target !== undefined && mutate === 'touch') {
            setMtime(target.file, now - age(silence));
          } else if (mutate === 'lock' && fs.existsSync(store.locksDir)) {
            fs.writeFileSync(path.join(store.locksDir, `${pick(store.threads)}.lock`), '');
          } else if (mutate === 'unlock' && fs.existsSync(store.locksDir)) {
            for (const name of fs.readdirSync(store.locksDir)) if (chance(0.5)) fs.rmSync(path.join(store.locksDir, name));
          } else if (mutate === 'add' && files.length > 0) {
            const dayDir = path.dirname(pick(files).file);
            const own = pick(store.threads);
            const file = path.join(dayDir, `rollout-2026-09-09T05-00-0${int(0, 9)}-${own}.jsonl`);
            if (!fs.existsSync(file)) {
              fs.writeFileSync(file, rolloutText([own, ...store.threads], int(0, 8)));
              setMtime(file, now - int(0, 2000));
              store.files.push({ file, ids: [own, ...store.threads] });
            }
          }
          clock = now;
          changed = false;
          await codex.refresh();
          const want = canon({ ...codexPass(codex, now, home), changed });
          compare(`#${id} codex step ${mutate}`, want, await oracle.ask({ op: 'codex-pass', id, now, home }));
          now += pick([0, 1000, 30_000, 60_000, 91_000, 200_000]);
        }
      } else if (kind === 'captures') {
        const dir = tempDir('live-captures');
        const reader = new core.StatuslineCaptures({ dir, watch: false });
        let changed = false;
        reader.on('change', () => {
          changed = true;
        });
        await oracle.ask({ op: 'captures-open', id, dir });
        const ids = Array.from({ length: int(1, 3) }, uuid);
        let last;
        for (let step = int(2, 6); step > 0; step -= 1) {
          const sessionId = pick(ids);
          const file = path.join(dir, `${sessionId}.json`);
          const mutate = pick(['write', 'same', 'stamp', 'broken', 'remove', 'none']);
          if (mutate === 'write') fs.writeFileSync(file, (last = captureText(sessionId)));
          else if (mutate === 'same' && last !== undefined) fs.writeFileSync(file, last);
          else if (mutate === 'stamp' && last !== undefined) fs.writeFileSync(file, last.replace(/"updatedAt":"[^"]*"/, `"updatedAt":"2026-09-07T07:57:${String(int(10, 59))}Z"`));
          else if (mutate === 'broken') fs.writeFileSync(path.join(dir, `${run(4)}.json`), '{ half');
          else if (mutate === 'remove' && fs.existsSync(file)) fs.rmSync(file);
          if (fs.existsSync(file) && fs.statSync(file).isFile()) setMtime(file, BASE_NOW + int(0, 1e6) + rnd());
          changed = false;
          await reader.refresh();
          compare(`#${id} captures step ${mutate}`, canon({ changed, scan: captureScan(reader.snapshot()) }), await oracle.ask({ op: 'captures-pass', id }));
        }
      } else {
        const dir = tempDir('live-limits');
        const file = path.join(dir, 'limits.json');
        const reader = new core.LimitsWatcher({ file, watch: false });
        let changed = false;
        reader.on('change', () => {
          changed = true;
        });
        await oracle.ask({ op: 'limits-open', id, file });
        let last;
        for (let step = int(2, 6); step > 0; step -= 1) {
          const mutate = pick(['write', 'same', 'remove', 'none']);
          if (mutate === 'write') fs.writeFileSync(file, (last = limitsText()));
          else if (mutate === 'same' && last !== undefined) fs.writeFileSync(file, last);
          else if (mutate === 'remove' && fs.existsSync(file)) fs.rmSync(file);
          if (fs.existsSync(file)) setMtime(file, BASE_NOW + int(0, 1e6) + rnd());
          changed = false;
          await reader.refresh();
          compare(`#${id} limits step ${mutate}`, canon({ changed, scan: reader.snapshot() }), await oracle.ask({ op: 'limits-pass', id }));
        }
      }
      await oracle.ask({ op: 'close', id });
    }
  }

  /* ---- this machine's own stores: hashes and counts only ---- */

  async function realData(oracle) {
    const hash = (value) => crypto.createHash('sha256').update(JSON.stringify(value)).digest('hex').slice(0, 12);
    const rows = [];
    const check = async (label, tsAnswer, rustAnswer, counts) => {
      // The stores are live: a write between the two reads is retried, three times at most.
      let attempts = 0;
      let want;
      let got;
      do {
        attempts += 1;
        want = canon(wellFormed(await tsAnswer(), { changed: false }));
        got = await rustAnswer();
      } while (JSON.stringify(got.out) !== JSON.stringify(want) && attempts < 3);
      const same = got.error === undefined && JSON.stringify(got.out) === JSON.stringify(want);
      rows.push(`${label.padEnd(18)} ts ${hash(want)}  rust ${hash(got.out ?? got.error)}  ${same ? 'same' : 'DIFFERENT'}  attempts ${attempts}  ${counts(want)}`);
      return same;
    };
    const now = Date.now();
    const sessionsDir = core.codexSessionsDirPath();
    const locksDir = core.codexThreadLocksDirPath();
    let ok = true;
    ok =
      (await check(
        'codex store',
        async () => {
          const codex = new core.CodexSessions(codexOptions({ sessionsDir, locksDir, task: false }, () => now));
          await codex.refresh();
          return codexPass(codex, now, os.homedir());
        },
        () => oracle.ask({ op: 'b-live-batch', case: { op: 'b-codex-store', sessionsDir, locksDir, task: false, now, home: os.homedir() } }),
        (v) => `configured ${v.scan.configured}, rollouts ${v.scan.rollouts}, compressed ${v.scan.compressed}, locks ${v.scan.locks}, sessions ${v.scan.sessions}`,
      )) && ok;
    // Every rollout the store pass lists, line by line through the tailer and the parser,
    // task text off: events are metadata, and only their hash leaves this process.
    const rollouts = [];
    {
      const days = [];
      const dirs = (dir) => {
        try {
          return fs.readdirSync(dir, { withFileTypes: true }).filter((e) => e.isDirectory()).map((e) => e.name).sort().reverse();
        } catch {
          return [];
        }
      };
      outer: for (const y of dirs(sessionsDir))
        for (const m of dirs(path.join(sessionsDir, y)))
          for (const d of dirs(path.join(sessionsDir, y, m))) {
            days.push(path.join(sessionsDir, y, m, d));
            if (days.length >= 7) break outer;
          }
      for (const day of days)
        for (const name of fs.readdirSync(day))
          if (name.startsWith('rollout-') && name.endsWith('.jsonl')) rollouts.push(path.join(day, name));
    }
    let lines = 0;
    for (const file of rollouts) {
      const tsEvents = async () => {
        const tailer = new core.TranscriptTailer(file, { maxBytesPerRead: 4 * 1024 * 1024 });
        const events = [];
        for (;;) {
          const result = await tailer.read();
          for (const line of result.lines) events.push(core.extractCodexLine(line, { taskText: false }) ?? null);
          if (result.bytesRead === 0) break;
        }
        lines = events.length;
        return events;
      };
      ok =
        (await check(
          `rollout ${rollouts.indexOf(file) + 1}/${rollouts.length}`,
          tsEvents,
          () => oracle.ask({ op: 'b-live-batch', case: { op: 'b-codex-file-events', file } }),
          () => `lines ${lines}`,
        )) && ok;
    }
    const capturesDir = core.statuslineCapturesDir();
    ok =
      (await check(
        'captures',
        async () => captureScan(await core.readCapturesDir(capturesDir)),
        () => oracle.ask({ op: 'b-live-batch', case: { op: 'b-captures-dir', dir: capturesDir } }),
        (v) => `configured ${v.configured}, captures ${v.captures.length}, warnings ${v.warnings}`,
      )) && ok;
    const limitsFile = core.nazarLimitsPath();
    ok =
      (await check(
        'limits.json',
        async () => core.readLimitsFile(limitsFile),
        () => oracle.ask({ op: 'b-live-batch', case: { op: 'b-limits-file', file: limitsFile } }),
        (v) => `configured ${v.configured}, document ${v.document !== undefined}, providers ${v.document?.providers.length ?? 0}, error ${v.error !== undefined}`,
      )) && ok;
    process.stdout.write(`lane B against this machine's stores (hashes and counts only)\n\n${rows.join('\n')}\n`);
    return ok;
  }

  if (process.argv.includes('--real')) {
    const oracle = liveOracle();
    const ok = await realData(oracle);
    await oracle.close();
    cleanUp();
    process.exit(ok ? 0 : 1);
  }

  const oracle = liveOracle();
  await liveScenarios(oracle);
  await oracle.close();
  process.stdout.write(
    `lane B, readers across passes: ${tally.cases} scenarios, ${tally.passes} passes, ${tally.same} same, ${tally.different} different\n${shown.map((s) => `\n${s}\n`).join('')}\n`,
  );

  // The ops that read a tree on disk answer asynchronously, so their cases and the
  // TypeScript's answers are made here, and the batch below takes them in order; the trees
  // stay on disk until the Rust has read them too.
  for (const op of ['b-project', 'b-captures-dir', 'b-limits-file', 'b-codex-store']) {
    const spec = ops[op];
    const made = op === 'b-codex-store' ? bigStores() : [];
    for (let i = Math.max(1, Math.round(spec.count * SCALE)); i > 0; i -= 1) made.push({ op, ...spec.make() });
    const answers = [];
    for (const c of made) {
      c.bIndex = answers.length;
      answers.push(await spec.ts(c));
    }
    ops[op] = { count: made.length / SCALE, make: () => made.shift(), ts: (c) => answers[c.bIndex] };
    ops[op].answers = answers;
  }

  // What the cases exercise, so a zero is not a zero over nothing: a sample of the pure ops,
  // and every answer of the tree ops.
  const share = (list, test) => `${list.filter(test).length}/${list.length}`;
  const sample = (op, n = 400) => Array.from({ length: n }, () => ops[op].ts({ op, ...ops[op].make() }));
  const lines = sample('b-codex-line');
  const quotas = sample('b-quota');
  const limits = sample('b-limits');
  const stores = ops['b-codex-store'].answers;
  const dirs = ops['b-captures-dir'].answers;
  process.stdout.write(
    [
      `lane B coverage: codex lines with an event ${share(lines, (v) => v !== null)}, with task text ${share(lines, (v) => v?.taskText !== undefined)}`,
      `  captures parsed ${share(sample('b-capture'), (v) => v !== null)}, limits documents ${share(limits, (v) => v.document !== undefined)} (with a window ${share(limits, (v) => v.document?.providers.some((p) => p.windows.length > 0))})`,
      `  quota from limits.json ${share(quotas, (v) => v?.raw.source === 'limits.json')}, from a capture ${share(quotas, (v) => v?.raw.source === 'statusline')}, bindings ${share(sample('b-binding'), (v) => v !== null)}, status lines ${share(sample('b-status-line'), (v) => v !== null)}`,
      `  stores with sessions ${share(stores, (v) => v.sessions.length > 0)} (${stores.reduce((n, v) => n + v.sessions.length, 0)} sessions, ${stores.reduce((n, v) => n + v.sessions.filter((s) => s.state === 'alive').length, 0)} alive, ${stores.reduce((n, v) => n + v.sessions.filter((s) => s.status === 'busy').length, 0)} busy), configured ${share(stores, (v) => v.scan.configured)}, with compressed ${share(stores, (v) => v.scan.compressed > 0)}`,
      `  capture directories with captures ${share(dirs, (v) => v.captures.length > 0)}, with warnings ${share(dirs, (v) => v.warnings > 0)}\n\n`,
    ].join('\n'),
  );
  return { ops, different: tally.different };
})();
for (const [op, spec] of Object.entries(laneB.ops)) OPS[op] = spec;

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
  // Where the two first part, which in a long wire text is rarely inside the first 600.
  const tsText = JSON.stringify(difference.typescript) ?? '';
  const rustText = JSON.stringify(difference.rust) ?? '';
  let at = 0;
  while (at < tsText.length && tsText[at] === rustText[at]) at += 1;
  const from = Math.max(0, at - 200);
  process.stdout.write(`\n#${difference.index} ${difference.op}\n  case: ${JSON.stringify(difference.case).replaceAll(tmp, '<tmp>').slice(0, 600)}\n  ts:   ${tsText.slice(0, 600)}\n  rust: ${rustText.slice(0, 600)}\n  first difference at ${at}:\n    ts:   …${tsText.slice(from, at + 200)}\n    rust: …${rustText.slice(from, at + 200)}\n`);
}
process.exit(totalDifferent === 0 && laneB.different === 0 ? 0 : 1);
