/**
 * The JSON the canvas receives, as TypeScript types.
 *
 * These are the shapes `nazar_core::wire` serialises — `WireState`, `WireSession`,
 * `WireAgent` and the rest — and nothing more: a field the wire does not carry is not
 * declared here, so the canvas cannot start reading one by accident. **They must change
 * with that module.** A field added there is invisible here until it is added here too,
 * and a field dropped there is a compile error in every place that still reads it.
 *
 * The rules the serialiser follows, which is why the types look the way they do:
 *
 * - **Absent, not zero.** A field the wire marks `skip_serializing_if` is optional here,
 *   and absent means the source did not say. It is never drawn as `0`.
 * - **No `host`.** Every session is read on this machine.
 * - **No `toolUseId`.** The wire drops it from every agent.
 * - **Task text is opt-in.** `task` on a session, a history and an agent, and
 *   `description` on an agent, are present only when this page asked for task text.
 *
 * Type only: nothing here exists at run time.
 */

/* ------------------------------------------------------------------ *
 * Closed vocabularies
 * ------------------------------------------------------------------ */

/** Which runtime a session belongs to. The badge on the card. */
export type Provider = 'claude' | 'codex';

/** Claude Code's session status, plus Nazar's `unknown` for "the source did not say". */
export type SessionStatus = 'busy' | 'idle' | 'waiting' | 'unknown';

/**
 * Nazar's liveness verdict, which is not Claude Code's `status`: `alive` answered a
 * probe on this pass, `unknown` did not. Never "still running".
 */
export type SessionState = 'alive' | 'unknown';

/** Which sources described a session on the last pass. */
export type SessionSource = 'files' | 'command' | 'files+command';

/** A subagent's state. */
export type AgentState = 'running' | 'done' | 'unknown';

/** Which signal ended a subagent. Absent unless it is `done`. */
export type AgentDoneSignal = 'parent-result' | 'session-gone' | 'quiet-turn';

/** Why a session will never produce a status-line capture, when that is knowable. */
export type CaptureBlockReason = 'project statusLine';

/** Why the canvas has nothing to draw. */
export type EmptyReason = 'noConfigDir' | 'noSessions' | 'staleSessions';

/** Where the numbers on the quota strip came from. */
export type QuotaSource = 'limits.json' | 'statusline';

/* ------------------------------------------------------------------ *
 * Sessions and their trees (`WireState`, `WireSession`, `WireAgent`)
 * ------------------------------------------------------------------ */

/** Token counters (`WireTokens`). Each one absent until something was counted. */
export interface SessionTokens {
  readonly in?: number;
  readonly out?: number;
  readonly cacheRead?: number;
  readonly cacheWrite?: number;
}

/**
 * How full a session's context window is (`WireContextWindow`). Only a status-line
 * capture knows, so the whole object is absent on a machine without the wrapper.
 */
export interface SessionContextWindow {
  readonly used?: number;
  readonly size?: number;
  /** The payload's own percentage, not `used / size` computed here. */
  readonly percent?: number;
}

/** One subagent (`WireAgent`). */
export interface Agent {
  readonly id: string;
  readonly sessionId: string;
  readonly spawnDepth: number;
  readonly agentType: string;
  readonly state: AgentState;
  readonly parentAgentId?: string;
  /** Shortcut form (`opus`). */
  readonly model?: string;
  /** Full model id. */
  readonly modelId?: string;
  /** Set when the agent belongs to a workflow run. */
  readonly workflowRunId?: string;
  /** True when its written parent did not resolve; the node hangs off the session. */
  readonly orphan?: boolean;
  readonly startedAt?: number;
  /** Only ever set on a `done` agent. */
  readonly endedAt?: number;
  readonly durationMs?: number;
  readonly toolCalls?: number;
  readonly effort?: string;
  readonly tokens?: SessionTokens;
  readonly currentTool?: string;
  /** When its transcript was last appended to. */
  readonly lastWriteAt?: number;
  /** Age of that write when the snapshot was built. */
  readonly writeAgeMs?: number;
  readonly doneSignal?: AgentDoneSignal;
  /** Task text only: the `Agent` tool's short description. */
  readonly description?: string;
  /** Task text only: the brief it was launched with. */
  readonly task?: string;
}

/** A node of a session's subagent forest (`WireAgentNode`). */
export interface AgentNode {
  readonly agent: Agent;
  readonly children: readonly AgentNode[];
}

/** The fields of one session that come from its registry entry and transcript. */
export interface Session {
  /** Claude Code's session id, or `pid-<pid>` when no source gave one. */
  readonly id: string;
  readonly provider: Provider;
  /**
   * The process behind the session, or `0` when its provider names none (a Codex
   * rollout). The canvas draws `0` as unknown and offers no jump for it.
   */
  readonly pid: number;
  readonly status: SessionStatus;
  readonly state: SessionState;
  readonly source: SessionSource;
  /** Epoch ms of the last pass in which a source still listed the session. */
  readonly lastSeenAt: number;
  /** Subagents, flat. */
  readonly agents: readonly Agent[];
  /** Redacted. */
  readonly cwd?: string;
  /** Redacted. */
  readonly name?: string;
  /** `interactive` or `background`. */
  readonly kind?: string;
  readonly waitingFor?: string;
  readonly model?: string;
  readonly effort?: string;
  /** Claude Code version that wrote the session file. */
  readonly version?: string;
  readonly startedAt?: number;
  /** The session file's `updatedAt`. */
  readonly lastWriteAt?: number;
  /** When the session's status last changed. */
  readonly statusUpdatedAt?: number;
  readonly currentTool?: string;
  /** Task text only: the last human turn. */
  readonly task?: string;
  readonly tokens?: SessionTokens;
  /** From a status-line capture. */
  readonly contextWindow?: SessionContextWindow;
  /** From a status-line capture. Dollars. */
  readonly costUsd?: number;
  /** When that capture was taken. */
  readonly capturedAt?: number;
  /** Set only when there is no capture and the reason is knowable. */
  readonly captureBlockedBy?: CaptureBlockReason;
}

/** One session as the canvas draws it (`WireSession`): the session plus its tree. */
export interface SessionView extends Session {
  /** Subagents, as a forest. */
  readonly roots: readonly AgentNode[];
  /** Agents whose written parent did not resolve. */
  readonly orphans: readonly string[];
  /** True once a tree pass has completed for this session. */
  readonly treeRead: boolean;
  /** `tool_use` blocks in the session's own transcript. */
  readonly toolCalls?: number;
  /** When the session transcript was last appended to. */
  readonly transcriptAt?: number;
  /** Age of that write when the snapshot was built. */
  readonly writeAgeMs?: number;
  /** Session plus every subagent under it. */
  readonly treeTokens?: SessionTokens;
}

/* ------------------------------------------------------------------ *
 * The quota strip (`WireQuota`)
 * ------------------------------------------------------------------ */

/** One quota window (`WireQuotaWindow`). */
export interface QuotaWindow {
  /** The key it was written under: `five_hour`, `secondary`, … */
  readonly key: string;
  /** `ok` | `stale` | `error`, or whatever a newer writer used. */
  readonly state: string;
  /** 0-100, unrounded. Absent when unknown, never drawn as `0`. */
  readonly percent?: number;
  /** Epoch ms. */
  readonly resetsAt?: number;
  readonly windowMinutes?: number;
  /** Short reason a window is stale or in error. */
  readonly error?: string;
  /** Model a weekly window is scoped to. */
  readonly model?: string;
  /** True when only the opt-in detailed mode could have produced it. */
  readonly detailed?: boolean;
}

/** One provider's block (`WireQuotaProvider`). `configured: false` is an answer. */
export interface QuotaProvider {
  readonly name: string;
  readonly configured: boolean;
  readonly windows: readonly QuotaWindow[];
  readonly plan?: string;
  readonly source?: string;
  /** Epoch ms: when the source produced the numbers. */
  readonly sourceAt?: number;
  /** Key of the window with the highest percentage. */
  readonly binding?: string;
}

/** Everything the strip draws, and where it came from (`WireQuota`). */
export interface Quota {
  readonly source: QuotaSource;
  readonly providers: readonly QuotaProvider[];
  /** When the source document was last written. */
  readonly updatedAt?: number;
}

/* ------------------------------------------------------------------ *
 * The whole frame (`WireState`, `WireEmpty`, `WireSessionEnded`)
 * ------------------------------------------------------------------ */

/** Why an empty canvas is empty (`WireEmpty`). Present only when nothing is drawn. */
export interface EmptyDiagnosis {
  readonly reason: EmptyReason;
  /** Whether the last liveness gate reached `claude agents --json`. */
  readonly agentsOk: boolean;
  /** Session files on disk, alive or not. */
  readonly sessionFiles: number;
  /** Whether the status-line wrapper is installed. */
  readonly wrapper: boolean;
}

/** One state frame (`WireState`): what `/api/state` answers and each stream frame carries. */
export interface StateSnapshot {
  /** Epoch ms the snapshot was built. The canvas ages everything from it. */
  readonly generatedAt: number;
  readonly sessions: readonly SessionView[];
  /** Whether the last liveness gate reached `claude agents --json`. */
  readonly commandAvailable: boolean;
  /** Malformed session files skipped so far. */
  readonly warnings: number;
  /** Absent when neither quota source exists, which hides the strip. */
  readonly quota?: Quota;
  /** Absent whenever there is something on the canvas. */
  readonly empty?: EmptyDiagnosis;
}

/** The one stream frame that is not a whole state (`WireSessionEnded`). */
export interface SessionEnded {
  readonly type: 'session-ended';
  readonly id: string;
  /** Epoch ms at which the registry stopped holding it. */
  readonly at: number;
  /** Redacted. */
  readonly name?: string;
  /** Redacted. */
  readonly cwd?: string;
}

/* ------------------------------------------------------------------ *
 * History (`WireHistory*`)
 * ------------------------------------------------------------------ */

/**
 * One row of the history listing (`WireHistorySummary`). Never carries task text.
 * The measured fields are absent until the session has been opened once.
 */
export interface HistorySummary {
  readonly sessionId: string;
  /** Redacted project label. */
  readonly project: string;
  readonly transcriptBytes: number;
  /** When the transcript was last appended to. */
  readonly lastWriteAt: number;
  /** True once the measured fields come from a real read of the transcript. */
  readonly hydrated: boolean;
  readonly agentCount?: number;
  readonly firstWriteAt?: number;
  readonly durationMs?: number;
  readonly model?: string;
  readonly tokens?: SessionTokens;
  readonly treeTokens?: SessionTokens;
}

/** One frozen past session (`WireHistory`): the same tree the live canvas draws. */
export interface History {
  readonly sessionId: string;
  /** Redacted project label. */
  readonly project: string;
  readonly agentCount: number;
  readonly agents: readonly Agent[];
  readonly roots: readonly AgentNode[];
  readonly orphans: readonly string[];
  /** Lines keyed on `message.id` alone for want of a `requestId`. */
  readonly dedupeFallbacks: number;
  /** Bytes read to build it. Zero on a cache hit. */
  readonly bytesRead: number;
  /** Never filled by the reader; redacted if it ever is. */
  readonly cwd?: string;
  readonly firstWriteAt?: number;
  readonly lastWriteAt?: number;
  readonly durationMs?: number;
  readonly model?: string;
  readonly effort?: string;
  /** Task text only. */
  readonly task?: string;
  readonly toolCalls?: number;
  readonly tokens?: SessionTokens;
  readonly treeTokens?: SessionTokens;
}

/** One page of the history listing (`WireHistoryPage`). */
export interface HistoryListPage {
  readonly generatedAt: number;
  /** Sessions found, before paging. */
  readonly total: number;
  readonly offset: number;
  /** Newest write first. */
  readonly sessions: readonly HistorySummary[];
  /** Redacted project labels in the whole listing, newest first. */
  readonly projects: readonly string[];
  /** Milliseconds the directory walk took. */
  readonly listMs: number;
  /** Project directories that could not be read. */
  readonly warnings: number;
  /** Present when more sessions follow this page. */
  readonly nextOffset?: number;
}

/** Every session id in the history store, unpaged (`WireHistoryIds`). */
export interface HistoryIds {
  readonly generatedAt: number;
  /** Newest write first. */
  readonly sessionIds: readonly string[];
  readonly total: number;
  readonly listMs: number;
  readonly warnings: number;
}
