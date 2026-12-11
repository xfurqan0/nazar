//! The Codex rollout reader. The port of `packages/core/src/codex-rollout.ts`.
//!
//! Codex keeps one append-only JSONL file per thread,
//! `~/.codex/sessions/<year>/<month>/<day>/rollout-*.jsonl`, whose name ends in the thread's
//! own id, and that file is the whole of what it writes down. There is no registry of live
//! sessions, no process id anywhere in the record, and no per-message token block: the
//! counters are cumulative for the thread.
//!
//! So this is the transcript tailer's sibling, built to the same three rules:
//!
//! 1. **Incremental.** One [`TranscriptTailer`] per rollout, one byte offset, reads capped at
//!    4 MiB per call and drained in a loop; a rollout is never read twice.
//! 2. **Poll is the floor.** [`CodexSessions`] is a [`Refresh`] reader; it asks for the lock
//!    directory to be watched, which only brings a pass forward.
//! 3. **Metadata only.** [`extract_codex_line`] rebuilds a new value from a closed list of
//!    fields. `content`, `text`, `arguments`, `stdout`, `stderr`, `aggregated_output`,
//!    `formatted_output`, `unified_diff`, `command`, `parsed_cmd`,
//!    `base_instructions.text` and `developer_instructions` are never read into it. The one
//!    exception is the opt-in task text, through [`crate::task_text`], and with the switch
//!    off that code path is not entered: the text is never in the process.
//!
//! ## What "live" means here
//!
//! A rollout carries no pid, so a Codex session's `pid` is [`NO_PID`] and it never claims a
//! process. Two signals decide whether a thread is on the canvas at all:
//!
//! - **The thread lock.** Codex holds a zero-byte `<thread id>.lock` in
//!   `~/.codex/thread-writer-locks` while a writer has the thread open. Lock present means
//!   open, which is the closest thing Codex has to liveness. Only the **listing** is read;
//!   the lock is never opened.
//! - **Silence.** A rollout with no lock but a write in the last
//!   [`DEFAULT_CODEX_SILENCE_MS`] is reported with `state: unknown`; a thread that had a
//!   card and goes quiet keeps it for one more silence window (`quiet_since`) and is then
//!   dropped. A thread already cold the first time it is seen gets no card. "No news" is
//!   never promoted to `alive`.
//!
//! `status` comes from the turn stream: `task_started` opens a turn, `task_complete` and
//! `turn_aborted` close it; an open turn is `busy`, a closed one `idle`, none yet
//! `unknown`. **`waiting` is never emitted**: Codex writes the approval *policy* and no
//! record of an approval being asked for, so a Codex session on a permission prompt is
//! indistinguishable on disk from one thinking hard.
//!
//! Compressed rollouts (`.jsonl.zst`, which Codex's `local_thread_store_compression` writes
//! for files older than seven days) are counted and never opened: a store of compressed
//! history is not an empty store, and a compressed file is never a live thread.
//!
//! ## Where this differs from the TypeScript, deliberately
//!
//! - **Snapshot order.** Sessions are sorted by `started_at` (absent as 0) and then by id.
//!   The TypeScript compared ids with `localeCompare`, whose answer depends on the machine's
//!   locale (on a Turkish one `I` sorts as dotless `ı`); here ids are compared by
//!   [`collate`], which is the root collation for ASCII — what `localeCompare` gives in an
//!   English locale — and code point order past ASCII. Thread ids are lowercase UUIDs, for
//!   which every locale agrees.
//! - **`warnings` stays zero.** The TypeScript counted a rollout whose read threw midway
//!   (an I/O error, or `EISDIR` for a directory named like a rollout on Linux) and dropped it
//!   for that pass. The tailer this crate shares reports no read errors, so such a file is
//!   kept, its facts unchanged, and read again on the next pass.
//! - **An unreadable store root** (`sessions/` there and not listable) reads as "not
//!   installed", exactly as the TypeScript did; it is not counted as a warning.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use regex::Regex;
use serde_json::{Map, Value};

use crate::files::{self, EntryKind, Listing, Stat};
use crate::model::{
    NO_PID, Provider, Session, SessionSource, SessionState, SessionStatus, SessionTokens,
    SessionView,
};
use crate::paths::{self, PathEnv};
use crate::poll::{Pass, Refresh};
use crate::statusline_captures::node_readdir_order;
use crate::task_text::{self, ExtractOptions};
use crate::transcript_tailer::{TailerOptions, TranscriptTailer};
use crate::{date, js, json};

/// Name prefix of a rollout. Nothing else in the store is opened.
pub const CODEX_ROLLOUT_PREFIX: &str = "rollout-";
/// Name suffix of a rollout.
pub const CODEX_ROLLOUT_SUFFIX: &str = ".jsonl";
/// Name suffix of a rollout Codex has compressed. Counted, never opened.
pub const CODEX_ROLLOUT_COMPRESSED_SUFFIX: &str = ".jsonl.zst";
/// Name suffix of a thread lock. Listed by name, never opened.
pub const CODEX_LOCK_SUFFIX: &str = ".lock";

/// How long a rollout with no lock keeps its card, in ms. A card that reaches this is
/// `unknown`, never `alive`.
pub const DEFAULT_CODEX_SILENCE_MS: f64 = 90_000.0;

/// How many day directories back the scanner looks, newest first.
pub const DEFAULT_CODEX_DAYS: usize = 7;

/// Longest identifier-shaped string this reader keeps, in UTF-16 code units.
pub const MAX_CODEX_STRING: usize = 200;

/// Bytes drained per tailer call while catching up with a rollout already on disk.
pub const MAX_BYTES_PER_READ: u64 = 4 * 1024 * 1024;

/// Item types Codex writes for something it actually ran, as opposed to something it said
/// or thought. `SubAgentActivity` is a progress note about another thread, which has a
/// rollout of its own.
pub const TOOL_ITEM_TYPES: [&str; 6] = [
    "CommandExecution",
    "FileChange",
    "McpToolCall",
    "Extension",
    "CollabAgentToolCall",
    "ImageView",
];

/// A short identifier-shaped string, cut to [`MAX_CODEX_STRING`]. Never a sentence.
fn short(value: Option<&Value>) -> Option<String> {
    let text = json::non_empty_str(value?)?;
    Some(js::head16(text, MAX_CODEX_STRING))
}

fn count(value: Option<&Value>) -> Option<f64> {
    json::finite_number(value?)
}

/// The rollout's `stamp()`: an RFC 3339 string as epoch ms.
fn stamp(value: Option<&Value>) -> Option<f64> {
    date::parse_value(value?)
}

fn record<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a Map<String, Value>> {
    map.get(key).and_then(json::as_record)
}

/* ------------------------------------------------------------------ *
 * The parser
 * ------------------------------------------------------------------ */

/// The record kind, normalised across `type` and `payload.type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CodexEventKind {
    /// The thread's identity.
    SessionMeta,
    /// A turn's settings.
    TurnContext,
    /// `task_started`.
    TurnStarted,
    /// `task_complete` or `turn_aborted`.
    TurnEnded,
    /// `thread_settings_applied`.
    Settings,
    /// A function or custom tool call.
    ToolCall,
    /// Its output.
    ToolOutput,
    /// A completed item that ran something.
    ToolItem,
    /// The thread's cumulative counters.
    Tokens,
    /// A human turn. Only with task text on.
    UserTurn,
}

impl CodexEventKind {
    /// The TypeScript spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            CodexEventKind::SessionMeta => "session_meta",
            CodexEventKind::TurnContext => "turn_context",
            CodexEventKind::TurnStarted => "turn_started",
            CodexEventKind::TurnEnded => "turn_ended",
            CodexEventKind::Settings => "settings",
            CodexEventKind::ToolCall => "tool_call",
            CodexEventKind::ToolOutput => "tool_output",
            CodexEventKind::ToolItem => "tool_item",
            CodexEventKind::Tokens => "tokens",
            CodexEventKind::UserTurn => "user_turn",
        }
    }
}

/// One rollout line, reduced to the fields this reader uses. Every field is a number, an
/// enum-shaped name or an id; the only free-form string is `task_text`, filled only when
/// the caller asked.
#[derive(Debug, Clone, PartialEq)]
pub struct CodexEvent {
    /// What kind of record.
    pub kind: CodexEventKind,
    /// Its time stamp, epoch ms.
    pub at: Option<f64>,
    /// The thread's id.
    pub thread_id: Option<String>,
    /// The thread that spawned this one.
    pub parent_thread_id: Option<String>,
    /// Working directory.
    pub cwd: Option<String>,
    /// Model.
    pub model: Option<String>,
    /// Reasoning effort.
    pub effort: Option<String>,
    /// `cli_version`.
    pub version: Option<String>,
    /// `exec`, `vscode`, or `subagent` when another thread spawned it.
    pub origin: Option<String>,
    /// The turn's id.
    pub turn_id: Option<String>,
    /// The tool's name.
    pub tool_name: Option<String>,
    /// The thread's cumulative counters.
    pub tokens: Option<SessionTokens>,
    /// The human turn's text. Absent unless the caller asked for task text.
    pub task_text: Option<String>,
}

impl CodexEvent {
    fn new(kind: CodexEventKind, at: Option<f64>) -> Self {
        CodexEvent {
            kind,
            at,
            thread_id: None,
            parent_thread_id: None,
            cwd: None,
            model: None,
            effort: None,
            version: None,
            origin: None,
            turn_id: None,
            tool_name: None,
            tokens: None,
            task_text: None,
        }
    }
}

/// Codex's counters mapped onto Nazar's four. Codex's `input_tokens` **includes** the
/// cached read, so `in` is the subtraction and the cached read keeps its own field.
/// `cache_write_input_tokens` is passed through untouched (always 0 when measured).
fn to_tokens(usage: Option<&Value>) -> Option<SessionTokens> {
    let usage = json::as_record(usage?)?;
    let input = count(usage.get("input_tokens"));
    let cached = count(usage.get("cached_input_tokens"));
    let tokens = SessionTokens {
        input: input.map(|input| js::max_zero(input - cached.unwrap_or(0.0))),
        output: count(usage.get("output_tokens")),
        cache_read: cached,
        cache_write: count(usage.get("cache_write_input_tokens")),
    };
    (tokens.input.is_some() || tokens.output.is_some() || tokens.cache_read.is_some())
        .then_some(tokens)
}

/// The human text of one Codex `message`. Codex names its blocks `input_text`; the
/// *cleaning* is [`task_text`]'s, which also strips Codex's own injections.
fn codex_task_text(payload: &Map<String, Value>) -> Option<String> {
    let Some(Value::Array(content)) = payload.get("content") else {
        return None;
    };
    content.iter().find_map(|block| {
        let block = json::as_record(block)?;
        if block.get("type").and_then(Value::as_str) != Some("input_text") {
            return None;
        }
        let text = block.get("text")?.as_str()?;
        task_text::clean_task_text(&task_text::strip_harness_text(text))
    })
}

/// Where a thread came from: `exec`, `vscode`, or a parent that spawned it.
fn origin_of(source: Option<&Value>) -> Option<String> {
    match source? {
        Value::String(_) => short(source),
        Value::Object(map) if map.contains_key("subagent") => Some("subagent".to_owned()),
        _ => None,
    }
}

/// The parent thread of a spawned subagent thread, when the record names one.
fn parent_of(payload: &Map<String, Value>) -> Option<String> {
    if let Some(direct) = short(payload.get("parent_thread_id")) {
        return Some(direct);
    }
    let spawn = record(
        record(record(payload, "source")?, "subagent")?,
        "thread_spawn",
    )?;
    short(spawn.get("parent_thread_id"))
}

/// One rollout line as a [`CodexEvent`], or `None` for a line this reader has no use for,
/// which is most of them. Never fails: half a line is a normal thing to be handed.
#[must_use]
pub fn extract_codex_line(raw: &str, options: ExtractOptions) -> Option<CodexEvent> {
    use CodexEventKind as Kind;
    let parsed = json::parse_lossy(raw).ok()?;
    let line = json::as_record(&parsed)?;

    let at = stamp(line.get("timestamp"));
    let payload = record(line, "payload");
    let kind = line.get("type").and_then(Value::as_str);

    match (kind, payload) {
        (Some("session_meta"), Some(payload)) => {
            let provenance = record(payload, "base_instructions")
                .and_then(|base| base.get("provenance"))
                .and_then(json::as_record);
            let mut event =
                CodexEvent::new(Kind::SessionMeta, stamp(payload.get("timestamp")).or(at));
            event.thread_id = short(payload.get("id"));
            event.parent_thread_id = parent_of(payload);
            event.cwd = short(payload.get("cwd"));
            event.version = short(payload.get("cli_version"));
            event.origin = origin_of(payload.get("source"));
            event.model = provenance.and_then(|p| short(p.get("model")));
            Some(event)
        }
        (Some("turn_context"), Some(payload)) => {
            let mut event = CodexEvent::new(Kind::TurnContext, at);
            event.cwd = short(payload.get("cwd"));
            event.model = short(payload.get("model"));
            event.effort = short(payload.get("effort"));
            event.turn_id = short(payload.get("turn_id"));
            Some(event)
        }
        (Some("token_usage_record"), Some(payload)) => {
            // The thread total, cumulative by contract: the last record is the answer.
            let mut event = CodexEvent::new(Kind::Tokens, at);
            event.tokens = to_tokens(payload.get("thread_token_usage"));
            Some(event)
        }
        (Some("event_msg"), Some(payload)) => event_msg(payload, at),
        (Some("response_item"), Some(payload)) => response_item(payload, at, options),
        _ => None,
    }
}

fn event_msg(payload: &Map<String, Value>, at: Option<f64>) -> Option<CodexEvent> {
    use CodexEventKind as Kind;
    match payload.get("type").and_then(Value::as_str)? {
        "task_started" => {
            let mut event = CodexEvent::new(Kind::TurnStarted, at);
            event.turn_id = short(payload.get("turn_id"));
            Some(event)
        }
        "task_complete" | "turn_aborted" => {
            let mut event = CodexEvent::new(Kind::TurnEnded, at);
            event.turn_id = short(payload.get("turn_id"));
            Some(event)
        }
        "token_count" => {
            let mut event = CodexEvent::new(Kind::Tokens, at);
            event.tokens =
                record(payload, "info").and_then(|info| to_tokens(info.get("total_token_usage")));
            Some(event)
        }
        "thread_settings_applied" => {
            let settings = record(payload, "thread_settings")?;
            let mut event = CodexEvent::new(Kind::Settings, at);
            event.cwd = short(settings.get("cwd"));
            event.model = short(settings.get("model"));
            event.effort = short(settings.get("reasoning_effort"));
            Some(event)
        }
        "item_completed" => {
            let item = record(payload, "item")?;
            let item_type = item.get("type").and_then(Value::as_str)?;
            if !TOOL_ITEM_TYPES.contains(&item_type) {
                return None;
            }
            // An MCP call names its own tool; everything else is named by its kind.
            let named = if item_type == "McpToolCall" {
                short(item.get("tool"))
            } else {
                None
            };
            let mut event = CodexEvent::new(Kind::ToolItem, at);
            event.tool_name = Some(named.unwrap_or_else(|| item_type.to_owned()));
            Some(event)
        }
        _ => None,
    }
}

fn response_item(
    payload: &Map<String, Value>,
    at: Option<f64>,
    options: ExtractOptions,
) -> Option<CodexEvent> {
    use CodexEventKind as Kind;
    match payload.get("type").and_then(Value::as_str)? {
        "custom_tool_call" | "function_call" => {
            let mut event = CodexEvent::new(Kind::ToolCall, at);
            event.tool_name = short(payload.get("name"));
            Some(event)
        }
        "custom_tool_call_output" | "function_call_output" => {
            Some(CodexEvent::new(Kind::ToolOutput, at))
        }
        "message" if payload.get("role").and_then(Value::as_str) == Some("user") => {
            // The only line that can carry prose, and only when asked. With the switch off
            // the text is never touched.
            if !options.task_text {
                return None;
            }
            let text = codex_task_text(payload)?;
            let mut event = CodexEvent::new(Kind::UserTurn, at);
            event.task_text = Some(text);
            Some(event)
        }
        _ => None,
    }
}

/* ------------------------------------------------------------------ *
 * Names
 * ------------------------------------------------------------------ */

static THREAD_ID_AT_END: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
        .unwrap_or_else(|error| panic!("bad thread id pattern: {error}"))
});

/// The thread id a `rollout-<stamp>-<id>.jsonl` name encodes. A forked thread is named
/// `..-<parent>_<child>`, and the file is the child's.
#[must_use]
pub fn thread_id_from_rollout_name(name: &str) -> Option<String> {
    let stem = name
        .strip_prefix(CODEX_ROLLOUT_PREFIX)?
        .strip_suffix(CODEX_ROLLOUT_SUFFIX)?;
    let tail = stem.rfind('_').map_or(stem, |at| &stem[at + 1..]);
    THREAD_ID_AT_END
        .find(tail)
        .map(|found| found.as_str().to_owned())
}

/// Whether a name is a rollout Codex has compressed. Deliberately not wired into
/// [`thread_id_from_rollout_name`]: a compressed file must never become a card.
#[must_use]
pub fn is_compressed_rollout_name(name: &str) -> bool {
    name.starts_with(CODEX_ROLLOUT_PREFIX) && name.ends_with(CODEX_ROLLOUT_COMPRESSED_SUFFIX)
}

/// The thread id a `<id>.lock` name encodes. `.coordination.lock`, Codex's own global
/// lock, is skipped by its leading dot.
#[must_use]
pub fn thread_id_from_lock_name(name: &str) -> Option<String> {
    if name.starts_with('.') {
        return None;
    }
    let id = name.strip_suffix(CODEX_LOCK_SUFFIX)?;
    (!id.is_empty()).then(|| id.to_owned())
}

/* ------------------------------------------------------------------ *
 * One rollout
 * ------------------------------------------------------------------ */

/// Everything one rollout has said about itself so far.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CodexRolloutFacts {
    /// From `session_meta`, else from the file name.
    pub thread_id: Option<String>,
    /// The spawning thread.
    pub parent_thread_id: Option<String>,
    /// Working directory.
    pub cwd: Option<String>,
    /// Model: the last one any record named.
    pub model: Option<String>,
    /// Effort: the last one any record named.
    pub effort: Option<String>,
    /// `cli_version`.
    pub version: Option<String>,
    /// `exec`, `vscode`, `subagent`.
    pub origin: Option<String>,
    /// The first `session_meta`'s time stamp.
    pub started_at: Option<f64>,
    /// The last cumulative counters.
    pub tokens: Option<SessionTokens>,
    /// Tool calls recorded.
    pub tool_calls: u64,
    /// The innermost call still without its output.
    pub current_tool: Option<String>,
    /// Turns opened and not yet closed. `> 0` is `busy`.
    pub open_turns: u64,
    /// True once a turn boundary has been seen at all.
    pub saw_turn: bool,
    /// The last human turn. Only with task text on.
    pub task: Option<String>,
}

/// What one [`CodexRollout::read`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RolloutRead {
    /// Anything moved: lines, the mtime, a restart.
    pub changed: bool,
    /// The file is gone.
    pub missing: bool,
}

/// One rollout file, tailed by byte offset. The accumulator is a handful of scalars; no
/// per-line record is kept.
#[derive(Debug)]
pub struct CodexRollout {
    file: PathBuf,
    thread_id_from_name: Option<String>,
    tailer: TranscriptTailer,
    options: ExtractOptions,
    facts: CodexRolloutFacts,
    open_calls: Vec<String>,
    last_write: Option<f64>,
    size: u64,
}

impl CodexRollout {
    /// A reader for one rollout. Nothing is opened until the first read.
    #[must_use]
    pub fn new(file: impl Into<PathBuf>, options: ExtractOptions) -> Self {
        let file = file.into();
        let thread_id_from_name = file
            .file_name()
            .and_then(|name| thread_id_from_rollout_name(&name.to_string_lossy()));
        let tailer = TranscriptTailer::new(
            file.clone(),
            TailerOptions {
                max_bytes_per_read: Some(MAX_BYTES_PER_READ),
                ..TailerOptions::default()
            },
        );
        CodexRollout {
            file,
            thread_id_from_name,
            tailer,
            options,
            facts: CodexRolloutFacts::default(),
            open_calls: Vec::new(),
            last_write: None,
            size: 0,
        }
    }

    /// The file.
    #[must_use]
    pub fn file(&self) -> &Path {
        &self.file
    }

    /// The thread id the file name encodes, before a line has been read.
    #[must_use]
    pub fn thread_id_from_name(&self) -> Option<&str> {
        self.thread_id_from_name.as_deref()
    }

    /// `mtimeMs` of the rollout as of the last read.
    #[must_use]
    pub fn last_write_at(&self) -> Option<f64> {
        self.last_write
    }

    /// Size of the rollout as of the last read.
    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.size
    }

    /// Bytes pulled off disk since this reader was built.
    #[must_use]
    pub fn bytes_read(&self) -> u64 {
        self.tailer.bytes_read()
    }

    /// What the rollout has said so far.
    #[must_use]
    pub fn facts(&self) -> CodexRolloutFacts {
        let mut facts = self.facts.clone();
        if facts.thread_id.is_none() {
            facts.thread_id.clone_from(&self.thread_id_from_name);
        }
        facts.current_tool = self.open_calls.last().cloned();
        facts
    }

    /// Read everything appended since the last pass, in slices of at most 4 MiB.
    pub fn read(&mut self) -> RolloutRead {
        let mut changed = false;
        loop {
            let result = self.tailer.read();
            if result.missing {
                return RolloutRead {
                    changed,
                    missing: true,
                };
            }
            if result.restarted {
                self.reset();
                changed = true;
            }
            self.size = result.size;
            if let Some(mtime) = result.mtime_ms {
                if Some(mtime) != self.last_write {
                    self.last_write = Some(mtime);
                    changed = true;
                }
            }
            if !result.lines.is_empty() {
                changed = true;
            }
            for line in &result.lines {
                self.apply(line);
            }
            if result.bytes_read == 0 {
                break;
            }
        }
        RolloutRead {
            changed,
            missing: false,
        }
    }

    fn reset(&mut self) {
        self.facts = CodexRolloutFacts::default();
        self.open_calls.clear();
    }

    fn apply(&mut self, line: &str) {
        use CodexEventKind as Kind;
        let Some(event) = extract_codex_line(line, self.options) else {
            return;
        };
        let facts = &mut self.facts;
        let keep = |slot: &mut Option<String>, value: Option<String>| {
            if value.is_some() {
                *slot = value;
            }
        };
        keep(&mut facts.thread_id, event.thread_id);
        keep(&mut facts.parent_thread_id, event.parent_thread_id);
        keep(&mut facts.cwd, event.cwd);
        keep(&mut facts.model, event.model);
        keep(&mut facts.effort, event.effort);
        keep(&mut facts.version, event.version);
        keep(&mut facts.origin, event.origin);
        if event.tokens.is_some() {
            facts.tokens = event.tokens;
        }

        match event.kind {
            // A forked thread carries a second `session_meta`; the first one's stamp is
            // when this file started being written.
            Kind::SessionMeta => {
                if facts.started_at.is_none() {
                    facts.started_at = event.at;
                }
            }
            Kind::TurnStarted => {
                facts.saw_turn = true;
                facts.open_turns += 1;
            }
            Kind::TurnEnded => {
                facts.saw_turn = true;
                facts.open_turns = facts.open_turns.saturating_sub(1);
                // An aborted turn never writes the outputs it owed.
                self.open_calls.clear();
            }
            Kind::ToolCall => {
                facts.tool_calls += 1;
                self.open_calls
                    .push(event.tool_name.unwrap_or_else(|| "tool".to_owned()));
            }
            Kind::ToolOutput => {
                self.open_calls.pop();
            }
            Kind::ToolItem => {
                // Named by what actually ran; the call it belongs to was already counted.
                if let (Some(name), Some(last)) = (event.tool_name, self.open_calls.last_mut()) {
                    *last = name;
                }
            }
            Kind::UserTurn => {
                // The **last** human turn: a thread open for an hour is not still doing
                // what it was opened for.
                if event.task_text.is_some() {
                    facts.task = event.task_text;
                }
            }
            Kind::TurnContext | Kind::Settings | Kind::Tokens => {}
        }
    }
}

/* ------------------------------------------------------------------ *
 * The store
 * ------------------------------------------------------------------ */

/// A Codex thread on its way to the canvas: a [`Session`] plus the two measured fields a
/// [`SessionView`] adds, because they come out of the same file here.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CodexSession {
    /// The session.
    pub session: Session,
    /// Tool calls the rollout has recorded, when there were any.
    pub tool_calls: Option<u64>,
    /// Age of the rollout's last write at snapshot time.
    pub write_age_ms: Option<f64>,
}

impl CodexSession {
    /// The view the join puts on the canvas, as `state.ts` built it: no tree to join and no
    /// capture, so `roots` and `orphans` are empty, `tree_read` is true (the rollout was
    /// read: "no subagents" is an answer), and the rollout's mtime is also `transcript_at`.
    #[must_use]
    pub fn to_view(&self) -> SessionView {
        SessionView {
            session: self.session.clone(),
            roots: Vec::new(),
            tree_tokens: None,
            orphans: Vec::new(),
            tool_calls: self.tool_calls,
            transcript_at: self.session.last_write_at,
            write_age_ms: self.write_age_ms,
            tree_read: true,
        }
    }
}

/// What one pass over the store found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CodexScan {
    /// False when the store does not exist (or cannot be listed): Codex is not installed.
    pub configured: bool,
    /// Rollout files the last pass listed, live or not.
    pub rollouts: u64,
    /// Distinct thread locks the last pass listed.
    pub locks: u64,
    /// Whether the lock directory exists at all.
    pub locks_configured: bool,
    /// Sessions currently on the canvas.
    pub sessions: u64,
    /// Rollouts that could not be read. Always zero here (module docs).
    pub warnings: u64,
    /// Rollouts Codex has compressed, which this reader does not open.
    pub compressed: u64,
}

/// How a [`CodexSessions`] reads.
#[derive(Debug, Clone, PartialEq)]
pub struct CodexSessionsOptions {
    /// The rollout store, `~/.codex/sessions`.
    pub sessions_dir: PathBuf,
    /// The lock directory, `~/.codex/thread-writer-locks`.
    pub locks_dir: PathBuf,
    /// Day directories to look back over; at least 1.
    pub days: usize,
    /// How long a lockless rollout keeps its card, ms.
    pub silence_ms: f64,
    /// Read the human turn's text. Off unless the caller says otherwise.
    pub task_text: bool,
}

impl CodexSessionsOptions {
    /// The defaults over two directories.
    #[must_use]
    pub fn new(sessions_dir: impl Into<PathBuf>, locks_dir: impl Into<PathBuf>) -> Self {
        CodexSessionsOptions {
            sessions_dir: sessions_dir.into(),
            locks_dir: locks_dir.into(),
            days: DEFAULT_CODEX_DAYS,
            silence_ms: DEFAULT_CODEX_SILENCE_MS,
            task_text: false,
        }
    }

    /// The defaults over this machine's store.
    #[must_use]
    pub fn from_env(env: &PathEnv) -> Self {
        CodexSessionsOptions::new(
            paths::codex_sessions_dir_path(env),
            paths::codex_thread_locks_dir_path(env),
        )
    }
}

/// The sessions as of the last pass, shared with the join.
pub type SharedCodexSessions = Arc<Mutex<Vec<CodexSession>>>;

/// What decides whether a pass is a change: everything but `last_seen_at`, which moves on
/// every pass by design (and `write_age_ms`, `version`, `kind`, which the TypeScript left
/// out too).
type SessionPrint = (
    SessionStatus,
    SessionState,
    Option<String>,
    [Option<String>; 4],
    [Option<f64>; 2],
    Option<u64>,
    Option<SessionTokens>,
);

fn print_of(session: &CodexSession) -> SessionPrint {
    let s = &session.session;
    (
        s.status,
        s.state,
        s.cwd.clone(),
        [
            s.model.clone(),
            s.effort.clone(),
            s.current_tool.clone(),
            s.task.clone(),
        ],
        [s.started_at, s.last_write_at],
        session.tool_calls,
        s.tokens,
    )
}

/// Codex threads on this machine, as far as the rollout store can describe them. A
/// [`Refresh`] reader: run it with [`crate::poll::Poller`].
#[derive(Debug)]
pub struct CodexSessions {
    options: CodexSessionsOptions,
    /// In the order first listed, as the TypeScript's `Map` kept them.
    rollouts: Vec<CodexRollout>,
    sessions: HashMap<String, CodexSession>,
    /// Thread ids seen with no lock, against the pass they were first missed.
    quiet_since: HashMap<String, f64>,
    scan: CodexScan,
    shared: SharedCodexSessions,
    subscribers: Vec<Sender<Vec<CodexSession>>>,
}

impl CodexSessions {
    /// A reader. Nothing is read until the first pass.
    #[must_use]
    pub fn new(options: CodexSessionsOptions) -> Self {
        let options = CodexSessionsOptions {
            days: options.days.max(1),
            ..options
        };
        CodexSessions {
            options,
            rollouts: Vec::new(),
            sessions: HashMap::new(),
            quiet_since: HashMap::new(),
            scan: CodexScan::default(),
            shared: Arc::new(Mutex::new(Vec::new())),
            subscribers: Vec::new(),
        }
    }

    /// How it reads.
    #[must_use]
    pub fn options(&self) -> &CodexSessionsOptions {
        &self.options
    }

    /// Sessions as of the last pass, oldest first.
    #[must_use]
    pub fn snapshot(&self) -> Vec<CodexSession> {
        sorted(self.sessions.values().cloned().collect())
    }

    /// The last pass's sessions, shared: hold this and hand the reader to a poller.
    #[must_use]
    pub fn shared(&self) -> SharedCodexSessions {
        Arc::clone(&self.shared)
    }

    /// A channel that receives the sorted sessions whenever they moved.
    pub fn subscribe(&mut self) -> Receiver<Vec<CodexSession>> {
        let (tx, rx) = mpsc::channel();
        self.subscribers.push(tx);
        rx
    }

    /// What the last pass found.
    #[must_use]
    pub fn scan(&self) -> CodexScan {
        CodexScan {
            sessions: self.sessions.len() as u64,
            ..self.scan
        }
    }

    /// One pass over the store at `now_ms`. True when the sessions moved.
    pub fn refresh_at(&mut self, now_ms: f64) -> bool {
        let files = self.list_rollouts();
        let locks = self.list_locks();
        let now = now_ms;

        let wanted: HashSet<&PathBuf> = files.iter().collect();
        self.rollouts
            .retain(|rollout| wanted.contains(&rollout.file));

        let mut gone: HashSet<PathBuf> = HashSet::new();
        for file in &files {
            let at = match self.rollouts.iter().position(|r| &r.file == file) {
                Some(at) => at,
                None => {
                    self.rollouts.push(CodexRollout::new(
                        file.clone(),
                        ExtractOptions {
                            task_text: self.options.task_text,
                        },
                    ));
                    self.rollouts.len() - 1
                }
            };
            if self.rollouts[at].read().missing {
                gone.insert(file.clone());
            }
        }
        self.rollouts
            .retain(|rollout| !gone.contains(&rollout.file));

        let silence = self.options.silence_ms;
        let mut next: HashMap<String, CodexSession> = HashMap::new();
        for rollout in &self.rollouts {
            let facts = rollout.facts();
            let Some(thread_id) = facts.thread_id.clone() else {
                continue;
            };
            let locked = locks.contains(&thread_id);
            let write_age = rollout.last_write_at().map(|written| now - written);

            // Locked: alive. No lock but recent bytes: unknown, never alive. No lock and no
            // recent bytes: a card only for a thread that already had one, for one window.
            let recent = write_age.is_some_and(|age| age <= silence);
            if locked || recent {
                self.quiet_since.remove(&thread_id);
            } else {
                if !self.sessions.contains_key(&thread_id) {
                    continue;
                }
                let since = *self.quiet_since.entry(thread_id.clone()).or_insert(now);
                if now - since > silence {
                    continue;
                }
            }
            let session = self.to_session(&thread_id, &facts, rollout, locked, now, write_age);
            next.insert(thread_id, session);
        }
        self.quiet_since.retain(|id, _| next.contains_key(id));
        self.publish(next)
    }

    fn to_session(
        &self,
        thread_id: &str,
        facts: &CodexRolloutFacts,
        rollout: &CodexRollout,
        locked: bool,
        now: f64,
        write_age: Option<f64>,
    ) -> CodexSession {
        let status = if !facts.saw_turn {
            SessionStatus::Unknown
        } else if facts.open_turns > 0 {
            SessionStatus::Busy
        } else {
            SessionStatus::Idle
        };
        let previous = self.sessions.get(thread_id);
        let started_at = match (facts.started_at, previous) {
            (None, Some(previous)) => previous.session.started_at,
            (started, _) => started,
        };
        CodexSession {
            session: Session {
                id: thread_id.to_owned(),
                provider: Provider::Codex,
                pid: NO_PID,
                cwd: facts.cwd.clone(),
                kind: facts.origin.clone(),
                name: None,
                status,
                waiting_for: None,
                model: facts.model.clone(),
                effort: facts.effort.clone(),
                started_at,
                last_write_at: rollout.last_write_at(),
                status_updated_at: None,
                version: facts.version.clone(),
                context_window: None,
                cost_usd: None,
                captured_at: None,
                capture_blocked_by: None,
                tokens: facts.tokens,
                current_tool: facts.current_tool.clone(),
                task: facts.task.clone(),
                agents: Vec::new(),
                // The lock is the only evidence a writer holds this thread.
                state: if locked {
                    SessionState::Alive
                } else {
                    SessionState::Unknown
                },
                source: SessionSource::Files,
                last_seen_at: now,
            },
            tool_calls: (facts.tool_calls > 0).then_some(facts.tool_calls),
            write_age_ms: write_age.map(js::max_zero),
        }
    }

    fn publish(&mut self, next: HashMap<String, CodexSession>) -> bool {
        let moved = next.len() != self.sessions.len()
            || next.iter().any(|(id, session)| {
                self.sessions
                    .get(id)
                    .is_none_or(|previous| print_of(previous) != print_of(session))
            });
        self.sessions = next;
        let snapshot = self.snapshot();
        *self.shared.lock().unwrap_or_else(PoisonError::into_inner) = snapshot.clone();
        if moved {
            self.subscribers
                .retain(|tx| tx.send(snapshot.clone()).is_ok());
        }
        moved
    }

    /// The newest `days` day directories' rollout files. Walked by directory *name*: the
    /// tree is `<year>/<month>/<day>` and the names sort, so no file is touched.
    fn list_rollouts(&mut self) -> Vec<PathBuf> {
        let days = self.list_day_dirs();
        let mut files = Vec::new();
        let mut compressed = 0;
        for day in days {
            let Listing::Entries(entries) = files::list_dir(&day) else {
                continue;
            };
            let mut names: Vec<String> = entries.into_iter().map(|entry| entry.name).collect();
            node_readdir_order(&mut names);
            for name in names {
                // Counted and left alone: a compressed rollout is at least seven days old.
                if is_compressed_rollout_name(&name) {
                    compressed += 1;
                    continue;
                }
                if name.starts_with(CODEX_ROLLOUT_PREFIX) && name.ends_with(CODEX_ROLLOUT_SUFFIX) {
                    files.push(day.join(name));
                }
            }
        }
        self.scan.rollouts = files.len() as u64;
        self.scan.compressed = compressed;
        files
    }

    fn list_day_dirs(&mut self) -> Vec<PathBuf> {
        // The root alone tells "no store" from an empty one.
        let Listing::Entries(entries) = files::list_dir(&self.options.sessions_dir) else {
            self.scan.configured = false;
            return Vec::new();
        };
        self.scan.configured = true;
        let mut days = Vec::new();
        for year in newest_first(dir_names(entries)) {
            let year_dir = self.options.sessions_dir.join(&year);
            for month in newest_first(subdirs(&year_dir)) {
                let month_dir = year_dir.join(&month);
                for day in newest_first(subdirs(&month_dir)) {
                    days.push(month_dir.join(day));
                    if days.len() >= self.options.days {
                        return days;
                    }
                }
            }
        }
        days
    }

    /// Thread ids with a lock held right now: the listing and nothing else.
    fn list_locks(&mut self) -> HashSet<String> {
        let Listing::Entries(entries) = files::list_dir(&self.options.locks_dir) else {
            self.scan.locks_configured = false;
            self.scan.locks = 0;
            return HashSet::new();
        };
        self.scan.locks_configured = true;
        let ids: HashSet<String> = entries
            .iter()
            .filter_map(|entry| thread_id_from_lock_name(&entry.name))
            .collect();
        self.scan.locks = ids.len() as u64;
        ids
    }
}

impl Refresh for CodexSessions {
    fn refresh(&mut self, pass: &mut Pass) {
        // The lock directory is what is watched: a lock appears when a thread opens and
        // vanishes when it closes, and it is one directory rather than a growing tree.
        pass.watch(self.options.locks_dir.clone());
        self.refresh_at(pass.now_ms());
    }
}

fn dir_names(entries: Vec<files::Entry>) -> Vec<String> {
    entries
        .into_iter()
        .filter(|entry| entry.kind == EntryKind::Dir)
        .map(|entry| entry.name)
        .collect()
}

/// Subdirectories of one directory, or none: the date tree belongs to another program, and
/// a stray file or a vanished directory in it must not break the pass.
fn subdirs(dir: &Path) -> Vec<String> {
    match files::list_dir(dir) {
        Listing::Entries(entries) => dir_names(entries),
        Listing::Missing | Listing::Failed(_) => Vec::new(),
    }
}

/// `names.sort().reverse()`: JavaScript's default sort is UTF-16 code unit order.
fn newest_first(mut names: Vec<String>) -> Vec<String> {
    names.sort_by(|a, b| b.encode_utf16().cmp(a.encode_utf16()));
    names
}

fn sorted(mut sessions: Vec<CodexSession>) -> Vec<CodexSession> {
    sessions.sort_by(|a, b| {
        let a_at = a.session.started_at.unwrap_or(0.0);
        let b_at = b.session.started_at.unwrap_or(0.0);
        a_at.partial_cmp(&b_at)
            .unwrap_or(Ordering::Equal)
            .then_with(|| collate(&a.session.id, &b.session.id))
    });
    sessions
}

/// Root-collation order of the ASCII characters that have a weight, from the tab to `z`;
/// upper and lower case of a letter share a primary weight.
const ASCII_ORDER: &str =
    "\t\n\u{b}\u{c}\r _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$0123456789abcdefghijklmnopqrstuvwxyz";

/// One character's (primary, tertiary) weight, or `None` for a control character, which
/// the root collation ignores.
fn weight(character: char) -> Option<(u32, u8)> {
    if character.is_ascii() {
        let lower = character.to_ascii_lowercase();
        let primary = ASCII_ORDER.find(lower)?;
        return Some((primary as u32, u8::from(character.is_ascii_uppercase())));
    }
    Some((0x100 + u32::from(character), 0))
}

/// A fixed stand-in for `localeCompare` on thread ids: the root collation for ASCII (what
/// an English locale gives: punctuation, then digits, then letters case-blind, then lower
/// case before upper), code point order past ASCII, and plain code unit order as the last
/// word so that no two ids compare equal.
#[must_use]
pub fn collate(a: &str, b: &str) -> Ordering {
    let weights = |text: &str| -> Vec<(u32, u8)> { text.chars().filter_map(weight).collect() };
    let (left, right) = (weights(a), weights(b));
    left.iter()
        .map(|w| w.0)
        .cmp(right.iter().map(|w| w.0))
        .then_with(|| left.iter().map(|w| w.1).cmp(right.iter().map(|w| w.1)))
        .then_with(|| a.encode_utf16().cmp(b.encode_utf16()))
}

/// One pass over the store with nothing kept running: the scan and the sessions.
#[must_use]
pub fn read_codex_store(
    options: CodexSessionsOptions,
    now_ms: f64,
) -> (CodexScan, Vec<CodexSession>) {
    let mut codex = CodexSessions::new(options);
    codex.refresh_at(now_ms);
    (codex.scan(), codex.snapshot())
}

/// Whether the rollout store exists at all. Opens nothing.
#[must_use]
pub fn codex_installed(sessions_dir: &Path) -> bool {
    matches!(files::stat(sessions_dir), Stat::Found(info) if info.is_dir)
}

#[cfg(test)]
mod tests {
    //! `packages/core/test/codex-rollout.test.ts`, under the same names: the names and the
    //! parser. The tests over a store on disk are in `tests/codex_rollout.rs`.

    use super::*;

    const THREAD: &str = "00000000-0000-7000-8000-000000000001";
    const CHILD: &str = "00000000-0000-7000-8000-000000000002";

    fn fixture(name: &str) -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/codex")
            .join(name);
        std::fs::read_to_string(path).expect("a fixture")
    }

    fn off() -> ExtractOptions {
        ExtractOptions::default()
    }

    fn on() -> ExtractOptions {
        ExtractOptions { task_text: true }
    }

    #[test]
    fn a_rollout_name_gives_up_the_thread_id_and_a_forked_one_gives_up_the_child() {
        assert_eq!(
            thread_id_from_rollout_name(&format!("rollout-2026-09-09T04-00-00-{THREAD}.jsonl"))
                .as_deref(),
            Some(THREAD)
        );
        assert_eq!(
            thread_id_from_rollout_name(&format!(
                "rollout-2026-09-09T04-00-00-{THREAD}_{CHILD}.jsonl"
            ))
            .as_deref(),
            Some(CHILD)
        );
        assert_eq!(
            thread_id_from_rollout_name("rollout-nothing-uuid-shaped.jsonl"),
            None
        );
        assert_eq!(thread_id_from_rollout_name("auth.json"), None);
        assert_eq!(
            thread_id_from_rollout_name(&format!("{THREAD}.jsonl")),
            None
        );
    }

    #[test]
    fn n_wp_l6_a_compressed_rollout_is_recognised_by_name_and_gives_up_no_thread_id() {
        let compressed =
            format!("rollout-2026-09-09T04-00-00-{THREAD}{CODEX_ROLLOUT_COMPRESSED_SUFFIX}");
        assert!(is_compressed_rollout_name(&compressed));
        assert_eq!(thread_id_from_rollout_name(&compressed), None);
        assert!(!is_compressed_rollout_name(&format!(
            "rollout-2026-09-09T04-00-00-{THREAD}.jsonl"
        )));
        assert!(!is_compressed_rollout_name("auth.json.zst"));
        assert!(!is_compressed_rollout_name("notes.jsonl.zst"));
    }

    #[test]
    fn a_lock_name_gives_up_the_thread_id_and_the_global_lock_is_skipped() {
        assert_eq!(
            thread_id_from_lock_name(&format!("{THREAD}.lock")).as_deref(),
            Some(THREAD)
        );
        assert_eq!(thread_id_from_lock_name(".coordination.lock"), None);
        assert_eq!(thread_id_from_lock_name("notalock"), None);
    }

    #[test]
    fn the_parser_never_throws_whatever_it_is_handed() {
        for raw in [
            "",
            "{",
            "null",
            "[]",
            "\"a string\"",
            r#"{"type":"session_meta"}"#,
            r#"{"payload":1}"#,
        ] {
            assert_eq!(extract_codex_line(raw, off()), None, "{raw}");
        }
    }

    #[test]
    fn session_meta_gives_the_thread_its_identity_and_nothing_more() {
        let text = fixture("rollout-closed.jsonl");
        let first = text.split('\n').next().unwrap();
        let event = extract_codex_line(first, off()).unwrap();
        assert_eq!(event.kind, CodexEventKind::SessionMeta);
        assert_eq!(event.thread_id.as_deref(), Some(THREAD));
        assert_eq!(event.cwd.as_deref(), Some("/proj/demo"));
        assert_eq!(event.version.as_deref(), Some("0.0.0"));
        assert_eq!(event.origin.as_deref(), Some("exec"));
        assert_eq!(event.model.as_deref(), Some("gpt-0-demo"));
        assert!(!format!("{event:?}").contains("redacted"));
    }

    #[test]
    fn a_subagent_rollout_names_its_parent_thread() {
        let text = fixture("rollout-subagent.jsonl");
        let event = extract_codex_line(text.split('\n').next().unwrap(), off()).unwrap();
        assert_eq!(event.thread_id.as_deref(), Some(CHILD));
        assert_eq!(event.parent_thread_id.as_deref(), Some(THREAD));
        assert_eq!(event.origin.as_deref(), Some("subagent"));
    }

    #[test]
    fn codexs_cumulative_counters_become_nazars_four_with_the_cache_read_taken_out() {
        let text = fixture("rollout-closed.jsonl");
        let tokens = text
            .split('\n')
            .filter(|line| !line.is_empty())
            .filter_map(|line| extract_codex_line(line, off()))
            .rfind(|event| event.kind == CodexEventKind::Tokens)
            .and_then(|event| event.tokens);
        assert_eq!(
            tokens,
            Some(SessionTokens {
                input: Some(3600.0),
                output: Some(1800.0),
                cache_read: Some(38_400.0),
                cache_write: Some(0.0),
            })
        );
    }

    #[test]
    fn the_human_turn_is_unreadable_unless_the_caller_asked_for_it() {
        let text = fixture("rollout-closed.jsonl");
        let line = text
            .split('\n')
            .find(|one| one.contains(r#""role":"user""#))
            .unwrap();
        assert_eq!(extract_codex_line(line, off()), None);
        let asked = extract_codex_line(line, on()).unwrap();
        assert_eq!(asked.kind, CodexEventKind::UserTurn);
        assert_eq!(asked.task_text.as_deref(), Some("task placeholder"));
    }

    #[test]
    fn codexs_own_injections_are_stripped_so_a_turn_of_harness_is_no_task() {
        let text = fixture("rollout-open.jsonl");
        let line = text
            .split('\n')
            .find(|one| one.contains("environment_context"))
            .unwrap();
        assert_eq!(extract_codex_line(line, on()), None);
    }

    #[test]
    fn the_parser_emits_no_prompt_no_command_and_no_output_over_every_fixture() {
        for name in [
            "rollout-open.jsonl",
            "rollout-closed.jsonl",
            "rollout-subagent.jsonl",
        ] {
            let text = fixture(name);
            let events: Vec<CodexEvent> = text
                .split('\n')
                .filter(|line| !line.is_empty())
                .filter_map(|line| extract_codex_line(line, on()))
                .collect();
            let dump = format!("{events:?}");
            assert!(
                !dump.contains("[redacted]"),
                "{name}: a redacted field reached an event"
            );
            assert!(
                !dump.contains("environment_context"),
                "{name}: harness text survived"
            );
        }
    }

    // Beyond the TypeScript suite.

    #[test]
    fn ids_collate_as_an_english_locale_does() {
        let mut ids = vec!["b", "B", "a-b", "ab", "aB", "Ab", "_x", "0", "z", "\u{e9}"];
        ids.sort_by(|a, b| collate(a, b));
        assert_eq!(
            ids,
            ["_x", "0", "a-b", "ab", "aB", "Ab", "b", "B", "z", "\u{e9}"]
        );
        assert_eq!(collate("a\u{1}", "a"), Ordering::Greater, "never equal");
    }
}
