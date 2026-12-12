// The data engine inside the application, driven end to end on Windows.
//
// It starts a `nazar-desktop.exe` hidden, over a throwaway home with stand-in data — two
// sessions whose pids are `ping` processes this script starts, a transcript with the
// subagent fixture tree, a status-line capture, a `limits.json`, a Codex rollout with its
// lock, a past session only history knows, and (debug builds) a stand-in for
// `claude agents --json` — and drives the canvas over WebView2's DevTools port. Nothing on
// this machine is read: the Claude Code, Codex and Nazar homes are all the script's, and
// PATH holds no `claude` or `codex`. No input reaches any window.
//
//   start     the first card is painted, and how long after the start that was;
//   delivery  a transcript append reaches the canvas page as a new state: latency p50 and
//             p95 over twelve appends, with the watch accelerator and (debug builds) without;
//   tree      a subagent appears in the session's tree when its files are written;
//   ending    a session whose file goes and whose process ends is announced to the page
//             once, and not again;
//   history   the past session is listed and opens; an unknown id is `not-found`;
//   task      with the machine's switch on, a task line reaches a page that asks; switched
//             off (the engine restarts), it reaches no page, not in a state and not in a
//             history open — and (debug builds, NAZAR_ACCEPTANCE_UNMASK_TASK) not even a
//             page the wire would let have it, which shows the readers no longer hold it;
//   demo      `?demo=1` draws the demo canvas and asks the application for nothing;
//   wheel     the wheel zooms the canvas;
//   stores    three more starts, over stores that are missing, empty and malformed: the
//             canvas goes live, says which empty it is, and the application is still running.
//
//   npm run build
//   node scripts/build-desktop.mjs --stage --skip-npm-build
//   $env:TAURI_CONFIG = '{"identifier":"io.github.xfurqan0.nazar.devnative","productName":"nazar-desktop-devnative"}'
//   cargo build -p nazar-desktop --target-dir target-alt
//   node scripts/engine-acceptance.mjs --exe target-alt/debug/nazar-desktop.exe [--runs 3] [--release]
//
// `--release` is for a release build, which reads none of the acceptance variables: the
// agents command is then not found (PATH has none), and the poll-only measurement is skipped.
// Prints one JSON document and exits non-zero when any check failed.

import { spawn } from 'node:child_process';
import { appendFileSync, copyFileSync, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, utimesSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import { agentFreeEnv, call, endOwn, evaluate, exists, isCanvas, launch as start, sleep, waitForPage } from './panes-driver.mjs';

const args = process.argv.slice(2);
const option = (name) => {
  const at = args.indexOf(name);
  return at === -1 ? undefined : args[at + 1];
};
const exe = path.resolve(option('--exe') ?? 'target-alt/debug/nazar-desktop.exe');
const RUNS = Number(option('--runs') ?? 3);
const release = args.includes('--release');
const SAMPLES = 12;
const REPO = path.join(path.dirname(fileURLToPath(import.meta.url)), '..');
const FIXTURES = path.join(REPO, 'fixtures');

if (process.platform !== 'win32') {
  console.error('engine-acceptance: drives WebView2 over its DevTools port, which is Windows-only here');
  process.exit(2);
}
if (!existsSync(exe)) {
  console.error(`engine-acceptance: no build at ${exe}`);
  process.exit(2);
}

const scratch = mkdtempSync(path.join(os.tmpdir(), 'nazar-engine-acceptance-'));
const results = { exe: path.basename(exe), release, runs: [], checks: [] };
let failed = 0;
const owned = [];

function check(name, ok, detail) {
  results.checks.push({ name, ok: Boolean(ok), ...(detail === undefined ? {} : { detail }) });
  if (!ok) failed += 1;
}

async function until(test, ms = 20000, every = 100) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    try {
      const value = await test();
      if (value) return value;
    } catch {}
    await sleep(every);
  }
  return null;
}

const run = (app, page, expression, awaitPromise = false) => evaluate(app.cdp, page.session, expression, { awaitPromise });
const quantile = (list, q) => {
  const sorted = [...list].sort((a, b) => a - b);
  return sorted.length === 0 ? null : sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * q))];
};
const slugOf = (cwd) => cwd.replace(/[^A-Za-z0-9]/gu, '-');

/* ---- the home ------------------------------------------------------------ */

const SID_A = '00000000-0000-4000-8000-0000000000e1';
const SID_B = '00000000-0000-4000-8000-0000000000e2';
const SID_PAST = '00000000-0000-4000-8000-0000000000e7';
const CWD_A = 'C:/proj/engine-a';
const CWD_B = 'C:/proj/engine-b';

function pinger() {
  const child = spawn('ping', ['-n', '3600', '127.0.0.1'], { stdio: 'ignore', windowsHide: true });
  owned.push(child.pid);
  return child.pid;
}

/** A home under `root`, and what a run needs to change it. */
function makeHome(root, sentinel) {
  const claude = path.join(root, 'claude');
  const codex = path.join(root, 'codex');
  const nazar = path.join(root, 'nazar');
  const sessions = path.join(claude, 'sessions');
  for (const dir of [sessions, path.join(codex, 'thread-writer-locks'), path.join(nazar, 'statusline')]) mkdirSync(dir, { recursive: true });
  const now = Date.now();
  const pidA = pinger();
  const pidB = pinger();
  const session = (pid, sessionId, cwd, name) =>
    writeFileSync(
      path.join(sessions, `${pid}.json`),
      JSON.stringify({ pid, sessionId, cwd, kind: 'interactive', name, status: 'busy', startedAt: now - 120_000, updatedAt: now, statusUpdatedAt: now, version: '2.1.263' }),
    );
  session(pidA, SID_A, CWD_A, 'acceptance-a');
  session(pidB, SID_B, CWD_B, 'acceptance-b');

  // Session A: the parent slice with a human turn carrying the sentinel, and the subagent
  // fixture tree without agent 6, which a later step writes.
  const projectA = path.join(claude, 'projects', slugOf(CWD_A));
  mkdirSync(projectA, { recursive: true });
  const transcript = path.join(projectA, `${SID_A}.jsonl`);
  copyFileSync(path.join(FIXTURES, 'subagents', 'parent-slice.jsonl'), transcript);
  appendFileSync(transcript, `${JSON.stringify({ type: 'user', timestamp: new Date(now - 1000).toISOString(), uuid: 'u-sentinel', sessionId: SID_A, message: { role: 'user', content: `please look at ${sentinel}` } })}\n`);
  const subagents = path.join(projectA, SID_A, 'subagents');
  cpSync(path.join(FIXTURES, 'subagents'), subagents, {
    recursive: true,
    filter: (src) => !/parent-slice\.jsonl$|agent-a0000000000000006\./u.test(src),
  });

  // A past session only history knows, written yesterday.
  const past = path.join(claude, 'projects', slugOf('C:/proj/engine-old'));
  mkdirSync(past, { recursive: true });
  copyFileSync(path.join(FIXTURES, 'transcript-slice.jsonl'), path.join(past, `${SID_PAST}.jsonl`));
  appendFileSync(path.join(past, `${SID_PAST}.jsonl`), `${JSON.stringify({ type: 'user', timestamp: new Date(now - 86_400_000).toISOString(), uuid: 'u-past', sessionId: SID_PAST, message: { role: 'user', content: `the past ${sentinel}` } })}\n`);
  utimesSync(path.join(past, `${SID_PAST}.jsonl`), new Date(now - 86_400_000), new Date(now - 86_400_000));

  // A capture for A, limits.json, and a Codex rollout with its lock.
  const capture = JSON.parse(readFixture('statusline-captures/00000000-0000-4000-8000-000000000001.json'));
  capture.sessionId = SID_A;
  capture.updatedAt = new Date(now).toISOString();
  writeFileSync(path.join(nazar, 'statusline', `${SID_A}.json`), JSON.stringify(capture));
  copyFileSync(path.join(FIXTURES, 'limits.sample.json'), path.join(nazar, 'limits.json'));
  const day = path.join(codex, 'sessions', '2026', '12', '12');
  mkdirSync(day, { recursive: true });
  const thread = '00000000-0000-7000-8000-000000000001';
  copyFileSync(path.join(FIXTURES, 'codex', 'rollout-open.jsonl'), path.join(day, `rollout-2026-12-12T00-00-00-${thread}.jsonl`));
  writeFileSync(path.join(codex, 'thread-writer-locks', `${thread}.lock`), '');

  // `claude agents --json`, stood in: session A waiting for a permission.
  const standIn = path.join(root, 'stand-in');
  mkdirSync(standIn, { recursive: true });
  const listed = JSON.stringify([{ pid: pidA, cwd: CWD_A, kind: 'interactive', sessionId: SID_A, name: 'acceptance-a', status: 'waiting', waitingFor: 'permission', startedAt: now - 120_000 }]);
  writeFileSync(path.join(standIn, 'claude.cmd'), `@echo ${listed}\r\n`);

  return { claude, codex, nazar, sessions, transcript, subagents, pidA, pidB, standIn };
}

function readFixture(rel) {
  return readFileSync(path.join(FIXTURES, rel), 'utf8');
}

function envFor(home, extra = {}) {
  const env = { CLAUDE_CONFIG_DIR: home.claude, CODEX_HOME: home.codex, NAZAR_HOME: home.nazar, ...extra };
  if (!release) env.NAZAR_ACCEPTANCE_AGENTS_COMMAND = path.join(home.standIn, 'claude.cmd');
  return { ...agentFreeEnv(path.join(scratch, 'unused'), env), ...env };
}

async function launch(name, home, extra = {}) {
  const app = await start(exe, scratch, name, [], { env: envFor(home, extra), home: name });
  owned.push(app.pid);
  return app;
}

/** One assistant line with its own message id: the session's tool count moves by one. */
function appendTool(file, n) {
  appendFileSync(
    file,
    `${JSON.stringify({ type: 'assistant', timestamp: new Date().toISOString(), requestId: `req_acc_${n}`, message: { id: `msg_acc_${n}`, model: 'claude-opus-5', usage: { input_tokens: 5, output_tokens: 7 }, content: [{ type: 'tool_use', name: 'Bash', id: `toolu_acc_${n}` }] } })}\n`,
  );
}

// A second subscription in the canvas page, recording each state's arrival and session A's
// tool count and agent count, and every ending.
const WATCHER = String.raw`((sid) => {
  const invoke = window.__TAURI__.core.invoke;
  const seen = window.__seen = { states: [], ended: [], stop: false };
  const take = (state) => {
    const a = state.sessions.find((s) => s.id === sid);
    seen.states.push({ at: Date.now(), tools: a?.toolCalls ?? null, agents: a?.agents.length ?? null, sessions: state.sessions.length });
  };
  (async () => {
    const first = JSON.parse(await invoke('state_subscribe', { task: false }));
    take(first.state);
    let cursor = first.cursor;
    while (!seen.stop) {
      try {
        const next = JSON.parse(await invoke('state_next', { cursor, task: false }));
        cursor = next.cursor;
        for (const one of next.ended) seen.ended.push(one.id);
        if (next.state !== undefined) take(next.state);
      } catch (error) {
        seen.error = String(error);
        await new Promise((r) => setTimeout(r, 500));
      }
    }
  })();
  return true;
})`;

async function canvasOf(app) {
  const canvas = await waitForPage(app, isCanvas, 60000);
  if (canvas === null) return null;
  await until(async () => (await run(app, canvas, `document.getElementById('conn')?.dataset.status`)) === 'live', 40000);
  return canvas;
}

async function latencies(app, canvas, home, from, label) {
  const times = [];
  for (let n = from; n < from + SAMPLES; n += 1) {
    const before = (await run(app, canvas, `window.__seen.states.at(-1)?.tools ?? null`)) ?? 0;
    await sleep(300 + Math.floor(Math.random() * 300));
    const t0 = Date.now();
    appendTool(home.transcript, n);
    const arrived = await until(async () => run(app, canvas, `(() => { const s = window.__seen.states.find((x) => x.at >= ${t0} && x.tools !== null && x.tools > ${before}); return s ? s.at : null; })()`), 8000, 10);
    times.push(arrived === null ? null : arrived - t0);
  }
  const ok = times.filter((t) => t !== null);
  return { label, samples: times, p50: quantile(ok, 0.5), p95: quantile(ok, 0.95), missed: times.length - ok.length };
}

/* ---- one run ------------------------------------------------------------- */

async function oneRun(index) {
  const sentinel = `SENTINEL${Math.random().toString(36).slice(2, 10).toUpperCase()}`;
  const home = makeHome(path.join(scratch, `run-${index}`), sentinel);
  const out = { index };
  results.runs.push(out);
  let app = await launch(`engine-${index}`, home, release ? {} : { NAZAR_ACCEPTANCE_UNMASK_TASK: '1' });
  try {
    const canvas = await canvasOf(app);
    check(`run ${index}: the canvas page loads and goes live`, canvas !== null);
    if (!canvas) return;

    // start: the first painted card.
    const painted = await until(async () => (await run(app, canvas, `document.getElementById('viewport')?.textContent ?? ''`)).includes('acceptance-a'), 30000, 20);
    out.firstCardMs = painted === null ? null : Date.now() - app.started;
    check(`run ${index}: a session card appears`, painted !== null, { firstCardMs: out.firstCardMs });

    const first = JSON.parse((await call(app, canvas, 'state_subscribe', { task: false })).value).state;
    const a = first.sessions.find((s) => s.id === SID_A);
    out.firstState = { sessions: first.sessions.length, providers: [...new Set(first.sessions.map((s) => s.provider))], agentsOfA: a?.agents.length, quota: first.quota?.source, commandAvailable: first.commandAvailable, waitingFor: a?.waitingFor ?? null, costUsd: a?.costUsd ?? null };
    check(`run ${index}: the first state carries both sessions, Codex, the tree, the capture and the quota`, first.sessions.length === 3 && out.firstState.providers.includes('codex') && (a?.agents.length ?? 0) >= 5 && a?.costUsd !== undefined && first.quota?.source === 'limits.json', out.firstState);
    if (!release) check(`run ${index}: the agents stand-in reached the registry`, first.commandAvailable === true && a?.waitingFor === 'permission', out.firstState);

    // delivery, with the watch.
    await run(app, canvas, `${WATCHER}(${JSON.stringify(SID_A)})`);
    await until(() => run(app, canvas, `window.__seen.states.length > 0`), 10000);
    out.watch = await latencies(app, canvas, home, 1, 'watch');
    check(`run ${index}: every append reached the canvas (watch on)`, out.watch.missed === 0, out.watch);

    // tree: agent 6 arrives.
    const agentsBefore = await run(app, canvas, `window.__seen.states.at(-1).agents`);
    cpSync(path.join(FIXTURES, 'subagents', 'agent-a0000000000000006.meta.json'), path.join(home.subagents, 'agent-a0000000000000006.meta.json'));
    cpSync(path.join(FIXTURES, 'subagents', 'agent-a0000000000000006.jsonl'), path.join(home.subagents, 'agent-a0000000000000006.jsonl'));
    const grew = await until(() => run(app, canvas, `window.__seen.states.at(-1).agents > ${agentsBefore}`), 10000, 50);
    out.tree = { before: agentsBefore, after: await run(app, canvas, `window.__seen.states.at(-1).agents`) };
    check(`run ${index}: a subagent tree grows`, grew !== null, out.tree);

    // ending: B's file goes and its process ends.
    rmSync(path.join(home.sessions, `${home.pidB}.json`), { force: true });
    endOwn(home.pidB);
    const ended = await until(() => run(app, canvas, `window.__seen.ended.includes(${JSON.stringify(SID_B)})`), 15000, 50);
    await sleep(5000);
    const endings = await run(app, canvas, `window.__seen.ended.filter((id) => id === ${JSON.stringify(SID_B)}).length`);
    out.ending = { announced: ended !== null, times: endings };
    check(`run ${index}: a session ending is announced once`, ended !== null && endings === 1, out.ending);

    // history.
    const list = await call(app, canvas, 'history_list', { limit: 200, offset: 0 });
    const page = list.ok ? JSON.parse(list.value) : null;
    const opened = await call(app, canvas, 'history_open', { sessionId: SID_PAST, task: false });
    const missing = await call(app, canvas, 'history_open', { sessionId: '00000000-0000-4000-8000-0000000000ff', task: false });
    out.history = { listed: page?.total ?? null, hasPast: page?.sessions.some((s) => s.sessionId === SID_PAST) ?? false, opened: opened.ok, missing: missing.ok ? 'answered' : missing.error };
    check(`run ${index}: history lists and opens, and an unknown id is not-found`, out.history.hasPast && opened.ok && JSON.parse(opened.value).sessionId === SID_PAST && missing.error === 'not-found', out.history);

    // task: on, then off.
    const sentinelIn = async (task) => {
      const state = (await call(app, canvas, 'state_subscribe', { task })).value ?? '';
      const past = (await call(app, canvas, 'history_open', { sessionId: SID_PAST, task })).value ?? '';
      const live = (await call(app, canvas, 'history_open', { sessionId: SID_A, task })).value ?? '';
      return { state: state.includes(sentinel), past: past.includes(sentinel), live: live.includes(sentinel) };
    };
    const onAsked = await sentinelIn(true);
    const onNotAsked = await sentinelIn(false);
    out.task = { onAsked, onNotAsked };
    check(`run ${index}: task text on, a page that asks gets it, one that does not ask does not`, onAsked.state && onAsked.past && !onNotAsked.state && !onNotAsked.past, out.task);
    const switched = await call(app, canvas, 'set_task_text_off', { off: true });
    await until(async () => (await call(app, canvas, 'state_subscribe', { task: false })).ok, 20000, 200);
    // And a new human turn written after the switch, which no reader may take.
    appendFileSync(home.transcript, `${JSON.stringify({ type: 'user', timestamp: new Date().toISOString(), uuid: 'u-after', sessionId: SID_A, message: { role: 'user', content: `again ${sentinel}` } })}\n`);
    await sleep(2500);
    const offAsked = await sentinelIn(true);
    out.task.off = { switched: switched.ok ? switched.value : switched.error, offAsked, unmasked: !release };
    check(`run ${index}: task text off, no delivery carries it, asked or not${release ? '' : ' — with the wire unmasked, so the readers hold none'}`, switched.ok && switched.value === true && !offAsked.state && !offAsked.past && !offAsked.live, out.task.off);
    // Back on, so the setting file of this run is what it was.
    await call(app, canvas, 'set_task_text_off', { off: false });
    await until(async () => (await call(app, canvas, 'state_subscribe', { task: false })).ok, 20000, 200);

    // demo, then back.
    const canvasUrl = canvas.url.split('?')[0];
    await app.cdp.send('Page.navigate', { url: `${canvasUrl}?demo=1` }, canvas.session);
    const demo = await until(async () => {
      const text = await run(app, canvas, `document.getElementById('viewport')?.textContent ?? ''`);
      return text.length > 0 && !text.includes('acceptance-a') ? text.length : null;
    }, 15000, 100).catch(() => null);
    out.demo = { drawn: demo !== null };
    check(`run ${index}: demo mode draws the demo canvas`, demo !== null, out.demo);
    await app.cdp.send('Page.navigate', { url: canvasUrl }, canvas.session);
    await until(async () => (await run(app, canvas, `document.getElementById('conn')?.dataset.status`)) === 'live', 30000);

    // wheel.
    const transform = () => run(app, canvas, `document.getElementById('viewport').getAttribute('transform') ?? ''`);
    const scaleOf = (t) => Number(/scale\(([^)]+)\)/u.exec(t)?.[1] ?? 'NaN');
    const rect = await run(app, canvas, `(() => { const r = document.getElementById('canvas-host').getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; })()`);
    const before = scaleOf(await transform());
    for (let step = 0; step < 4; step += 1) {
      await app.cdp.send('Input.dispatchMouseEvent', { type: 'mouseWheel', x: rect.x, y: rect.y, deltaX: 0, deltaY: -120 }, canvas.session);
      await sleep(60);
    }
    await sleep(300);
    const after = scaleOf(await transform());
    out.wheel = { before, after };
    check(`run ${index}: the wheel zooms the canvas`, Number.isFinite(after) && after > before, out.wheel);

    // delivery, without the watch: a second start of the same home (debug builds).
    if (!release) {
      app.cdp.close();
      endOwn(app.pid);
      await sleep(1500);
      app = await launch(`engine-${index}-poll`, home, { NAZAR_ACCEPTANCE_NO_WATCH: '1' });
      const again = await canvasOf(app);
      if (again) {
        await run(app, again, `${WATCHER}(${JSON.stringify(SID_A)})`);
        await until(() => run(app, again, `window.__seen.states.length > 0`), 10000);
        out.poll = await latencies(app, again, home, 100, 'poll only');
        check(`run ${index}: every append reached the canvas (poll only)`, out.poll.missed === 0, out.poll);
      }
    }
  } finally {
    try {
      app.cdp.close();
    } catch {}
    endOwn(app.pid);
    endOwn(home.pidA);
    endOwn(home.pidB);
  }
}

/* ---- stores that are missing, empty, malformed --------------------------- */

async function stores() {
  const cases = {};
  // Missing: every home names a folder that does not exist.
  const missing = { claude: path.join(scratch, 'missing', 'claude'), codex: path.join(scratch, 'missing', 'codex'), nazar: path.join(scratch, 'missing-nazar'), standIn: path.join(scratch, 'missing-stand-in') };
  // Empty: the folders exist and hold nothing.
  const empty = { claude: path.join(scratch, 'empty', 'claude'), codex: path.join(scratch, 'empty', 'codex'), nazar: path.join(scratch, 'empty', 'nazar'), standIn: path.join(scratch, 'empty', 'stand-in') };
  for (const dir of [path.join(empty.claude, 'sessions'), path.join(empty.claude, 'projects'), empty.codex, empty.nazar]) mkdirSync(dir, { recursive: true });
  // Malformed: every file a reader opens is something else.
  const bad = { claude: path.join(scratch, 'bad', 'claude'), codex: path.join(scratch, 'bad', 'codex'), nazar: path.join(scratch, 'bad', 'nazar'), standIn: path.join(scratch, 'bad', 'stand-in') };
  const pid = pinger();
  mkdirSync(path.join(bad.claude, 'sessions'), { recursive: true });
  writeFileSync(path.join(bad.claude, 'sessions', '12.json'), '{ not json');
  writeFileSync(path.join(bad.claude, 'sessions', `${pid}.json`), JSON.stringify({ pid, sessionId: SID_A, cwd: CWD_A, status: 7, startedAt: 'yesterday' }));
  writeFileSync(path.join(bad.claude, 'sessions', '13.json'), Buffer.from([0xff, 0xfe, 0x00, 0x41, 0x00]));
  const project = path.join(bad.claude, 'projects', slugOf(CWD_A));
  mkdirSync(path.join(project, SID_A, 'subagents'), { recursive: true });
  writeFileSync(path.join(project, `${SID_A}.jsonl`), `\ufeff{"type":"assistant"\n[1,2]\n${'x'.repeat(70000)}\n{"type":"assistant","message":{"usage":"no"}}`);
  writeFileSync(path.join(project, SID_A, 'subagents', 'agent-zz.meta.json'), '[]');
  writeFileSync(path.join(project, SID_A, 'subagents', 'agent-zz.jsonl'), 'null\n');
  mkdirSync(path.join(bad.nazar, 'statusline'), { recursive: true });
  writeFileSync(path.join(bad.nazar, 'statusline', `${SID_A}.json`), '{"schemaVersion":"one"}');
  writeFileSync(path.join(bad.nazar, 'limits.json'), '{"schemaVersion":1,"providers":"none"');
  const day = path.join(bad.codex, 'sessions', '2026', '12', '12');
  mkdirSync(day, { recursive: true });
  writeFileSync(path.join(day, 'rollout-2026-12-12T00-00-00-00000000-0000-7000-8000-000000000009.jsonl'), '{"type":"session_meta","payload":5}\n{{{\n');
  mkdirSync(path.join(bad.codex, 'thread-writer-locks'), { recursive: true });
  for (const dir of [missing.standIn, empty.standIn, bad.standIn]) {
    mkdirSync(dir, { recursive: true });
    writeFileSync(path.join(dir, 'claude.cmd'), '@echo not json\r\n');
  }

  for (const [label, home, expect] of [
    ['missing', missing, (s) => s.empty?.reason === 'noConfigDir'],
    ['empty', empty, (s) => s.empty?.reason === 'noSessions'],
    ['malformed', bad, (s) => s.warnings >= 1],
  ]) {
    const app = await launch(`stores-${label}`, home);
    try {
      const canvas = await canvasOf(app);
      const state = canvas === null ? null : JSON.parse((await call(app, canvas, 'state_subscribe', { task: false })).value ?? 'null')?.state;
      await sleep(5000);
      const alive = exists(app.pid);
      cases[label] = { live: canvas !== null, empty: state?.empty?.reason ?? null, warnings: state?.warnings ?? null, sessions: state?.sessions.length ?? null, aliveAfter5s: alive };
      check(`stores ${label}: the canvas goes live, says so, and the application keeps running`, canvas !== null && state !== null && expect(state) && alive, cases[label]);
    } finally {
      try {
        app.cdp.close();
      } catch {}
      endOwn(app.pid);
    }
  }
  endOwn(pid);
  results.stores = cases;
}

/* ---- the run ------------------------------------------------------------- */

try {
  for (let index = 1; index <= RUNS; index += 1) await oneRun(index);
  await stores();
} catch (error) {
  check('the run finished', false, String(error?.stack ?? error));
} finally {
  for (const pid of owned) if (exists(pid)) endOwn(pid);
}

const all = (key) => results.runs.flatMap((r) => (r[key]?.samples ?? []).filter((t) => t !== null));
results.summary = {
  firstCardMs: results.runs.map((r) => r.firstCardMs ?? null),
  watch: { p50: quantile(all('watch'), 0.5), p95: quantile(all('watch'), 0.95), samples: all('watch').length },
  ...(release ? {} : { poll: { p50: quantile(all('poll'), 0.5), p95: quantile(all('poll'), 0.95), samples: all('poll').length } }),
};
results.failed = failed;
console.log(JSON.stringify(results, null, 2));
await sleep(800);
try {
  rmSync(scratch, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
} catch {}
process.exit(failed === 0 ? 0 : 1);
