/**
 * Lane A's cases for `scripts/core-differential.mjs`: Claude live sessions and history.
 *
 * Seven ops, each run through the built TypeScript here and through
 * `crates/nazar-core/examples/oracle_parts/lane_a.rs`:
 *
 * - `session-file`, `agents-output`, `extract-line`, `stats`: pure parses, compared as
 *   JSON values with keys sorted (they have no wire form of their own).
 * - `agent-tree`, `session-tree`, `history-open`: the agents, the forest and the history pages
 *   compared as the exact JSON text the canvas receives, through `toWireAgent`,
 *   `toWireHistory` and `toWireHistoryPage` on one side and lane F's `wire` on the other;
 *   the counters beside them compared as values.
 *
 * `session-tree` and `history-open` run over generated project directories written under one
 * temporary directory, which is removed when the run ends. Nothing is read from this
 * machine's own store, and every path and home is a placeholder.
 *
 * Inputs are generated to cover malformed lines, partial last lines, CRLF and a BOM,
 * non-ASCII and astral text, lone surrogates, strings at and around the 200-unit cap, huge
 * lines, missing and mistyped fields, duplicated message ids, launch and ending bridges in
 * both orders, dangling parents, self-parents and cycles.
 *
 * Two kinds of case are *decided* rather than equal, and counted in their own column: a
 * session file or an agents entry whose pid is a number no process can have (`1.5`, `0`,
 * `-3`, past `u32::MAX`), which the port refuses by design (`session_file.rs`). Time stamps
 * are generated inside `date.rs`'s documented boundary or as strings V8 also rejects, so the
 * boundary itself is not exercised here (the main script does that).
 */
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const U32_MAX = 4294967295;
const isPid = (value) => Number.isSafeInteger(value) && value > 0 && value <= U32_MAX;

/** `JSON.parse(JSON.stringify(value))` with every object's keys sorted. */
export function canonical(value) {
  const sort = (v) => {
    if (Array.isArray(v)) return v.map(sort);
    if (v !== null && typeof v === 'object') {
      const out = {};
      for (const key of Object.keys(v).sort()) out[key] = sort(v[key]);
      return out;
    }
    return v;
  };
  const text = JSON.stringify(value);
  return text === undefined ? null : sort(JSON.parse(text));
}

export function laneA(h) {
  const { int, pick, chance, maybe, run, anyText, around, number, count, anyStamp, STAMP_SUPPORTED, core, snapshot } = h;
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'nazar-diff-lane-a-'));
  const settled = new WeakMap();
  let dirs = 0;

  const MODELS = ['claude-opus-5', 'claude-opus-5[1m]', 'claude-fable-5-1', 'claude-haiku-4-5-20251001'];
  const TOOLS = ['Bash', 'Read', 'Agent', 'Grep', 'ToolSearch', 'Skill'];
  const HOMES = ['C:\\Users\\example', 'C:\\Users\\\u0130smail', 'D:\\\u03a9mega\\home', 'C:\\Users\\EXAMPLE'];

  /* ---- values ------------------------------------------------------------ */

  /** A time stamp inside the documented boundary, or one V8 rejects too. */
  function stamp() {
    for (;;) {
      const text = pick([
        () => new Date(1_700_000_000_000 + int(0, 1e11)).toISOString(),
        () => new Date(1_700_000_000_000 + int(0, 1e11)).toISOString().replace('Z', pick(['+03:00', '-0530', 'z'])),
        anyStamp,
        () => pick(['', 'yesterday', 'not a date']),
      ])();
      if (STAMP_SUPPORTED.test(text) || !Number.isFinite(Date.parse(text))) return text;
    }
  }

  const short = () =>
    pick([
      () => run(int(1, 30)),
      () => pick(MODELS),
      () => around(200),
      () => 'x'.repeat(int(198, 202)),
      () => `${'y'.repeat(199)}\u{1F4CA}`,
      () => '',
      () => anyText(),
      () => 7,
      () => null,
    ])();

  const maybeNumber = () =>
    pick([() => int(0, 5000), () => int(0, 5000), number, () => '12', () => undefined, () => -0])();

  const prose = () => pick([() => anyText(), () => `please ${run(8)} the ${run(5)}`, () => '<system-reminder>be careful</system-reminder>do it'])();

  function block(pool) {
    return pick([
      () => ({ type: 'tool_use', name: chance(0.85) ? pick(TOOLS) : short(), id: `toolu_${run(8)}`, input: { command: prose() } }),
      () => ({ type: 'tool_use', name: pick(pool.tools) }),
      () => ({ type: 'text', text: prose() }),
      () => ({ type: 'thinking', thinking: prose(), signature: run(10) }),
      () => ({ type: 'tool_result', content: prose(), tool_use_id: run(6) }),
      () => prose(),
      () => null,
      () => 3,
    ])();
  }

  function record(pool) {
    const out = {};
    if (chance(0.97)) out.type = pick(['assistant', 'assistant', 'assistant', 'user', 'user', 'attachment', 'summary', 42]);
    const set = (key, p, make) => {
      if (chance(p)) out[key] = make();
    };
    // A non-stamp string is still a time stamp to `Date.parse`, whose legacy parser reads
    // `claude-opus-5` as May 2001: such strings are outside the boundary, so they are
    // regenerated rather than measured.
    set('timestamp', 0.8, () => {
      for (;;) {
        const value = chance(0.95) ? stamp() : short();
        if (typeof value !== 'string' || STAMP_SUPPORTED.test(value) || !Number.isFinite(Date.parse(value))) return value;
      }
    });
    set('uuid', 0.6, short);
    set('parentUuid', 0.4, short);
    set('sessionId', 0.5, short);
    set('agentId', 0.3, () => (chance(0.7) ? pick(pool.agents) : short()));
    set('isSidechain', 0.3, () => pick([true, false, 'true']));
    set('requestId', 0.85, () => (chance(0.9) ? pick(pool.requests) : short()));
    set('apiBlockIndex', 0.4, () => pick([0, 1, 2, number(), '1']));
    set('effort', 0.5, () => (chance(0.8) ? pick(['low', 'high', 'xhigh']) : short()));
    set('cwd', 0.3, () => `C:/proj/${run(4)}`);
    if (chance(0.85)) {
      if (chance(0.04)) {
        out.message = pick([prose(), [1, 2], null]);
      } else {
        const message = {};
        if (chance(0.92)) message.id = chance(0.92) ? pick(pool.messages) : short();
        if (chance(0.8)) message.model = chance(0.85) ? pick(MODELS) : short();
        if (chance(0.7)) message.role = pick(['assistant', 'user', short()]);
        if (chance(0.75)) {
          const usage = { service_tier: 'standard' };
          for (const key of ['input_tokens', 'output_tokens', 'cache_creation_input_tokens', 'cache_read_input_tokens']) {
            const value = maybeNumber();
            if (value !== undefined) usage[key] = value;
          }
          message.usage = chance(0.03) ? pick([7, 'x', [usage]]) : usage;
        }
        if (chance(0.8)) {
          message.content = chance(0.15) ? prose() : Array.from({ length: int(0, 4) }, () => block(pool));
        }
        out.message = message;
      }
    }
    if (chance(0.2)) {
      const result = { prompt: prose(), description: prose(), stdout: prose() };
      if (chance(0.9)) result.agentId = chance(0.85) ? pick(pool.agents) : short();
      if (chance(0.7)) result.resolvedModel = chance(0.8) ? pick(MODELS) : short();
      if (chance(0.3)) result.totalDurationMs = number();
      if (chance(0.2)) result.durationMs = pick([number(), '5']);
      if (chance(0.2)) result.durationSeconds = pick([int(0, 9999), number()]);
      if (chance(0.6)) result.status = pick(['async_launched', 'async_launched', 'completed', short()]);
      if (chance(0.6)) result.isAsync = pick([true, false, 'yes']);
      out.toolUseResult = chance(0.03) ? 'not a record' : result;
    }
    return out;
  }

  function pool() {
    return {
      messages: Array.from({ length: int(1, 6) }, () => `msg_${run(6)}`),
      requests: Array.from({ length: int(1, 4) }, () => `req_${run(6)}`),
      agents: Array.from({ length: int(1, 4) }, (_, i) => `a${i}${run(3, 'abcdef0123456789')}`),
      tools: [pick(TOOLS), short()],
    };
  }

  /** One JSONL line: mostly well-formed, sometimes broken in the ways a tailed file is. */
  function line(p, allowHuge) {
    const rec = record(p);
    const text = JSON.stringify(rec);
    const kind = int(0, 99);
    if (kind < 78) return text;
    if (kind < 83) return text.slice(0, int(0, text.length));
    if (kind < 86) return anyText();
    if (kind < 90) return text.replace('{', `{"type":"${pick(['user', 'assistant', 'x'])}",`);
    if (kind < 93) return text.replace(/"type":"[a-z]+"/, '"type":"assistant","type":"user"');
    if (kind < 95) return ` ${text}\t`;
    if (kind < 97) return text.replace('{', '{"message":{"id":"dup"},');
    if (allowHuge && kind < 99) return JSON.stringify({ ...rec, padding: 'x'.repeat(int(100_000, 300_000)) });
    return '';
  }

  /* ---- pure ops ---------------------------------------------------------- */

  function sessionRecord() {
    const out = {};
    const set = (key, p, make) => {
      if (chance(p)) out[key] = make();
    };
    set('pid', 0.5, () =>
      chance(0.6) ? int(1, 99999) : pick([1.5, -3, 0, -0, 5e9, U32_MAX, U32_MAX + 1, '7', null, 2 ** 53]),
    );
    for (const key of ['sessionId', 'cwd', 'kind', 'name', 'version']) set(key, 0.7, short);
    for (const key of ['startedAt', 'updatedAt', 'statusUpdatedAt']) set(key, 0.7, () => pick([number, () => '1', () => null])());
    set('status', 0.85, () => pick(['busy', 'idle', 'waiting', 'unknown', 'BUSY', 'thinking', 7, null]));
    set('entrypoint', 0.3, () => 'cli');
    set('nested', 0.2, () => ({ deep: [short()] }));
    return out;
  }

  function sessionRaw() {
    const text = JSON.stringify(sessionRecord());
    return pick([
      () => text,
      () => text,
      () => text,
      () => text,
      () => text,
      () => text,
      () => text.slice(0, int(0, text.length)),
      () => `\ufeff${text}`,
      () => pick(['', '[1,2,3]', 'null', '"x"', '{ not json']),
      () => text.replace('{', '{"status":"busy","status":"idle",'),
      () => text.replace('{', '{"pid":1001,'),
    ])();
  }

  const ops = {
    'session-file': {
      count: 2000,
      canonical: true,
      make: () => ({
        name: pick([
          () => `${int(1, 99999)}.json`,
          () => `${int(1, 99999)}.json`,
          () => `${int(1, 99999)}.json`,
          () => `${int(1, 99999)}.json`,
          () => `${int(1, 99999)}.json`,
          () => `${'0'.repeat(int(1, 3))}${int(0, 999)}.json`,
          () => '0.json',
          () => `${'9'.repeat(int(10, 20))}.json`,
          () => `${int(1, 9999)}.json.bak`,
          () => `${int(1, 9999)}.${'0'.repeat(64)}.key`,
          () => pick(['a1.json', '1001.JSON', '.json', '', '\u0661\u0662.json']),
        ])(),
        raw: sessionRaw(),
      }),
      ts: (c) => core.parseSessionFile(c.name, c.raw) ?? null,
      decide: (c, value) => (value !== null && !isPid(value.pid) ? null : undefined),
    },
    'agents-output': {
      count: 1000,
      canonical: true,
      make: () => {
        const element = () =>
          pick([
            () => ({ ...sessionRecord(), waitingFor: pick(['permission prompt', 'input needed', short()]) }),
            () => ({ pid: int(1, 99999), status: pick(['busy', 'idle', 'waiting']) }),
            () => pick([null, 'a string', 3, [1]]),
          ])();
        const array = Array.from({ length: int(0, 6) }, element);
        return {
          raw: pick([
            () => JSON.stringify(array),
            () => JSON.stringify(array),
            () => JSON.stringify(array).slice(0, int(0, 20)),
            () => pick(['claude: command not found', '{"pid":1001}', '', 'null', '[]']),
          ])(),
        };
      },
      ts: (c) => {
        const parsed = core.parseAgentsOutput(c.raw);
        return { entries: parsed.entries, error: parsed.error ?? null };
      },
      decide: (c, value) => {
        const kept = value.entries.filter((entry) => entry.pid <= U32_MAX);
        return kept.length === value.entries.length ? undefined : { ...value, entries: kept };
      },
    },
    'extract-line': {
      count: 4000,
      canonical: true,
      make: () => ({ raw: line(pool(), true), taskText: chance(0.5) }),
      ts: (c) => core.extractTranscriptLine(c.raw, { taskText: c.taskText }) ?? null,
    },
    stats: {
      count: 1500,
      canonical: true,
      make: () => {
        const p = pool();
        return { lines: Array.from({ length: int(0, 40) }, () => line(p, false)), taskText: chance(0.5) };
      },
      ts: (c) => {
        const stats = new core.TranscriptStats();
        for (const raw of c.lines) {
          const event = core.extractTranscriptLine(raw, { taskText: c.taskText });
          if (event !== undefined) stats.add(event);
        }
        return {
          lineCount: stats.lineCount,
          assistantLineCount: stats.assistantLineCount,
          uniqueMessageCount: stats.uniqueMessageCount,
          dedupeFallbacks: stats.dedupeFallbacks,
          tokens: stats.tokens ?? null,
          naiveTokens: stats.naiveTokens ?? null,
          model: stats.model ?? null,
          effort: stats.effort ?? null,
          currentTool: stats.currentTool ?? null,
          toolCalls: stats.toolCalls,
          lastLineType: stats.lastLineType ?? null,
          pendingToolUse: stats.pendingToolUse,
          startedAt: stats.startedAt ?? null,
          lastEventAt: stats.lastEventAt ?? null,
          firstTask: stats.firstTask ?? null,
          lastTask: stats.lastTask ?? null,
          // A key is a string too: the representation rule applies to it as to a value.
          bridges: Object.fromEntries([...stats.agentBridges].map(([id, bridge]) => [id.toWellFormed(), bridge])),
        };
      },
    },
  };

  /* ---- the agent tree, through the wire --------------------------------- */

  const wireOptions = (c) => ({ home: c.home, task: c.task });
  const node = (n, o) => ({ agent: snapshot.toWireAgent(n.agent, o), children: n.children.map((child) => node(child, o)) });
  const treeWire = (agents, roots, o) => ({
    agents: agents.map((agent) => snapshot.toWireAgent(agent, o)),
    roots: roots.map((n) => node(n, o)),
    toolUseIds: agents.map((agent) => agent.toolUseId ?? null),
  });

  const IDS = ['a1', 'a2', 'a3', 'a4', 'a5', 'a6', 'a10', 'A1', 'b\uff61', 'b\u{1F4CA}'];

  function meta() {
    const id = pick(IDS);
    const out = { id };
    if (chance(0.9)) out.agentType = chance(0.8) ? pick(['general-purpose', 'Explore', 'claude-code-guide']) : anyText();
    if (chance(0.7)) out.model = pick(['opus', 'sonnet', 'haiku']);
    if (chance(0.5)) out.parentAgentId = pick([...IDS, 'zz-dangling', '', id]);
    if (chance(0.85)) out.spawnDepth = pick([1, 1, 2, 3, 0, -1, 1.5, 7, 1e20, 2 ** 53]);
    if (chance(0.5)) out.toolUseId = `toolu_${run(10)}`;
    if (chance(0.5)) out.description = anyText();
    if (chance(0.2)) out.workflowRunId = `run-${run(3)}`;
    return out;
  }

  function activity(now) {
    const out = {};
    const set = (key, p, make) => {
      if (chance(p)) out[key] = make();
    };
    set('tokens', 0.6, () => {
      const t = {};
      for (const key of ['in', 'out', 'cacheRead', 'cacheWrite']) if (chance(0.85)) t[key] = number();
      return t;
    });
    set('effort', 0.5, () => pick(['high', 'xhigh', anyText()]));
    set('model', 0.3, () => pick(MODELS));
    set('currentTool', 0.4, () => pick(TOOLS));
    set('toolCalls', 0.7, () => int(0, 50));
    set('startedAt', 0.6, () => now - int(0, 2_000_000));
    set('lastEventAt', 0.6, () => now - int(0, 200_000));
    set('lastWriteAt', 0.7, () => (chance(0.9) ? now - int(-5_000, 200_000) : number()));
    set('lastLineType', 0.7, () => pick(['assistant', 'user']));
    set('pendingToolUse', 0.7, () => chance(0.3));
    set('task', 0.3, () => anyText());
    return out;
  }

  ops['agent-tree'] = {
    count: 2000,
    mixed: true,
    make: () => {
      const now = 1_788_800_000_000 + int(0, 1e9);
      const metas = Array.from({ length: int(0, 8) }, meta);
      const act = {};
      const bridges = {};
      for (const id of IDS) {
        if (chance(0.4)) act[id] = activity(now);
        if (chance(0.3)) {
          const bridge = { completed: chance(0.5) };
          if (chance(0.7)) bridge.modelId = pick(MODELS);
          if (chance(0.3)) bridge.durationMs = pick([int(0, 1e6), number()]);
          if (chance(0.5)) bridge.status = 'async_launched';
          bridges[id] = bridge;
        }
      }
      const c = {
        sessionId: `00000000-0000-4000-8000-${run(12, '0123456789')}`,
        metas,
        activity: act,
        bridges,
        now,
        sessionGone: chance(0.3),
        omitDescription: chance(0.3),
        home: pick(HOMES),
        task: chance(0.5),
      };
      if (chance(0.3)) c.runningWindowMs = pick([0, 1000, 30_000, 120_000]);
      if (chance(0.3)) c.quietMs = pick([0, 1000, 60_000, 600_000]);
      return c;
    },
    ts: (c) => {
      const options = {
        sessionId: c.sessionId,
        metas: c.metas,
        activity: new Map(Object.entries(c.activity)),
        bridges: new Map(Object.entries(c.bridges)),
        now: c.now,
        sessionGone: c.sessionGone,
        omitDescription: c.omitDescription,
      };
      if (c.runningWindowMs !== undefined) options.runningWindowMs = c.runningWindowMs;
      if (c.quietMs !== undefined) options.quietMs = c.quietMs;
      const tree = core.buildAgentTree(options);
      return { wire: treeWire(tree.agents, tree.roots, wireOptions(c)), meta: { orphans: tree.orphans } };
    },
  };

  /* ---- generated project directories ------------------------------------ */

  const write = (file, text) => {
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, text, 'utf8');
  };

  /** A transcript's text: LF or CRLF, sometimes a BOM, sometimes a partial last line. */
  function transcript(p) {
    const lines = Array.from({ length: int(0, 30) }, () => line(p, chance(0.02)));
    const eol = chance(0.8) ? '\n' : '\r\n';
    let text = lines.join(eol);
    if (chance(0.85)) text += eol;
    if (chance(0.05)) text = `\ufeff${text}`;
    return text;
  }

  function metaFile() {
    const body = { ...meta() };
    delete body.id;
    delete body.workflowRunId;
    if (chance(0.1)) body.description = 'x'.repeat(int(195, 205));
    return pick([() => JSON.stringify(body), () => JSON.stringify(body), () => '{ not json', () => '[]'])();
  }

  /** `<projectDir>/<session>.jsonl` and, sometimes, its `subagents/`. */
  function sessionOnDisk(projectDir, sessionId, p) {
    if (chance(0.9)) write(path.join(projectDir, `${sessionId}.jsonl`), transcript(p));
    if (!chance(0.6)) return;
    const subagents = path.join(projectDir, sessionId, 'subagents');
    fs.mkdirSync(subagents, { recursive: true });
    for (const id of p.agents) {
      if (chance(0.8)) write(path.join(subagents, `agent-${id}.meta.json`), metaFile());
      if (chance(0.7)) write(path.join(subagents, `agent-${id}.jsonl`), transcript(p));
    }
    if (chance(0.2)) write(path.join(subagents, 'notes.txt'), 'ignored');
    if (chance(0.15)) {
      const runId = `run-${run(3)}`;
      const runDir = path.join(subagents, 'workflows', runId);
      fs.mkdirSync(runDir, { recursive: true });
      if (chance(0.7)) write(path.join(runDir, `agent-w${run(4)}.meta.json`), metaFile());
      if (chance(0.5)) write(path.join(runDir, `agent-w${run(4)}.jsonl`), transcript(p));
      if (chance(0.3)) fs.mkdirSync(path.join(subagents, 'workflows', `run-${run(3)}`), { recursive: true });
    }
  }

  ops['session-tree'] = {
    count: 300,
    mixed: true,
    disk: true,
    make: () => {
      dirs += 1;
      const dir = path.join(root, `tree-${dirs}`);
      fs.mkdirSync(dir, { recursive: true });
      const sessionId = `00000000-0000-4000-8000-${run(12, '0123456789')}`;
      const p = pool();
      sessionOnDisk(dir, sessionId, p);
      const c = {
        dir,
        sessionId,
        now: Date.now() + int(0, 300_000),
        taskText: chance(0.5),
        gone: chance(0.2),
        home: pick(HOMES),
        task: chance(0.5),
      };
      if (chance(0.3)) c.runningWindowMs = pick([0, 30_000, 120_000]);
      if (chance(0.3)) c.quietMs = pick([0, 60_000, 6e9]);
      return c;
    },
    tsAsync: async (c) => {
      const options = {
        sessionId: c.sessionId,
        projectDir: c.dir,
        watch: false,
        pollIntervalMs: 1e9,
        taskText: c.taskText,
        now: () => c.now,
      };
      if (c.runningWindowMs !== undefined) options.runningWindowMs = c.runningWindowMs;
      if (c.quietMs !== undefined) options.quietMs = c.quietMs;
      const watcher = new core.SessionTreeWatcher(options);
      await watcher.start();
      if (c.gone) watcher.setSessionGone(true);
      const s = watcher.snapshot();
      watcher.stop();
      return {
        wire: treeWire(s.agents, s.roots, wireOptions(c)),
        meta: {
          sessionId: s.sessionId,
          tokens: s.tokens,
          treeTokens: s.treeTokens,
          model: s.model,
          effort: s.effort,
          currentTool: s.currentTool,
          task: s.task,
          toolCalls: s.toolCalls,
          startedAt: s.startedAt,
          lastWriteAt: s.lastWriteAt,
          writeAgeMs: s.writeAgeMs,
          orphans: s.orphans,
          workflowRuns: s.workflowRuns.map((r) => ({
            runId: r.runId,
            agentIds: r.agentIds,
            dir: path.relative(c.dir, r.dir).replace(/\\/g, '/'),
          })),
          dedupeFallbacks: s.dedupeFallbacks,
          warnings: s.warnings,
          bytesRead: s.bytesRead,
          filesTailed: s.filesTailed,
        },
      };
    },
  };

  ops['history-open'] = {
    count: 200,
    mixed: true,
    disk: true,
    make: () => {
      dirs += 1;
      const dir = path.join(root, `store-${dirs}`);
      fs.mkdirSync(dir, { recursive: true });
      const scanHome = pick(HOMES);
      const ids = [];
      const base = Date.now() - int(1, 30) * 86_400_000;
      let tick = 0;
      for (let project = int(0, 4); project > 0; project -= 1) {
        const slug = pick([
          () => core.projectSlugFor(`${scanHome}\\${run(int(1, 8))}`),
          () => `C--proj-${run(4)}`,
          () => `C--work-vault.${run(16, '0123456789abcdef')}`,
          () => core.projectSlugFor(scanHome),
        ])();
        const projectDir = path.join(dir, slug);
        fs.mkdirSync(projectDir, { recursive: true });
        for (let n = int(0, 4); n > 0; n -= 1) {
          const sessionId = chance(0.1) && ids.length > 0 ? pick(ids) : `00000000-0000-4000-8000-${run(12, '0123456789')}`;
          ids.push(sessionId);
          sessionOnDisk(projectDir, sessionId, pool());
          const file = path.join(projectDir, `${sessionId}.jsonl`);
          if (fs.existsSync(file)) {
            // Distinct mtimes: a tie between two copies of one id is a comparator the
            // TypeScript left to the sort (`history.rs`), not something to measure.
            tick += 1;
            const when = new Date(base - tick * 1000 - int(0, 999));
            fs.utimesSync(file, when, when);
          }
        }
        if (chance(0.2)) write(path.join(projectDir, 'notes.txt'), 'not a transcript');
        if (chance(0.1)) fs.mkdirSync(path.join(projectDir, 'connector-downloads'), { recursive: true });
      }
      if (chance(0.2)) write(path.join(dir, 'stray.jsonl'), 'a file at the top is not a project');
      const projects = fs.readdirSync(dir);
      const listing = {};
      if (chance(0.5)) listing.limit = pick([0, 1, 2, 3, 50, 600]);
      if (chance(0.4)) listing.offset = int(0, 6);
      if (chance(0.2)) listing.project = projects.length > 0 && chance(0.7) ? core.projectDisplayFor(pick(projects), scanHome) : 'none';
      const known = () => (ids.length > 0 ? pick(ids) : 'none');
      const open = Array.from({ length: int(0, 5) }, () =>
        pick([known, known, known, known, () => 'none', () => '../../etc/passwd', () => ''])(),
      );
      return {
        dir,
        scanHome,
        now: 1_788_800_000_000 + int(0, 1e9),
        taskText: chance(0.5),
        concurrency: pick([1, 4]),
        list: listing,
        open,
        home: pick(HOMES),
        task: chance(0.5),
      };
    },
    tsAsync: async (c) => {
      const scanner = new core.HistoryScanner({
        projectsDir: c.dir,
        home: c.scanHome,
        indexTtlMs: 0,
        now: () => c.now,
        taskText: c.taskText,
        concurrency: c.concurrency,
      });
      const o = wireOptions(c);
      const first = await scanner.list(c.list);
      const opened = [];
      for (const id of c.open) {
        const history = await scanner.open(id);
        opened.push(history === undefined ? null : snapshot.toWireHistory(history, o));
      }
      const second = await scanner.list(c.list);
      const ids = await scanner.ids();
      const stats = scanner.stats;
      return {
        wire: {
          first: snapshot.toWireHistoryPage(first, o),
          opened,
          second: snapshot.toWireHistoryPage(second, o),
          ids: { generatedAt: ids.generatedAt, sessionIds: ids.sessionIds, total: ids.total, listMs: ids.listMs, warnings: ids.warnings },
        },
        meta: {
          walks: stats.walks,
          stats: stats.stats,
          fileReads: stats.fileReads,
          parses: stats.parses,
          cacheHits: stats.cacheHits,
          cacheMisses: stats.cacheMisses,
          cacheSize: stats.cacheSize,
          evictions: stats.evictions,
        },
      };
    },
  };

  /*
   * The join (`state.ts` against `nazar_core::state`): a generated home — session files,
   * the transcripts their sessions name, sometimes a capture directory and a `limits.json` —
   * joined once at a fixed clock with no agents command, compared as the exact wire text.
   * `lastSeenAt` is the registry's own `Date.now()` in the TypeScript, which no option
   * reaches, so it is set to the case's clock before the text is made; every other field is
   * compared as produced. Codex is joined by `CodexSession::to_view`, compared in lane B.
   */
  const CWDS = ['C:/proj/nazar', 'C:\\Users\\example\\work', 'D:/\u03a9/repo', 'C:/proj/nazar/sub', '/home/example/x'];
  function sessionBody(pid, ids, now) {
    const body = {};
    const set = (key, p, make) => {
      if (chance(p)) body[key] = make();
    };
    // A pid no process can have is refused by design and measured by `session-file`.
    body.pid = pid;
    set('sessionId', 0.85, () => pick(ids));
    set('cwd', 0.9, () => pick(CWDS));
    set('kind', 0.8, () => pick(['interactive', 'background', short()]));
    set('name', 0.6, () => pick([() => `session-${run(3)}`, short, () => prose()])());
    set('status', 0.95, () => pick(['busy', 'idle', 'waiting', 'thinking', 3]));
    set('startedAt', 0.85, () => (chance(0.9) ? now - int(0, 600_000) : pick(['x', -1])));
    set('updatedAt', 0.85, () => now - int(0, 60_000));
    set('statusUpdatedAt', 0.6, () => now - int(0, 60_000));
    set('version', 0.8, () => pick(['2.1.263', short()]));
    return pick([() => JSON.stringify(body), () => JSON.stringify(body), () => JSON.stringify(body), () => '{ not json'])();
  }
  function captureText(sessionId, now) {
    const payload = {};
    if (chance(0.7)) payload.effort = { level: pick(['low', 'medium', 'high', 'xhigh', short()]) };
    if (chance(0.7)) payload.model = { id: pick(MODELS), display_name: pick(['Fable 5.1', 'Opus 5', short()]) };
    if (chance(0.7)) payload.cost = { total_cost_usd: pick([() => rnd3(), () => 0, () => '1'])() };
    if (chance(0.7)) payload.context_window = { used_percentage: int(0, 100), context_window_size: pick([200_000, 1_000_000]), total_input_tokens: int(0, 1e6) };
    if (chance(0.5)) payload.rate_limits = { five_hour: { used_percentage: int(0, 100), resets_at: int(1.7e9, 1.9e9) }, seven_day: { used_percentage: int(0, 100), resets_at: int(1.7e9, 1.9e9) } };
    const doc = {
      schemaVersion: chance(0.95) ? 1 : 2,
      updatedAt: chance(0.9) ? new Date(now - int(0, 200_000)).toISOString() : short(),
      wrapper: 'nazar-statusline/0.1.0',
      sessionId,
      payload,
    };
    return chance(0.95) ? JSON.stringify(doc) : '{ not json';
  }
  const rnd3 = () => Math.round(Math.random() * 1e6) / 1e3;
  function limitsText(now) {
    const window = () => ({
      percent: pick([() => int(0, 100), () => 12.5, () => undefined])(),
      resetsAt: new Date(now + int(0, 6e8)).toISOString(),
      windowMinutes: pick([300, 10_080]),
      state: pick(['ok', 'ok', 'stale', 'error', 'future']),
    });
    const doc = {
      schemaVersion: chance(0.95) ? 1 : 7,
      updatedAt: new Date(now - int(0, 100_000)).toISOString(),
      providers: {
        claude: { configured: chance(0.8), plan: 'max_20x', source: 'endpoint', windows: { five_hour: window(), seven_day: window() } },
        ...(chance(0.6) ? { codex: { configured: true, plan: 'plus', windows: { primary: window(), secondary: window() } } } : {}),
      },
    };
    return chance(0.9) ? JSON.stringify(doc) : '[]';
  }

  ops.join = {
    count: 150,
    mixed: true,
    disk: true,
    make: () => {
      dirs += 1;
      const home = path.join(root, `home-${dirs}`);
      const now = 1_788_800_000_000 + int(0, 1e9);
      const sessionsDir = path.join(home, 'sessions');
      const projectsDir = path.join(home, 'projects');
      const ids = Array.from({ length: int(1, 4) }, () => `00000000-0000-4000-8000-${run(12, '0123456789')}`);
      const pids = [...new Set(Array.from({ length: int(0, 5) }, () => int(1000, 99_999)))];
      if (chance(0.95)) {
        fs.mkdirSync(sessionsDir, { recursive: true });
        for (const pid of pids) write(path.join(sessionsDir, `${pid}.json`), sessionBody(pid, ids, now));
        if (chance(0.1)) write(path.join(sessionsDir, `${int(1, 999)}.abc.key`), 'never read');
      }
      for (const id of ids) {
        const cwd = pick(CWDS);
        for (const one of chance(0.5) ? CWDS : [cwd]) {
          if (chance(0.6)) sessionOnDisk(path.join(projectsDir, core.projectSlugFor(one)), id, pool());
        }
      }
      const c = { sessionsDir, projectsDir, now, alive: pids.filter(() => chance(0.7)), taskText: chance(0.5), home: pick(HOMES), task: chance(0.5) };
      if (chance(0.6)) {
        c.capturesDir = path.join(home, 'statusline');
        fs.mkdirSync(c.capturesDir, { recursive: true });
        for (const id of ids) if (chance(0.6)) write(path.join(c.capturesDir, `${id}.json`), captureText(id, now));
        if (chance(0.2)) write(path.join(c.capturesDir, 'chain.json'), '{"command":"x"}');
        if (chance(0.1)) write(path.join(c.capturesDir, `${run(8)}.json`), captureText(undefined, now));
      }
      if (chance(0.5)) {
        c.limitsFile = path.join(home, 'limits.json');
        if (chance(0.85)) write(c.limitsFile, limitsText(now));
      }
      return c;
    },
    tsAsync: async (c) => {
      const registry = new core.SessionRegistry({
        sessionsDir: c.sessionsDir,
        watch: false,
        runAgents: null,
        isAlive: (pid) => c.alive.includes(pid),
      });
      const state = new core.NazarState({
        registry,
        projectsDir: c.projectsDir,
        captures: c.capturesDir === undefined ? null : new core.StatuslineCaptures({ dir: c.capturesDir, watch: false }),
        limits: c.limitsFile === undefined ? null : new core.LimitsWatcher({ file: c.limitsFile, watch: false }),
        codex: null,
        statusLines: null,
        coalesceMs: 1e9,
        now: () => c.now,
        createTree: (session, projectDir) =>
          new core.SessionTreeWatcher({ sessionId: session.id, projectDir, watch: false, pollIntervalMs: 1e9, taskText: c.taskText, now: () => c.now }),
      });
      await state.start();
      // `start()` awaits only the trees its own sync started; the registry's first change
      // started them a moment earlier without waiting. Let every first pass land, as the
      // coalesced publish 60 ms later would, and publish once settled.
      await new Promise((resolve) => setTimeout(resolve, 25));
      const s = state.publish();
      const trees = state.trees?.size;
      const sessionFiles = registry.sessionFiles;
      state.stop();
      const wire = snapshot.toWireState(s, wireOptions(c));
      for (const session of wire.sessions) if ('lastSeenAt' in session) session.lastSeenAt = c.now;
      return { wire, meta: { trees, sessionFiles } };
    },
  };

  for (const spec of Object.values(ops)) {
    if (spec.tsAsync !== undefined) {
      spec.ts = (c) => {
        if (!settled.has(c)) throw new Error('a disk case was not settled');
        return settled.get(c);
      };
    }
  }

  return {
    ops,
    /** Run the TypeScript over every disk case, one at a time, before anything compares. */
    async settle(cases) {
      for (const c of cases) {
        const spec = ops[c.op];
        if (spec?.tsAsync !== undefined) settled.set(c, await spec.tsAsync(c));
      }
    },
    root,
    cleanup() {
      fs.rmSync(root, { recursive: true, force: true });
    },
  };
}
