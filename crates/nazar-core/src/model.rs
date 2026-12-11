//! Nazar's node model: what one session, one subagent, one quota window and one past
//! session are, in memory.
//!
//! The port of `packages/core/src/types.ts` plus the types `state.ts`, `quota.ts`,
//! `limits-file.ts` and `history.ts` declare for the snapshot. Two things changed with the
//! move to a desktop-only application, and nothing else did:
//!
//! - [`Provider`] is `claude` or `codex`. Hermes was only ever reached through the ssh
//!   remotes, and the remotes are gone.
//! - There is no `host` on [`Session`] or [`SessionEnded`], for the same reason.
//!
//! **Absent is not zero.** A field no source filled is `None` and stays `None` all the way
//! to the wire, where it is not written at all (`docs/pinned-internal-formats.md`, rule 3).
//!
//! **Numbers.** Every number that comes out of somebody else's file — a timestamp, a token
//! count, a cost, a percentage, a depth — is an `f64`, because the TypeScript held it as a
//! JavaScript number and printed it as one: a fractional `mtimeMs` or a token count written
//! as `1.5` reaches the canvas as it was read. A number Nazar itself counts (warnings, files,
//! tool calls, bytes, page offsets) is a `u64`, and a process id is a `u32`.
//!
//! These types are plain data. They carry no serde `Serialize`: the only serialised form of
//! any of them is the wire form in [`crate::wire`], rebuilt field by field from a closed
//! list. `Deserialize` exists only behind the `deserialize` feature, for tests and the
//! differential oracle; a reader never deserialises a source file into one of these.

use serde::Serialize;

#[cfg(feature = "deserialize")]
use serde::Deserialize;

/// The `pid` a session gets when its provider does not expose one: a Codex rollout names
/// no process. The canvas draws it as unknown and offers no jump.
pub const NO_PID: u32 = 0;

/// Which agent runtime a session belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
#[cfg_attr(feature = "deserialize", derive(Deserialize))]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    /// Claude Code: a session file, a transcript, a subagent tree.
    #[default]
    Claude,
    /// Codex: one append-only rollout per thread, no process id.
    Codex,
}

impl Provider {
    /// The wire spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
        }
    }
}

/// The three statuses Claude Code writes, plus `unknown` for "the source did not say".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
#[cfg_attr(feature = "deserialize", derive(Deserialize))]
#[serde(rename_all = "lowercase")]
pub enum SessionStatus {
    /// Working on a turn.
    Busy,
    /// Waiting for the next prompt.
    Idle,
    /// Waiting for the user: a permission prompt, a question.
    Waiting,
    /// Nothing said, or something never observed. Never "probably fine".
    #[default]
    Unknown,
}

/// The statuses a source may name. Anything else reads as [`SessionStatus::Unknown`].
pub const KNOWN_SESSION_STATUS: [&str; 3] = ["busy", "idle", "waiting"];

/// What a `waiting` session may be waiting for, as documented. Typed as a string on the
/// session, because an unexpected value has to reach the canvas rather than be dropped.
pub const KNOWN_WAITING_FOR: [&str; 4] = [
    "permission prompt",
    "input needed",
    "sandbox request",
    "dialog open",
];

/// `toSessionStatus`: a value never observed is not trusted.
#[must_use]
pub fn to_session_status(value: &serde_json::Value) -> SessionStatus {
    match value.as_str() {
        Some("busy") => SessionStatus::Busy,
        Some("idle") => SessionStatus::Idle,
        Some("waiting") => SessionStatus::Waiting,
        _ => SessionStatus::Unknown,
    }
}

/// Nazar's liveness verdict, which is not Claude Code's status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
#[cfg_attr(feature = "deserialize", derive(Deserialize))]
#[serde(rename_all = "lowercase")]
pub enum SessionState {
    /// The process answered the liveness probe on this pass.
    Alive,
    /// It did not. Never "still running"; survives one liveness gate and is removed.
    #[default]
    Unknown,
}

/// Which sources described a session on the last pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
#[cfg_attr(feature = "deserialize", derive(Deserialize))]
pub enum SessionSource {
    /// The session file alone.
    #[default]
    #[serde(rename = "files")]
    Files,
    /// `claude agents --json` alone.
    #[serde(rename = "command")]
    Command,
    /// Both.
    #[serde(rename = "files+command")]
    FilesAndCommand,
}

/// A subagent's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
#[cfg_attr(feature = "deserialize", derive(Deserialize))]
#[serde(rename_all = "lowercase")]
pub enum AgentState {
    /// Written to within the running window.
    Running,
    /// Ended by one of the three signals in [`AgentDoneSignal`].
    Done,
    /// Neither: silence alone is never `done`.
    #[default]
    Unknown,
}

/// Which signal ended a subagent (`agent-done.ts`). Absent unless the agent is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[cfg_attr(feature = "deserialize", derive(Deserialize))]
#[serde(rename_all = "kebab-case")]
pub enum AgentDoneSignal {
    /// The parent transcript carries the `Agent` tool's completed result.
    ParentResult,
    /// The owning session is no longer running.
    SessionGone,
    /// A closing assistant turn, quiet for the whole guard window.
    QuietTurn,
}

/// Why a session has no capture, when the reason is knowable (WP4f).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[cfg_attr(feature = "deserialize", derive(Deserialize))]
pub enum CaptureBlockReason {
    /// The project's own `statusLine` replaced the wrapper.
    #[serde(rename = "project statusLine")]
    ProjectStatusLine,
}

/// Token counters. Each one absent until a source filled it.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[cfg_attr(feature = "deserialize", derive(Deserialize), serde(default))]
pub struct SessionTokens {
    /// `input_tokens` (wire `in`).
    #[cfg_attr(feature = "deserialize", serde(rename = "in"))]
    pub input: Option<f64>,
    /// `output_tokens` (wire `out`).
    #[cfg_attr(feature = "deserialize", serde(rename = "out"))]
    pub output: Option<f64>,
    /// `cache_read_input_tokens` (wire `cacheRead`).
    #[cfg_attr(feature = "deserialize", serde(rename = "cacheRead"))]
    pub cache_read: Option<f64>,
    /// `cache_creation_input_tokens` (wire `cacheWrite`).
    #[cfg_attr(feature = "deserialize", serde(rename = "cacheWrite"))]
    pub cache_write: Option<f64>,
}

/// How full a session's context window is. Only a status-line capture knows.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[cfg_attr(feature = "deserialize", derive(Deserialize), serde(default))]
pub struct SessionContextWindow {
    /// Tokens in the window.
    pub used: Option<f64>,
    /// The window's size.
    pub size: Option<f64>,
    /// The payload's own `used_percentage`, never recomputed.
    pub percent: Option<f64>,
}

/// A subagent under a session.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(
    feature = "deserialize",
    derive(Deserialize),
    serde(default, rename_all = "camelCase")
)]
pub struct Agent {
    /// The agent id, from the file name.
    pub id: String,
    /// The owning session's id.
    pub session_id: String,
    /// The parent agent, when this is not a root.
    pub parent_agent_id: Option<String>,
    /// Depth in the tree: the written `spawnDepth` when it is a positive integer, else the
    /// parent's plus one.
    pub spawn_depth: f64,
    /// `general-purpose`, `Explore`, …
    pub agent_type: String,
    /// Shortcut model name from `meta.json` (`opus`).
    pub model: Option<String>,
    /// Full model id from the parent's `toolUseResult.resolvedModel`.
    pub model_id: Option<String>,
    /// User-authored label from `meta.json`, at most 200 characters. Prose: only crosses
    /// the wire with task text on.
    pub description: Option<String>,
    /// The brief this subagent was launched with. Prose: absent unless the reader was asked
    /// for task text.
    pub task: Option<String>,
    /// The parent's `Agent` tool-use id. Never on the wire.
    pub tool_use_id: Option<String>,
    /// Set when the agent lives under `subagents/workflows/<runId>/`.
    pub workflow_run_id: Option<String>,
    /// True when `parent_agent_id` names an agent this session has no meta file for.
    pub orphan: Option<bool>,
    /// First transcript line's timestamp.
    pub started_at: Option<f64>,
    /// When the agent stopped. Only on a `done` agent.
    pub ended_at: Option<f64>,
    /// How long it ran.
    pub duration_ms: Option<f64>,
    /// `tool_use` blocks in its transcript.
    pub tool_calls: Option<u64>,
    /// Reasoning effort.
    pub effort: Option<String>,
    /// Its own deduplicated tokens.
    pub tokens: Option<SessionTokens>,
    /// The tool it is running now.
    pub current_tool: Option<String>,
    /// `mtimeMs` of its transcript.
    pub last_write_at: Option<f64>,
    /// Age of that write at snapshot time.
    pub write_age_ms: Option<f64>,
    /// Running, done or unknown.
    pub state: AgentState,
    /// Which signal ended it. Only when `state` is `done`.
    pub done_signal: Option<AgentDoneSignal>,
}

/// A node of the per-session tree: an agent and the agents it spawned.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "deserialize", derive(Deserialize), serde(default))]
pub struct AgentNode {
    /// The agent.
    pub agent: Agent,
    /// What it spawned.
    pub children: Vec<AgentNode>,
}

/// One agent session, as far as its provider's sources can describe it.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(
    feature = "deserialize",
    derive(Deserialize),
    serde(default, rename_all = "camelCase")
)]
pub struct Session {
    /// The session id when a source gave one, otherwise `pid-<pid>`. Codex: the thread id.
    pub id: String,
    /// Which runtime.
    pub provider: Provider,
    /// The process appending to this session's files, or [`NO_PID`].
    pub pid: u32,
    /// Working directory. A path: redacted on the wire.
    pub cwd: Option<String>,
    /// `interactive` or `background`.
    pub kind: Option<String>,
    /// A name a user may have typed. Redacted on the wire.
    pub name: Option<String>,
    /// Claude Code's status.
    pub status: SessionStatus,
    /// What a waiting session waits for. Only `claude agents --json` says.
    pub waiting_for: Option<String>,
    /// From the transcript.
    pub model: Option<String>,
    /// From the transcript or a capture.
    pub effort: Option<String>,
    /// When it started.
    pub started_at: Option<f64>,
    /// `updatedAt` of the session file.
    pub last_write_at: Option<f64>,
    /// When the status last changed, per the session file.
    pub status_updated_at: Option<f64>,
    /// Claude Code version that wrote the session file.
    pub version: Option<String>,
    /// From a status-line capture.
    pub context_window: Option<SessionContextWindow>,
    /// Dollars, from a status-line capture.
    pub cost_usd: Option<f64>,
    /// When that capture was taken.
    pub captured_at: Option<f64>,
    /// Set only when there is no capture and the reason is knowable.
    pub capture_blocked_by: Option<CaptureBlockReason>,
    /// Deduplicated by `(message.id, requestId)`.
    pub tokens: Option<SessionTokens>,
    /// The tool running now.
    pub current_tool: Option<String>,
    /// The last human turn. Prose: absent unless the reader was asked for task text.
    pub task: Option<String>,
    /// Its subagents, flat.
    pub agents: Vec<Agent>,
    /// Nazar's liveness verdict.
    pub state: SessionState,
    /// Which sources described it on this pass.
    pub source: SessionSource,
    /// Epoch ms of the last pass in which a source listed it.
    pub last_seen_at: f64,
}

/// A session as the canvas sees it: the registry's [`Session`] plus its tree.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(
    feature = "deserialize",
    derive(Deserialize),
    serde(default, rename_all = "camelCase")
)]
pub struct SessionView {
    /// Everything the registry knows.
    #[cfg_attr(feature = "deserialize", serde(flatten))]
    pub session: Session,
    /// The subagent forest.
    pub roots: Vec<AgentNode>,
    /// Session plus every subagent, each deduplicated separately.
    pub tree_tokens: Option<SessionTokens>,
    /// Agents whose written parent did not resolve.
    pub orphans: Vec<String>,
    /// `tool_use` blocks in the session's own transcript.
    pub tool_calls: Option<u64>,
    /// `mtimeMs` of the session transcript.
    pub transcript_at: Option<f64>,
    /// Age of that write at snapshot time.
    pub write_age_ms: Option<f64>,
    /// True once a tree pass has completed for this session.
    pub tree_read: bool,
}

/// Why the canvas has nothing to draw (N-WP20).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[cfg_attr(feature = "deserialize", derive(Deserialize))]
#[serde(rename_all = "camelCase")]
pub enum EmptyReason {
    /// The sessions directory does not exist.
    NoConfigDir,
    /// It exists and holds no session file.
    NoSessions,
    /// Session files exist and no process behind them is alive.
    StaleSessions,
}

/// What an empty canvas may say for itself. Present only when there is nothing to draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    feature = "deserialize",
    derive(Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct EmptyDiagnosis {
    /// Which of the three.
    pub reason: EmptyReason,
    /// Whether the last liveness gate reached `claude agents --json`.
    pub agents_ok: bool,
    /// Session files on disk right now.
    pub session_files: u64,
    /// Whether the status-line wrapper is installed.
    pub wrapper: bool,
}

/// Where the quota strip's numbers came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
#[cfg_attr(feature = "deserialize", derive(Deserialize))]
pub enum QuotaSource {
    /// `~/.nazar/limits.json`.
    #[default]
    #[serde(rename = "limits.json")]
    LimitsJson,
    /// The newest status-line capture.
    #[serde(rename = "statusline")]
    Statusline,
}

/// One quota window. Identical to `limits.json`'s own (`LimitsWindow` in the TypeScript).
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(
    feature = "deserialize",
    derive(Deserialize),
    serde(default, rename_all = "camelCase")
)]
pub struct QuotaWindow {
    /// `five_hour`, `seven_day`, `seven_day_<model>`, …; open-ended.
    pub key: String,
    /// 0-100. Absent when unknown, never drawn as `0`.
    pub percent: Option<f64>,
    /// Epoch ms.
    pub resets_at: Option<f64>,
    /// Length of the window.
    pub window_minutes: Option<f64>,
    /// `ok` | `stale` | `error`, or whatever a newer writer used.
    pub state: String,
    /// Short reason a window is stale or in error.
    pub error: Option<String>,
    /// Model a weekly window is scoped to.
    pub model: Option<String>,
    /// Only the opt-in detailed mode produces it.
    pub detailed: Option<bool>,
}

/// One provider's block on the strip (`LimitsProvider` in the TypeScript).
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(
    feature = "deserialize",
    derive(Deserialize),
    serde(default, rename_all = "camelCase")
)]
pub struct QuotaProvider {
    /// `claude`, `codex`, …
    pub name: String,
    /// `false` is a real answer, not an absence.
    pub configured: bool,
    /// Plan name.
    pub plan: Option<String>,
    /// Where the provider's numbers came from.
    pub source: Option<String>,
    /// When the source produced them.
    pub source_at: Option<f64>,
    /// The window with the highest percentage, recomputed by the reader.
    pub binding: Option<String>,
    /// Its windows.
    pub windows: Vec<QuotaWindow>,
}

/// Everything the quota strip draws.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(
    feature = "deserialize",
    derive(Deserialize),
    serde(default, rename_all = "camelCase")
)]
pub struct Quota {
    /// Which source won.
    pub source: QuotaSource,
    /// When the source document was last written.
    pub updated_at: Option<f64>,
    /// The blocks.
    pub providers: Vec<QuotaProvider>,
}

/// One whole snapshot: what one canvas frame carries.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(
    feature = "deserialize",
    derive(Deserialize),
    serde(default, rename_all = "camelCase")
)]
pub struct StateSnapshot {
    /// Epoch ms this snapshot was built.
    pub generated_at: f64,
    /// Claude sessions first, in registry order, then Codex sessions.
    pub sessions: Vec<SessionView>,
    /// Whether the last liveness gate reached `claude agents --json`.
    pub command_available: bool,
    /// Malformed session files skipped so far.
    pub warnings: u64,
    /// The quota strip, or absent when neither source exists.
    pub quota: Option<Quota>,
    /// Why there is nothing on the canvas, only when there is nothing on it.
    pub empty: Option<EmptyDiagnosis>,
}

/// One session that has ended (N-WP16).
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(
    feature = "deserialize",
    derive(Deserialize),
    serde(default, rename_all = "camelCase")
)]
pub struct SessionEnded {
    /// The session's id, or `pid-<pid>`.
    pub id: String,
    /// What it was called. Redacted on the wire.
    pub name: Option<String>,
    /// Where it ran. Redacted on the wire.
    pub cwd: Option<String>,
    /// Epoch ms at which the registry stopped holding it.
    pub at: f64,
}

/// One past session as the history list shows it, built from a listing alone.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(
    feature = "deserialize",
    derive(Deserialize),
    serde(default, rename_all = "camelCase")
)]
pub struct HistorySummary {
    /// The session id.
    pub session_id: String,
    /// The project slug, home collapsed to `~`.
    pub project: String,
    /// Size of the session transcript on disk.
    pub transcript_bytes: u64,
    /// `mtimeMs` of the session transcript.
    pub last_write_at: f64,
    /// `agent-*.meta.json` files in its `subagents/`.
    pub agent_count: Option<u64>,
    /// True once the fields below come from a real read.
    pub hydrated: bool,
    /// Timestamp of the first line.
    pub first_write_at: Option<f64>,
    /// First line to last.
    pub duration_ms: Option<f64>,
    /// Model.
    pub model: Option<String>,
    /// The session's own tokens.
    pub tokens: Option<SessionTokens>,
    /// The session plus every subagent.
    pub tree_tokens: Option<SessionTokens>,
}

/// One past session, frozen.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(
    feature = "deserialize",
    derive(Deserialize),
    serde(default, rename_all = "camelCase")
)]
pub struct History {
    /// The session id.
    pub session_id: String,
    /// The project label.
    pub project: String,
    /// Declared by the node model and never filled: a transcript's `cwd` is never read.
    pub cwd: Option<String>,
    /// Timestamp of the first line.
    pub first_write_at: Option<f64>,
    /// `mtimeMs` of the session transcript.
    pub last_write_at: Option<f64>,
    /// First line to last.
    pub duration_ms: Option<f64>,
    /// Model.
    pub model: Option<String>,
    /// Effort.
    pub effort: Option<String>,
    /// The last human turn. Prose: absent unless the scanner was asked for task text.
    pub task: Option<String>,
    /// The session's own tokens.
    pub tokens: Option<SessionTokens>,
    /// The session plus every subagent.
    pub tree_tokens: Option<SessionTokens>,
    /// `tool_use` blocks in the session's own transcript.
    pub tool_calls: Option<u64>,
    /// Subagents.
    pub agent_count: u64,
    /// Every agent, flat.
    pub agents: Vec<Agent>,
    /// The forest.
    pub roots: Vec<AgentNode>,
    /// Agents whose written parent did not resolve.
    pub orphans: Vec<String>,
    /// Lines keyed on `message.id` alone.
    pub dedupe_fallbacks: u64,
    /// Bytes pulled off disk to build this. Zero on a cache hit.
    pub bytes_read: u64,
}

/// One page of the history listing.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(
    feature = "deserialize",
    derive(Deserialize),
    serde(default, rename_all = "camelCase")
)]
pub struct HistoryListPage {
    /// When the page was built.
    pub generated_at: f64,
    /// Sessions found, before `limit` and `offset`.
    pub total: u64,
    /// Sessions skipped.
    pub offset: u64,
    /// Newest write first.
    pub sessions: Vec<HistorySummary>,
    /// Project labels in the whole listing, newest first.
    pub projects: Vec<String>,
    /// Set when more sessions follow.
    pub next_offset: Option<u64>,
    /// Milliseconds the walk took. Zero on a cached index.
    pub list_ms: f64,
    /// Project directories that could not be read.
    pub warnings: u64,
}

/// Every session id in the store, unpaged (N-WP20).
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(
    feature = "deserialize",
    derive(Deserialize),
    serde(default, rename_all = "camelCase")
)]
pub struct HistoryIdsResult {
    /// When the listing was built.
    pub generated_at: f64,
    /// Newest write first. Never a page of them.
    pub session_ids: Vec<String>,
    /// How many.
    pub total: u64,
    /// Milliseconds the walk took.
    pub list_ms: f64,
    /// Project directories that could not be read.
    pub warnings: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_never_observed_is_unknown() {
        use serde_json::json;
        assert_eq!(to_session_status(&json!("busy")), SessionStatus::Busy);
        assert_eq!(to_session_status(&json!("idle")), SessionStatus::Idle);
        assert_eq!(to_session_status(&json!("waiting")), SessionStatus::Waiting);
        for other in [json!("BUSY"), json!("thinking"), json!(1), json!(null)] {
            assert_eq!(to_session_status(&other), SessionStatus::Unknown);
        }
        assert_eq!(KNOWN_SESSION_STATUS, ["busy", "idle", "waiting"]);
    }

    #[test]
    fn providers_are_the_two_that_remain() {
        assert_eq!(Provider::Claude.as_str(), "claude");
        assert_eq!(Provider::Codex.as_str(), "codex");
        assert_eq!(NO_PID, 0);
    }
}
