//! The JSON the canvas receives. The port of `packages/server/src/snapshot.ts`.
//!
//! Every function here builds a **new** value from a closed list of fields, by name — a
//! rebuild, not a filter — so a field a source adds later cannot reach the canvas before
//! somebody has looked at it. Three rules, all load-bearing:
//!
//! - **Absent, not zero.** A field the model holds as `None` is not written at all.
//! - **Identifier-shaped strings are clipped** to [`MAX_WIRE_STRING`] UTF-16 units with an
//!   ellipsis and are *not* swept for secrets ([`clip`]): a sweep would mangle a tool
//!   called `token-counter` for no gain.
//! - **Free-form strings are redacted** ([`crate::redact`]): a session's `cwd` and `name`,
//!   a history project, an ended session's `cwd` and `name`.
//!
//! What is dropped: `agent.toolUseId`, always; `agent.description` and every `task`
//! unless the caller asked for task text ([`WireOptions::task`]), in which case they are
//! redacted as prose with the cut moved out to [`MAX_TASK_TEXT`]. With the option off the
//! keys are absent, not empty. `host` is gone with the remotes.
//!
//! **Byte-for-byte.** The wire types declare their fields in the order the TypeScript
//! inserted them, and every number is spelled the way `JSON.stringify` spells it
//! ([`crate::js::number_to_string`]): `5`, never `5.0`; `1e+21`, never `1e21`. [`to_json`]
//! of a wire value is therefore the exact text the Node server sent for the same input,
//! apart from `host` and the lone-surrogate rule in [`crate::js`]. Serialise wire values
//! straight to text with [`to_json`] (or `serde_json::to_string`); a detour through
//! `serde_json::Value` would re-spell the numbers and, without `preserve_order`, reorder
//! the keys.

use serde::ser::Error as _;
use serde::{Serialize, Serializer};
use serde_json::value::RawValue;

use crate::js;
use crate::model::{
    Agent, AgentDoneSignal, AgentNode, AgentState, CaptureBlockReason, EmptyReason, History,
    HistoryIdsResult, HistoryListPage, HistorySummary, Provider, Quota, QuotaProvider, QuotaSource,
    QuotaWindow, SessionContextWindow, SessionEnded, SessionSource, SessionState, SessionStatus,
    SessionTokens, SessionView, StateSnapshot,
};
use crate::redact::{RedactOptions, redact};
use crate::task_text::MAX_TASK_TEXT;

/// Longest identifier-shaped value that reaches the canvas, in UTF-16 code units.
pub const MAX_WIRE_STRING: usize = 80;

/// What a caller wants one payload to look like.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WireOptions {
    /// Include the task text the sources carry: `task` on a session, a history and an
    /// agent, and `description` on an agent. Per payload; nothing is remembered.
    pub task: bool,
    /// How the free-form fields are redacted. Task text uses the same home with the prose
    /// rule and a [`MAX_TASK_TEXT`] head.
    pub redact: RedactOptions,
}

/// Cut an enum-shaped value to [`MAX_WIRE_STRING`] code units, with an ellipsis.
#[must_use]
pub fn clip(value: &str) -> String {
    js::ellipsize16(value, MAX_WIRE_STRING)
}

fn clip_opt(value: Option<&String>) -> Option<String> {
    value.map(|value| clip(value))
}

fn redact_opt(value: Option<&String>, options: &WireOptions) -> Option<String> {
    value.map(|value| redact(value, &options.redact))
}

/// Task text on its way out: the same gate as a path, as prose, with the wider head.
fn redact_task(value: Option<&String>, options: &WireOptions) -> Option<String> {
    if !options.task {
        return None;
    }
    let prose = RedactOptions {
        home: options.redact.home.clone(),
        head: Some(MAX_TASK_TEXT),
        prose: true,
    };
    value.map(|value| redact(value, &prose))
}

fn js_number<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    let raw = RawValue::from_string(js::json_number(*value)).map_err(S::Error::custom)?;
    raw.serialize(serializer)
}

fn js_number_opt<S: Serializer>(value: &Option<f64>, serializer: S) -> Result<S::Ok, S::Error> {
    match value {
        Some(value) => js_number(value, serializer),
        None => serializer.serialize_none(),
    }
}

/// Token counters on the wire.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WireTokens {
    /// `in`.
    #[serde(
        rename = "in",
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub input: Option<f64>,
    /// `out`.
    #[serde(
        rename = "out",
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub output: Option<f64>,
    /// `cacheRead`.
    #[serde(
        rename = "cacheRead",
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub cache_read: Option<f64>,
    /// `cacheWrite`.
    #[serde(
        rename = "cacheWrite",
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub cache_write: Option<f64>,
}

/// The four counters, copied by name.
#[must_use]
pub fn to_wire_tokens(tokens: &SessionTokens) -> WireTokens {
    WireTokens {
        input: tokens.input,
        output: tokens.output,
        cache_read: tokens.cache_read,
        cache_write: tokens.cache_write,
    }
}

/// A context window on the wire.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WireContextWindow {
    /// Tokens in the window.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub used: Option<f64>,
    /// The window's size.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub size: Option<f64>,
    /// The payload's own percentage.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub percent: Option<f64>,
}

fn to_wire_context_window(window: &SessionContextWindow) -> WireContextWindow {
    WireContextWindow {
        used: window.used,
        size: window.size,
        percent: window.percent,
    }
}

/// One subagent on the wire.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireAgent {
    /// Agent id.
    pub id: String,
    /// Owning session.
    pub session_id: String,
    /// Depth.
    #[serde(serialize_with = "js_number")]
    pub spawn_depth: f64,
    /// Clipped.
    pub agent_type: String,
    /// Running, done or unknown.
    pub state: AgentState,
    /// Parent agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_agent_id: Option<String>,
    /// Clipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Clipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    /// Workflow run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_run_id: Option<String>,
    /// Dangling parent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orphan: Option<bool>,
    /// Start.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub started_at: Option<f64>,
    /// End.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub ended_at: Option<f64>,
    /// Duration.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub duration_ms: Option<f64>,
    /// Tool calls.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<u64>,
    /// Clipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<WireTokens>,
    /// Clipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_tool: Option<String>,
    /// Last write.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub last_write_at: Option<f64>,
    /// Its age.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub write_age_ms: Option<f64>,
    /// Which signal ended it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done_signal: Option<AgentDoneSignal>,
    /// Task text only: redacted prose.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Task text only: redacted prose.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
}

/// One subagent, with `toolUseId` gone, the prose gated and the rest clipped.
#[must_use]
pub fn to_wire_agent(agent: &Agent, options: &WireOptions) -> WireAgent {
    WireAgent {
        id: agent.id.clone(),
        session_id: agent.session_id.clone(),
        spawn_depth: agent.spawn_depth,
        agent_type: clip(&agent.agent_type),
        state: agent.state,
        parent_agent_id: agent.parent_agent_id.clone(),
        model: clip_opt(agent.model.as_ref()),
        model_id: clip_opt(agent.model_id.as_ref()),
        workflow_run_id: agent.workflow_run_id.clone(),
        orphan: agent.orphan,
        started_at: agent.started_at,
        ended_at: agent.ended_at,
        duration_ms: agent.duration_ms,
        tool_calls: agent.tool_calls,
        effort: clip_opt(agent.effort.as_ref()),
        tokens: agent.tokens.as_ref().map(to_wire_tokens),
        current_tool: clip_opt(agent.current_tool.as_ref()),
        last_write_at: agent.last_write_at,
        write_age_ms: agent.write_age_ms,
        done_signal: agent.done_signal,
        description: redact_task(agent.description.as_ref(), options),
        task: redact_task(agent.task.as_ref(), options),
    }
}

/// A tree node on the wire.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WireAgentNode {
    /// The agent.
    pub agent: WireAgent,
    /// What it spawned.
    pub children: Vec<WireAgentNode>,
}

/// A tree node, sanitised all the way down.
#[must_use]
pub fn to_wire_node(node: &AgentNode, options: &WireOptions) -> WireAgentNode {
    WireAgentNode {
        agent: to_wire_agent(&node.agent, options),
        children: node
            .children
            .iter()
            .map(|child| to_wire_node(child, options))
            .collect(),
    }
}

/// One session on the wire.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireSession {
    /// Session id.
    pub id: String,
    /// Runtime.
    pub provider: Provider,
    /// Process id, or 0.
    pub pid: u32,
    /// Claude Code's status.
    pub status: SessionStatus,
    /// Liveness verdict.
    pub state: SessionState,
    /// Sources.
    pub source: SessionSource,
    /// Last pass that listed it.
    #[serde(serialize_with = "js_number")]
    pub last_seen_at: f64,
    /// Subagents, flat.
    pub agents: Vec<WireAgent>,
    /// Subagents, as a forest.
    pub roots: Vec<WireAgentNode>,
    /// Dangling parents.
    pub orphans: Vec<String>,
    /// A tree pass completed.
    pub tree_read: bool,
    /// Redacted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Redacted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Clipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Clipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_for: Option<String>,
    /// Clipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Clipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Clipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Start.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub started_at: Option<f64>,
    /// Session file's `updatedAt`.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub last_write_at: Option<f64>,
    /// Status change.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub status_updated_at: Option<f64>,
    /// Clipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_tool: Option<String>,
    /// Task text only: redacted prose.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// Tool calls.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<u64>,
    /// Transcript mtime.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub transcript_at: Option<f64>,
    /// Its age.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub write_age_ms: Option<f64>,
    /// Own tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<WireTokens>,
    /// Tree tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tree_tokens: Option<WireTokens>,
    /// From a capture.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<WireContextWindow>,
    /// From a capture.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub cost_usd: Option<f64>,
    /// From a capture.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub captured_at: Option<f64>,
    /// A closed enum: the reason crosses, the evidence does not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_blocked_by: Option<CaptureBlockReason>,
}

/// One session, redacted. `agents` and `roots` carry the same sanitised set.
#[must_use]
pub fn to_wire_session(view: &SessionView, options: &WireOptions) -> WireSession {
    let session = &view.session;
    WireSession {
        id: session.id.clone(),
        provider: session.provider,
        pid: session.pid,
        status: session.status,
        state: session.state,
        source: session.source,
        last_seen_at: session.last_seen_at,
        agents: session
            .agents
            .iter()
            .map(|agent| to_wire_agent(agent, options))
            .collect(),
        roots: view
            .roots
            .iter()
            .map(|node| to_wire_node(node, options))
            .collect(),
        orphans: view.orphans.clone(),
        tree_read: view.tree_read,
        cwd: redact_opt(session.cwd.as_ref(), options),
        name: redact_opt(session.name.as_ref(), options),
        kind: clip_opt(session.kind.as_ref()),
        waiting_for: clip_opt(session.waiting_for.as_ref()),
        model: clip_opt(session.model.as_ref()),
        effort: clip_opt(session.effort.as_ref()),
        version: clip_opt(session.version.as_ref()),
        started_at: session.started_at,
        last_write_at: session.last_write_at,
        status_updated_at: session.status_updated_at,
        current_tool: clip_opt(session.current_tool.as_ref()),
        task: redact_task(session.task.as_ref(), options),
        tool_calls: view.tool_calls,
        transcript_at: view.transcript_at,
        write_age_ms: view.write_age_ms,
        tokens: session.tokens.as_ref().map(to_wire_tokens),
        tree_tokens: view.tree_tokens.as_ref().map(to_wire_tokens),
        context_window: session.context_window.as_ref().map(to_wire_context_window),
        cost_usd: session.cost_usd,
        captured_at: session.captured_at,
        capture_blocked_by: session.capture_blocked_by,
    }
}

/// One quota window on the wire.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireQuotaWindow {
    /// Clipped.
    pub key: String,
    /// Clipped.
    pub state: String,
    /// Absent when unknown.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub percent: Option<f64>,
    /// Reset time.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub resets_at: Option<f64>,
    /// Window length.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub window_minutes: Option<f64>,
    /// Clipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Clipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Detailed mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detailed: Option<bool>,
}

/// One window, field by field.
#[must_use]
pub fn to_wire_quota_window(window: &QuotaWindow) -> WireQuotaWindow {
    WireQuotaWindow {
        key: clip(&window.key),
        state: clip(&window.state),
        percent: window.percent,
        resets_at: window.resets_at,
        window_minutes: window.window_minutes,
        error: clip_opt(window.error.as_ref()),
        model: clip_opt(window.model.as_ref()),
        detailed: window.detailed,
    }
}

/// One provider block on the wire.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireQuotaProvider {
    /// Clipped.
    pub name: String,
    /// Configured.
    pub configured: bool,
    /// Windows.
    pub windows: Vec<WireQuotaWindow>,
    /// Clipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// Clipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Source time.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub source_at: Option<f64>,
    /// Clipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binding: Option<String>,
}

/// One provider block, field by field.
#[must_use]
pub fn to_wire_quota_provider(provider: &QuotaProvider) -> WireQuotaProvider {
    WireQuotaProvider {
        name: clip(&provider.name),
        configured: provider.configured,
        windows: provider.windows.iter().map(to_wire_quota_window).collect(),
        plan: clip_opt(provider.plan.as_ref()),
        source: clip_opt(provider.source.as_ref()),
        source_at: provider.source_at,
        binding: clip_opt(provider.binding.as_ref()),
    }
}

/// The quota strip on the wire.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireQuota {
    /// Which source.
    pub source: QuotaSource,
    /// Blocks.
    pub providers: Vec<WireQuotaProvider>,
    /// Document time.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub updated_at: Option<f64>,
}

/// The quota strip, field by field.
#[must_use]
pub fn to_wire_quota(quota: &Quota) -> WireQuota {
    WireQuota {
        source: quota.source,
        providers: quota.providers.iter().map(to_wire_quota_provider).collect(),
        updated_at: quota.updated_at,
    }
}

/// The empty-canvas diagnosis on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireEmpty {
    /// Why.
    pub reason: EmptyReason,
    /// The command answered.
    pub agents_ok: bool,
    /// Session files on disk.
    pub session_files: u64,
    /// The wrapper is installed.
    pub wrapper: bool,
}

/// A whole snapshot on the wire.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireState {
    /// When it was built.
    #[serde(serialize_with = "js_number")]
    pub generated_at: f64,
    /// Sessions.
    pub sessions: Vec<WireSession>,
    /// The command answered.
    pub command_available: bool,
    /// Malformed session files.
    pub warnings: u64,
    /// Absent when neither source exists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quota: Option<WireQuota>,
    /// Only when there is nothing to draw.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub empty: Option<WireEmpty>,
}

/// The whole snapshot, ready for [`to_json`].
#[must_use]
pub fn to_wire_state(snapshot: &StateSnapshot, options: &WireOptions) -> WireState {
    WireState {
        generated_at: snapshot.generated_at,
        sessions: snapshot
            .sessions
            .iter()
            .map(|view| to_wire_session(view, options))
            .collect(),
        command_available: snapshot.command_available,
        warnings: snapshot.warnings,
        quota: snapshot.quota.as_ref().map(to_wire_quota),
        empty: snapshot.empty.map(|empty| WireEmpty {
            reason: empty.reason,
            agents_ok: empty.agents_ok,
            session_files: empty.session_files,
            wrapper: empty.wrapper,
        }),
    }
}

/// The marker an ended-session payload names itself with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SessionEndedTag;

impl Serialize for SessionEndedTag {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str("session-ended")
    }
}

/// One ended session on the wire. The only payload that is not a whole snapshot, so it
/// names itself.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WireSessionEnded {
    /// Always `session-ended`.
    #[serde(rename = "type")]
    pub kind: SessionEndedTag,
    /// Session id.
    pub id: String,
    /// When the registry dropped it.
    #[serde(serialize_with = "js_number")]
    pub at: f64,
    /// Redacted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Redacted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

/// One ended session, its two free-form fields redacted like a live card's.
#[must_use]
pub fn to_wire_session_ended(ended: &SessionEnded, options: &WireOptions) -> WireSessionEnded {
    WireSessionEnded {
        kind: SessionEndedTag,
        id: ended.id.clone(),
        at: ended.at,
        name: redact_opt(ended.name.as_ref(), options),
        cwd: redact_opt(ended.cwd.as_ref(), options),
    }
}

/// One history listing row on the wire. Never a task, at any setting.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireHistorySummary {
    /// Session id.
    pub session_id: String,
    /// Redacted project label.
    pub project: String,
    /// Transcript size.
    pub transcript_bytes: u64,
    /// Transcript mtime.
    #[serde(serialize_with = "js_number")]
    pub last_write_at: f64,
    /// Parsed fields are real.
    pub hydrated: bool,
    /// Meta files.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_count: Option<u64>,
    /// First line.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub first_write_at: Option<f64>,
    /// Duration.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub duration_ms: Option<f64>,
    /// Clipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Own tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<WireTokens>,
    /// Tree tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tree_tokens: Option<WireTokens>,
}

/// One listing row.
#[must_use]
pub fn to_wire_history_summary(
    summary: &HistorySummary,
    options: &WireOptions,
) -> WireHistorySummary {
    WireHistorySummary {
        session_id: summary.session_id.clone(),
        project: redact(&summary.project, &options.redact),
        transcript_bytes: summary.transcript_bytes,
        last_write_at: summary.last_write_at,
        hydrated: summary.hydrated,
        agent_count: summary.agent_count,
        first_write_at: summary.first_write_at,
        duration_ms: summary.duration_ms,
        model: clip_opt(summary.model.as_ref()),
        tokens: summary.tokens.as_ref().map(to_wire_tokens),
        tree_tokens: summary.tree_tokens.as_ref().map(to_wire_tokens),
    }
}

/// One frozen session on the wire.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireHistory {
    /// Session id.
    pub session_id: String,
    /// Redacted project label.
    pub project: String,
    /// Subagents.
    pub agent_count: u64,
    /// Flat.
    pub agents: Vec<WireAgent>,
    /// Forest.
    pub roots: Vec<WireAgentNode>,
    /// Dangling parents.
    pub orphans: Vec<String>,
    /// Lines keyed on `message.id` alone.
    pub dedupe_fallbacks: u64,
    /// Bytes read to build it.
    pub bytes_read: u64,
    /// Never filled; redacted if it ever is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// First line.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub first_write_at: Option<f64>,
    /// Transcript mtime.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub last_write_at: Option<f64>,
    /// Duration.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number_opt"
    )]
    pub duration_ms: Option<f64>,
    /// Clipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Clipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Task text only: redacted prose.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// Tool calls.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<u64>,
    /// Own tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<WireTokens>,
    /// Tree tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tree_tokens: Option<WireTokens>,
}

/// One frozen session. Agents go through the same gate as the live canvas.
#[must_use]
pub fn to_wire_history(history: &History, options: &WireOptions) -> WireHistory {
    WireHistory {
        session_id: history.session_id.clone(),
        project: redact(&history.project, &options.redact),
        agent_count: history.agent_count,
        agents: history
            .agents
            .iter()
            .map(|agent| to_wire_agent(agent, options))
            .collect(),
        roots: history
            .roots
            .iter()
            .map(|node| to_wire_node(node, options))
            .collect(),
        orphans: history.orphans.clone(),
        dedupe_fallbacks: history.dedupe_fallbacks,
        bytes_read: history.bytes_read,
        cwd: redact_opt(history.cwd.as_ref(), options),
        first_write_at: history.first_write_at,
        last_write_at: history.last_write_at,
        duration_ms: history.duration_ms,
        model: clip_opt(history.model.as_ref()),
        effort: clip_opt(history.effort.as_ref()),
        task: redact_task(history.task.as_ref(), options),
        tool_calls: history.tool_calls,
        tokens: history.tokens.as_ref().map(to_wire_tokens),
        tree_tokens: history.tree_tokens.as_ref().map(to_wire_tokens),
    }
}

/// One page of the history listing on the wire.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireHistoryPage {
    /// When it was built.
    #[serde(serialize_with = "js_number")]
    pub generated_at: f64,
    /// Sessions found.
    pub total: u64,
    /// Skipped.
    pub offset: u64,
    /// Rows.
    pub sessions: Vec<WireHistorySummary>,
    /// Redacted project labels.
    pub projects: Vec<String>,
    /// Walk time.
    #[serde(serialize_with = "js_number")]
    pub list_ms: f64,
    /// Unreadable project directories.
    pub warnings: u64,
    /// When more follow.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u64>,
}

/// One page of the listing.
#[must_use]
pub fn to_wire_history_page(page: &HistoryListPage, options: &WireOptions) -> WireHistoryPage {
    WireHistoryPage {
        generated_at: page.generated_at,
        total: page.total,
        offset: page.offset,
        sessions: page
            .sessions
            .iter()
            .map(|summary| to_wire_history_summary(summary, options))
            .collect(),
        projects: page
            .projects
            .iter()
            .map(|project| redact(project, &options.redact))
            .collect(),
        list_ms: page.list_ms,
        warnings: page.warnings,
        next_offset: page.next_offset,
    }
}

/// The unpaged id listing on the wire (`GET /api/history/ids` in the Node server).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireHistoryIds {
    /// When it was built.
    #[serde(serialize_with = "js_number")]
    pub generated_at: f64,
    /// Every id, newest first.
    pub session_ids: Vec<String>,
    /// How many.
    pub total: u64,
    /// Walk time.
    #[serde(serialize_with = "js_number")]
    pub list_ms: f64,
    /// Unreadable project directories.
    pub warnings: u64,
}

/// The id listing, copied by name. Ids are not redacted: they are what the canvas keys on.
#[must_use]
pub fn to_wire_history_ids(ids: &HistoryIdsResult) -> WireHistoryIds {
    WireHistoryIds {
        generated_at: ids.generated_at,
        session_ids: ids.session_ids.clone(),
        total: ids.total,
        list_ms: ids.list_ms,
        warnings: ids.warnings,
    }
}

/// A wire value as the exact JSON text the canvas receives.
#[must_use]
pub fn to_json<T: Serialize>(value: &T) -> String {
    // Every wire type is a tree of strings, booleans, integers and numbers spelled as
    // valid JSON; there is no map with a non-string key and nothing that can fail.
    serde_json::to_string(value).expect("a wire value always serialises")
}

#[cfg(test)]
mod tests {
    //! `packages/server/test/snapshot.test.ts`, test for test under the same names, plus
    //! the byte-for-byte checks the port owes.

    use super::*;
    use crate::model::{
        EmptyDiagnosis, Session, SessionContextWindow, SessionSource, SessionState, SessionStatus,
        SessionTokens,
    };

    const HOME: &str = "C:\\Users\\example";

    fn options() -> WireOptions {
        WireOptions {
            task: false,
            redact: RedactOptions {
                home: Some(HOME.to_owned()),
                ..RedactOptions::default()
            },
        }
    }

    fn agent() -> Agent {
        Agent {
            id: "agent-a0000000000000001".into(),
            session_id: "s1".into(),
            spawn_depth: 1.0,
            agent_type: "general-purpose".into(),
            state: AgentState::Running,
            ..Agent::default()
        }
    }

    fn session() -> SessionView {
        SessionView {
            session: Session {
                id: "s1".into(),
                provider: Provider::Claude,
                pid: 1001,
                status: SessionStatus::Busy,
                state: SessionState::Alive,
                source: SessionSource::FilesAndCommand,
                last_seen_at: 1_788_756_000_000.0,
                ..Session::default()
            },
            tree_read: true,
            ..SessionView::default()
        }
    }

    #[test]
    fn the_user_authored_description_never_reaches_the_wire() {
        let wire = to_wire_agent(
            &Agent {
                description: Some("SENTINEL-do-not-ship-this-text".into()),
                ..agent()
            },
            &options(),
        );
        assert_eq!(wire.description, None);
        assert!(!to_json(&wire).contains("SENTINEL"));
    }

    #[test]
    fn tool_use_id_is_dropped_the_tree_is_keyed_on_the_agent_id() {
        let wire = to_wire_agent(
            &Agent {
                tool_use_id: Some("toolu_000000000000000000000001".into()),
                ..agent()
            },
            &options(),
        );
        assert!(!to_json(&wire).contains("toolu_"));
        assert!(!to_json(&wire).contains("toolUseId"));
    }

    #[test]
    fn an_agent_keeps_every_measured_field_and_the_absent_ones_stay_absent() {
        let wire = to_wire_agent(
            &Agent {
                parent_agent_id: Some("agent-a0000000000000002".into()),
                model: Some("opus".into()),
                model_id: Some("claude-opus-5[1m]".into()),
                effort: Some("high".into()),
                current_tool: Some("Grep".into()),
                tokens: Some(SessionTokens {
                    input: Some(4820.0),
                    output: Some(2133.0),
                    cache_read: Some(188_402.0),
                    cache_write: Some(12_288.0),
                }),
                tool_calls: Some(41),
                orphan: Some(true),
                workflow_run_id: Some("run-1".into()),
                last_write_at: Some(1_788_755_000_000.0),
                write_age_ms: Some(1000.0),
                started_at: Some(1_788_700_000_000.0),
                duration_ms: Some(55_000.0),
                ..agent()
            },
            &options(),
        );
        assert_eq!(
            to_json(&wire.tokens),
            r#"{"in":4820,"out":2133,"cacheRead":188402,"cacheWrite":12288}"#
        );
        assert_eq!(wire.model_id.as_deref(), Some("claude-opus-5[1m]"));
        assert_eq!(wire.orphan, Some(true));
        assert_eq!(wire.workflow_run_id.as_deref(), Some("run-1"));

        let bare = to_json(&to_wire_agent(&agent(), &options()));
        assert!(!bare.contains("tokens"), "no counter is invented");
        assert!(!bare.contains("currentTool"));
    }

    #[test]
    fn the_working_directory_is_redacted_not_just_copied() {
        let mut view = session();
        view.session.cwd = Some("C:\\Users\\example\\proj\\nazar".into());
        view.session.name = Some("session-a".into());
        let wire = to_wire_session(&view, &options());
        assert_eq!(wire.cwd.as_deref(), Some("~\\proj\\nazar"));
        assert_eq!(wire.name.as_deref(), Some("session-a"));
    }

    #[test]
    fn a_session_name_carrying_a_secret_is_masked() {
        let mut view = session();
        view.session.name = Some("deploy --token=abc123def456".into());
        let wire = to_wire_session(&view, &options());
        assert!(!wire.name.unwrap().contains("abc123def456"));
    }

    #[test]
    fn enum_shaped_fields_are_length_capped_but_not_swept_for_secrets() {
        let mut view = session();
        view.session.model = Some("x".repeat(300));
        view.session.current_tool = Some("token-counter".into());
        let wire = to_wire_session(&view, &options());
        assert_eq!(
            js::len16(wire.model.as_deref().unwrap()),
            MAX_WIRE_STRING + 1
        );
        assert_eq!(wire.current_tool.as_deref(), Some("token-counter"));
    }

    #[test]
    fn a_session_with_no_capture_behind_it_has_no_cost_field_at_all_not_a_zero() {
        let json = to_json(&to_wire_session(&session(), &options()));
        assert!(!json.contains("costUsd"));
        assert!(!json.contains("contextWindow"));
    }

    #[test]
    fn the_tree_is_sanitized_in_both_places_it_appears() {
        let poisoned = Agent {
            description: Some("SENTINEL".into()),
            ..agent()
        };
        let mut view = session();
        view.session.agents = vec![poisoned.clone()];
        view.roots = vec![AgentNode {
            agent: poisoned.clone(),
            children: vec![AgentNode {
                agent: poisoned.clone(),
                children: vec![],
            }],
        }];
        let wire = to_wire_session(&view, &options());
        assert!(!to_json(&wire).contains("SENTINEL"));
        assert_eq!(wire.roots[0].children[0].agent.id, poisoned.id);
    }

    #[test]
    fn to_wire_state_carries_the_snapshot_header_through_unchanged() {
        let mut view = session();
        view.session.cwd = Some("C:/proj/nazar".into());
        let wire = to_wire_state(
            &StateSnapshot {
                generated_at: 42.0,
                sessions: vec![view],
                command_available: true,
                warnings: 3,
                ..StateSnapshot::default()
            },
            &options(),
        );
        assert_eq!(wire.generated_at, 42.0);
        assert!(wire.command_available);
        assert_eq!(wire.warnings, 3);
        assert_eq!(wire.sessions.len(), 1);
    }

    #[test]
    fn cost_and_context_window_cross_the_wire_and_stay_absent_when_unfilled() {
        let mut view = session();
        view.session.cost_usd = Some(9.600_500_75);
        view.session.context_window = Some(SessionContextWindow {
            used: Some(159_283.0),
            size: Some(1_000_000.0),
            percent: Some(16.0),
        });
        view.session.captured_at = Some(1_788_756_000_000.0);
        let json = to_json(&to_wire_session(&view, &options()));
        assert!(json.contains(r#""contextWindow":{"used":159283,"size":1000000,"percent":16}"#));
        assert!(
            json.contains(r#""costUsd":9.60050075"#),
            "rounding is a display decision"
        );
        assert!(json.contains(r#""capturedAt":1788756000000"#));

        let empty = to_json(&to_wire_session(&session(), &options()));
        assert!(!empty.contains("costUsd") && !empty.contains("capturedAt"));
    }

    #[test]
    fn the_context_window_is_rebuilt_by_name_so_nothing_rides_along_with_it() {
        // The model type has no room for a stowaway field, so this pins the wire type's
        // closed key set instead.
        let mut view = session();
        view.session.context_window = Some(SessionContextWindow {
            used: Some(10.0),
            size: Some(100.0),
            percent: Some(10.0),
        });
        let json = to_json(&to_wire_session(&view, &options()).context_window);
        assert_eq!(json, r#"{"used":10,"size":100,"percent":10}"#);
    }

    fn quota() -> Quota {
        Quota {
            source: QuotaSource::LimitsJson,
            updated_at: Some(40.0),
            providers: vec![QuotaProvider {
                name: "claude".into(),
                configured: true,
                plan: Some("max_20x".into()),
                source: Some("endpoint".into()),
                source_at: Some(38.0),
                binding: Some("seven_day_fable".into()),
                windows: vec![
                    QuotaWindow {
                        key: "seven_day_fable".into(),
                        state: "ok".into(),
                        percent: Some(23.0),
                        resets_at: Some(99.0),
                        window_minutes: Some(10_080.0),
                        model: Some("Fable".into()),
                        detailed: Some(true),
                        ..QuotaWindow::default()
                    },
                    QuotaWindow {
                        key: "five_hour".into(),
                        state: "error".into(),
                        error: Some("no answer".into()),
                        window_minutes: Some(300.0),
                        ..QuotaWindow::default()
                    },
                ],
            }],
        }
    }

    #[test]
    fn a_quota_crosses_the_wire_whole_no_quota_means_no_key_at_all() {
        let wire = to_wire_state(
            &StateSnapshot {
                generated_at: 42.0,
                command_available: true,
                quota: Some(quota()),
                ..StateSnapshot::default()
            },
            &options(),
        );
        let quota = wire.quota.as_ref().unwrap();
        assert_eq!(quota.source, QuotaSource::LimitsJson);
        assert_eq!(quota.providers[0].plan.as_deref(), Some("max_20x"));
        assert_eq!(quota.providers[0].windows[0].detailed, Some(true));
        let unknown = &quota.providers[0].windows[1];
        assert_eq!(unknown.state, "error");
        assert_eq!(unknown.error.as_deref(), Some("no answer"));
        assert!(!to_json(unknown).contains("percent"));

        let without = to_json(&to_wire_state(
            &StateSnapshot {
                generated_at: 42.0,
                command_available: true,
                ..StateSnapshot::default()
            },
            &options(),
        ));
        assert!(
            !without.contains("quota"),
            "no source means the strip is not even mentioned"
        );
    }

    #[test]
    fn a_quota_window_is_rebuilt_by_name_so_a_future_field_is_looked_at_first() {
        let json = to_json(&to_wire_quota_window(&QuotaWindow {
            key: "five_hour".into(),
            state: "ok".into(),
            percent: Some(12.0),
            ..QuotaWindow::default()
        }));
        assert_eq!(json, r#"{"key":"five_hour","state":"ok","percent":12}"#);
    }

    #[test]
    fn an_over_long_error_string_is_clipped_rather_than_carried() {
        let wire = to_wire_quota_window(&QuotaWindow {
            key: "five_hour".into(),
            state: "error".into(),
            error: Some("x".repeat(500)),
            ..QuotaWindow::default()
        });
        assert_eq!(
            js::len16(wire.error.as_deref().unwrap()),
            MAX_WIRE_STRING + 1
        );
    }

    // Beyond the TypeScript suite: the exact text.

    #[test]
    fn the_snapshot_text_is_the_node_servers_byte_for_byte() {
        let mut view = session();
        view.session.cwd = Some("C:\\Users\\example\\proj".into());
        view.session.task = Some("rename the module".into());
        view.session.last_write_at = Some(1_733_961_234_567.891);
        view.session.agents = vec![Agent {
            task: Some("map the readers".into()),
            description: Some("Map readers".into()),
            tool_use_id: Some("toolu_1".into()),
            done_signal: Some(AgentDoneSignal::ParentResult),
            state: AgentState::Done,
            ..agent()
        }];
        let snapshot = StateSnapshot {
            generated_at: 1e21,
            sessions: vec![view],
            command_available: false,
            warnings: 0,
            quota: None,
            empty: Some(EmptyDiagnosis {
                reason: EmptyReason::StaleSessions,
                agents_ok: true,
                session_files: 2,
                wrapper: false,
            }),
        };
        let off = to_json(&to_wire_state(&snapshot, &options()));
        assert_eq!(
            off,
            concat!(
                r#"{"generatedAt":1e+21,"sessions":[{"id":"s1","provider":"claude","pid":1001,"#,
                r#""status":"busy","state":"alive","source":"files+command","lastSeenAt":1788756000000,"#,
                r#""agents":[{"id":"agent-a0000000000000001","sessionId":"s1","spawnDepth":1,"#,
                r#""agentType":"general-purpose","state":"done","doneSignal":"parent-result"}],"#,
                r#""roots":[],"orphans":[],"treeRead":true,"cwd":"~\\proj","#,
                r#""lastWriteAt":1733961234567.891}],"commandAvailable":false,"warnings":0,"#,
                r#""empty":{"reason":"staleSessions","agentsOk":true,"sessionFiles":2,"wrapper":false}}"#
            )
        );
        let on = to_json(&to_wire_state(
            &snapshot,
            &WireOptions {
                task: true,
                ..options()
            },
        ));
        assert!(on.contains(
            r#""doneSignal":"parent-result","description":"Map readers","task":"map the readers"}"#
        ));
        assert!(on.contains(r#""lastWriteAt":1733961234567.891,"task":"rename the module"}"#));
        assert!(!on.contains("toolu_1"));
    }

    #[test]
    fn an_ended_session_names_itself_and_is_redacted() {
        let json = to_json(&to_wire_session_ended(
            &SessionEnded {
                id: "pid-1001".into(),
                name: Some("token=abc".into()),
                cwd: Some("C:/Users/example/proj".into()),
                at: 5.0,
            },
            &options(),
        ));
        assert_eq!(
            json,
            r#"{"type":"session-ended","id":"pid-1001","at":5,"name":"[redacted]","cwd":"~/proj"}"#
        );
    }

    #[test]
    fn history_carries_a_task_only_when_asked_and_the_listing_never() {
        let history = History {
            session_id: "s".into(),
            project: "~/proj".into(),
            task: Some("the task".into()),
            agent_count: 0,
            ..History::default()
        };
        assert!(!to_json(&to_wire_history(&history, &options())).contains("task"));
        let on = WireOptions {
            task: true,
            ..options()
        };
        assert!(to_json(&to_wire_history(&history, &on)).contains(r#""task":"the task""#));
        let page = HistoryListPage {
            generated_at: 1.0,
            total: 1,
            sessions: vec![HistorySummary {
                session_id: "s".into(),
                project: "~/proj".into(),
                last_write_at: 2.5,
                ..HistorySummary::default()
            }],
            projects: vec!["~/proj".into()],
            next_offset: Some(1),
            ..HistoryListPage::default()
        };
        assert_eq!(
            to_json(&to_wire_history_page(&page, &on)),
            concat!(
                r#"{"generatedAt":1,"total":1,"offset":0,"sessions":[{"sessionId":"s","#,
                r#""project":"~/proj","transcriptBytes":0,"lastWriteAt":2.5,"hydrated":false}],"#,
                r#""projects":["~/proj"],"listMs":0,"warnings":0,"nextOffset":1}"#
            )
        );
        assert_eq!(
            to_json(&to_wire_history_ids(&HistoryIdsResult {
                generated_at: 3.0,
                session_ids: vec!["a".into(), "b".into()],
                total: 2,
                list_ms: 0.5,
                warnings: 0,
            })),
            r#"{"generatedAt":3,"sessionIds":["a","b"],"total":2,"listMs":0.5,"warnings":0}"#
        );
    }

    #[test]
    fn tokens_with_nothing_filled_are_an_empty_object_as_before() {
        let mut view = session();
        view.session.tokens = Some(SessionTokens::default());
        assert!(to_json(&to_wire_session(&view, &options())).contains(r#""tokens":{}"#));
    }
}
