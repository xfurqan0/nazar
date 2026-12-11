//! One live session's tree, assembled from the four things on disk. The port of
//! `packages/core/src/session-tree.ts`.
//!
//! ```text
//! <projectDir>/<sessionId>.jsonl                          the session's own transcript
//! <projectDir>/<sessionId>/subagents/agent-*.meta.json    the tree structure
//! <projectDir>/<sessionId>/subagents/agent-*.jsonl        one transcript per subagent
//! <projectDir>/<sessionId>/subagents/workflows/<runId>/   workflow-run grouping
//! ```
//!
//! Every transcript gets its own [`TranscriptTailer`] and its own [`TranscriptStats`], so the
//! dedupe is per file and a subagent's tokens are never folded into its parent's. The
//! parent-to-subagent bridge runs the other way: a `toolUseResult` in *any* transcript of the
//! session names the agent it launched, which is how a depth-2 agent gets its full model id
//! from its depth-1 parent's file.
//!
//! A pass costs one listing per directory, a re-read of the small meta files and one `stat`
//! per tailed transcript; transcripts stay incremental, so no byte is read twice. A pass
//! publishes only when a **clock-free fingerprint** moved, so an idle session emits nothing.
//!
//! # Driving it
//!
//! [`SessionTreeWatcher`] is a [`Refresh`] reader: a [`crate::poll::Poller`] built from
//! [`SessionTreeWatcher::poll_options`] runs it on the 2 s floor, and every pass asks to have
//! the transcript, `subagents/`, `workflows/`, each run directory and each agent transcript
//! watched. Tests call [`SessionTreeWatcher::refresh`] directly.
//!
//! # What the join reads
//!
//! - [`SessionTreeWatcher::subscribe`]: a [`SessionTreeSnapshot`] each time the fingerprint
//!   moves (the TypeScript's `change`).
//! - [`SessionTreeWatcher::handle`]: a [`SessionTreeHandle`] holding the latest snapshot,
//!   replaced after every pass whether or not it moved (the TypeScript's `snapshot()`), and
//!   the session-gone switch. `state.ts` called `setSessionGone` and the tree republished at
//!   once without reading: [`SessionTreeHandle::set_session_gone`] answers whether the value
//!   changed, and the join then kicks the poller; a kicked pass that finds the switch moved
//!   republishes from the last scan without reading, exactly as the original did.
//!
//! With task text off the extractor never reads prose, so neither the snapshot nor anything
//! the watcher keeps holds any; the switch is frozen at construction.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::agent_tree::{AgentActivity, BuildAgentTreeOptions, build_agent_tree};
use crate::js;
use crate::model::{Agent, AgentNode, SessionTokens};
use crate::paths::session_transcript_paths;
use crate::poll::{Cause, DEFAULT_DEBOUNCE, DEFAULT_POLL_INTERVAL, Pass, PollOptions, Refresh};
use crate::subagent_meta::{SubagentsScan, WorkflowRun, read_subagents_dir};
use crate::task_text::ExtractOptions;
use crate::transcript_extract::extract_transcript_line;
use crate::transcript_stats::{AgentBridge, TokenTotals, TranscriptStats, add_totals};
use crate::transcript_tailer::{TailerOptions, TranscriptTailer};

/// How one session's watcher is built.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionTreeOptions {
    /// The session's uuid, which is also its transcript's file name.
    pub session_id: String,
    /// `~/.claude/projects/<slug>` for the session's working directory.
    pub project_dir: PathBuf,
    /// The poll floor.
    pub poll_interval: Duration,
    /// How long after a watch event a pass runs.
    pub debounce: Duration,
    /// Whether to ask the poller to watch the tree's paths.
    pub watch: bool,
    /// How long after its last write an agent still counts as running.
    pub running_window_ms: Option<f64>,
    /// How long a transcript stays quiet before a closing turn counts as done.
    pub quiet_ms: Option<f64>,
    /// Read the human turn's text out of every transcript this watcher tails. Off unless the
    /// caller says otherwise; with it off no task text is ever in this process.
    pub task_text: bool,
}

impl SessionTreeOptions {
    /// The shipped timings, watching on, task text off.
    #[must_use]
    pub fn new(session_id: impl Into<String>, project_dir: impl Into<PathBuf>) -> Self {
        SessionTreeOptions {
            session_id: session_id.into(),
            project_dir: project_dir.into(),
            poll_interval: DEFAULT_POLL_INTERVAL,
            debounce: DEFAULT_DEBOUNCE,
            watch: true,
            running_window_ms: None,
            quiet_ms: None,
            task_text: false,
        }
    }
}

/// One session's tree as of one pass.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SessionTreeSnapshot {
    /// The session.
    pub session_id: String,
    /// Deduplicated totals for the session's own transcript.
    pub tokens: Option<TokenTotals>,
    /// The session plus every subagent under it.
    pub tree_tokens: Option<TokenTotals>,
    /// Last model of the session's own transcript.
    pub model: Option<String>,
    /// Last effort.
    pub effort: Option<String>,
    /// The tool running now.
    pub current_tool: Option<String>,
    /// The session's last human turn. Absent unless task text was asked for.
    pub task: Option<String>,
    /// `tool_use` blocks in the session's own transcript. Always present.
    pub tool_calls: Option<u64>,
    /// First timestamp of the session's own transcript.
    pub started_at: Option<f64>,
    /// `mtimeMs` of the session transcript.
    pub last_write_at: Option<f64>,
    /// Age of that write at this pass.
    pub write_age_ms: Option<f64>,
    /// Every agent, flat.
    pub agents: Vec<Agent>,
    /// The forest.
    pub roots: Vec<AgentNode>,
    /// Agents whose written parent did not resolve.
    pub orphans: Vec<String>,
    /// Workflow runs.
    pub workflow_runs: Vec<WorkflowRun>,
    /// Lines keyed on `message.id` alone, over every transcript.
    pub dedupe_fallbacks: u64,
    /// Meta files that could not be parsed on the last scan.
    pub warnings: u64,
    /// Bytes pulled off disk since this watcher started.
    pub bytes_read: u64,
    /// Transcripts tailed: the session's own plus one per subagent ever seen.
    pub files_tailed: u64,
}

impl SessionTreeSnapshot {
    /// Session tokens as the model's counters.
    #[must_use]
    pub fn session_tokens(&self) -> Option<SessionTokens> {
        self.tokens.map(TokenTotals::to_session_tokens)
    }

    /// Tree tokens as the model's counters.
    #[must_use]
    pub fn tree_session_tokens(&self) -> Option<SessionTokens> {
        self.tree_tokens.map(TokenTotals::to_session_tokens)
    }
}

/// What the join holds for one session's tree while the watcher runs on its own thread.
#[derive(Debug, Default)]
pub struct SessionTreeHandle {
    latest: Mutex<Option<SessionTreeSnapshot>>,
    session_gone: AtomicBool,
}

impl SessionTreeHandle {
    /// The snapshot of the last pass, or `None` before the first one.
    #[must_use]
    pub fn snapshot(&self) -> Option<SessionTreeSnapshot> {
        self.latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Say whether the owning session's process is gone. Returns whether the value changed;
    /// when it did, kick the poller and the next pass republishes at once.
    pub fn set_session_gone(&self, gone: bool) -> bool {
        self.session_gone.swap(gone, Ordering::SeqCst) != gone
    }

    fn session_gone(&self) -> bool {
        self.session_gone.load(Ordering::SeqCst)
    }

    fn store(&self, snapshot: &SessionTreeSnapshot) {
        *self.latest.lock().unwrap_or_else(PoisonError::into_inner) = Some(snapshot.clone());
    }
}

struct Tailed {
    tailer: TranscriptTailer,
    stats: TranscriptStats,
    last_write_at: Option<f64>,
}

impl Tailed {
    fn new(file: &Path) -> Self {
        Tailed {
            tailer: TranscriptTailer::new(file, TailerOptions::default()),
            stats: TranscriptStats::new(),
            last_write_at: None,
        }
    }
}

/// A fingerprint over everything but the fields derived from the clock. Numbers are spelled
/// as `JSON.stringify` spells them, so two snapshots fingerprint the same exactly when the
/// TypeScript's did.
#[derive(Default)]
struct Fingerprint(String);

impl Fingerprint {
    fn num(&mut self, value: Option<f64>) {
        match value {
            Some(value) => self.0.push_str(&js::json_number(value)),
            None => self.0.push_str("null"),
        }
        self.0.push(',');
    }

    fn text(&mut self, value: Option<&str>) {
        match value {
            Some(value) => self.0.push_str(&serde_json::Value::from(value).to_string()),
            None => self.0.push_str("null"),
        }
        self.0.push(',');
    }

    fn tokens(&mut self, value: Option<&TokenTotals>) {
        match value {
            Some(t) => {
                self.0.push('{');
                for n in [t.input, t.output, t.cache_read, t.cache_write] {
                    self.num(Some(n));
                }
                self.0.push_str("},");
            }
            None => self.0.push_str("null,"),
        }
    }

    fn session_tokens(&mut self, value: Option<&SessionTokens>) {
        match value {
            Some(t) => {
                self.0.push('{');
                for n in [t.input, t.output, t.cache_read, t.cache_write] {
                    // A counter the source did not fill is absent from the object.
                    match n {
                        Some(n) => self.num(Some(n)),
                        None => self.0.push_str("-,"),
                    }
                }
                self.0.push_str("},");
            }
            None => self.0.push_str("null,"),
        }
    }

    fn of(snapshot: &SessionTreeSnapshot) -> String {
        let mut fp = Fingerprint::default();
        fp.tokens(snapshot.tokens.as_ref());
        fp.tokens(snapshot.tree_tokens.as_ref());
        fp.text(snapshot.model.as_deref());
        fp.text(snapshot.effort.as_deref());
        fp.text(snapshot.current_tool.as_deref());
        // A new turn on an otherwise idle session changes nothing else.
        fp.text(snapshot.task.as_deref());
        fp.num(snapshot.tool_calls.map(|n| n as f64));
        fp.num(snapshot.started_at);
        fp.num(snapshot.last_write_at);
        fp.num(Some(snapshot.dedupe_fallbacks as f64));
        fp.num(Some(snapshot.warnings as f64));
        fp.0.push('[');
        for orphan in &snapshot.orphans {
            fp.text(Some(orphan));
        }
        fp.0.push_str("],[");
        for run in &snapshot.workflow_runs {
            fp.text(Some(&run.run_id));
            fp.0.push('[');
            for id in &run.agent_ids {
                fp.text(Some(id));
            }
            fp.0.push_str("],");
        }
        fp.0.push_str("],[");
        for agent in &snapshot.agents {
            fp.0.push('[');
            fp.text(Some(&agent.id));
            fp.text(agent.parent_agent_id.as_deref());
            fp.num(Some(agent.spawn_depth));
            fp.text(Some(&agent.agent_type));
            fp.text(agent.model.as_deref());
            fp.text(agent.model_id.as_deref());
            fp.text(agent.effort.as_deref());
            fp.text(agent.current_tool.as_deref());
            fp.text(agent.task.as_deref());
            fp.num(agent.tool_calls.map(|n| n as f64));
            fp.session_tokens(agent.tokens.as_ref());
            fp.num(agent.last_write_at);
            fp.text(Some(format!("{:?}", agent.state).as_str()));
            fp.text(agent.done_signal.map(|s| format!("{s:?}")).as_deref());
            fp.num(agent.ended_at);
            fp.num(agent.duration_ms);
            fp.text(Some(if agent.orphan.unwrap_or(false) {
                "t"
            } else {
                "f"
            }));
            fp.text(agent.workflow_run_id.as_deref());
            fp.0.push_str("],");
        }
        fp.0.push(']');
        fp.0
    }
}

/// One session's watcher. See the module documentation.
pub struct SessionTreeWatcher {
    session_id: String,
    transcript_file: PathBuf,
    subagents_dir: PathBuf,
    workflows_dir: PathBuf,
    poll_interval: Duration,
    debounce: Duration,
    watch: bool,
    running_window_ms: Option<f64>,
    quiet_ms: Option<f64>,
    extract_options: ExtractOptions,
    session_gone: bool,
    session_tail: Tailed,
    /// Insertion-ordered, as the TypeScript's `Map` was: bridges merge in this order.
    agent_tails: Vec<(String, Tailed)>,
    current: SessionTreeSnapshot,
    current_fingerprint: String,
    scan_warnings: u64,
    last_scan: SubagentsScan,
    subscribers: Vec<Sender<SessionTreeSnapshot>>,
    handle: Arc<SessionTreeHandle>,
}

impl std::fmt::Debug for SessionTreeWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionTreeWatcher")
            .field("session_id", &self.session_id)
            .field("files_tailed", &(1 + self.agent_tails.len()))
            .finish_non_exhaustive()
    }
}

impl SessionTreeWatcher {
    /// A watcher that has read nothing yet.
    #[must_use]
    pub fn new(options: SessionTreeOptions) -> Self {
        let paths = session_transcript_paths(&options.project_dir, &options.session_id);
        SessionTreeWatcher {
            session_tail: Tailed::new(&paths.transcript),
            transcript_file: paths.transcript,
            subagents_dir: paths.subagents_dir,
            workflows_dir: paths.workflows_dir,
            poll_interval: options.poll_interval,
            debounce: options.debounce,
            watch: options.watch,
            running_window_ms: options.running_window_ms,
            quiet_ms: options.quiet_ms,
            extract_options: ExtractOptions {
                task_text: options.task_text,
            },
            session_gone: false,
            agent_tails: Vec::new(),
            current: SessionTreeSnapshot {
                session_id: options.session_id.clone(),
                ..SessionTreeSnapshot::default()
            },
            current_fingerprint: String::new(),
            scan_warnings: 0,
            last_scan: SubagentsScan {
                missing_directory: true,
                ..SubagentsScan::default()
            },
            subscribers: Vec::new(),
            handle: Arc::new(SessionTreeHandle::default()),
            session_id: options.session_id,
        }
    }

    /// The schedule this watcher wants: the poll floor, no watch factory.
    #[must_use]
    pub fn poll_options(&self) -> PollOptions {
        PollOptions {
            timers: vec![self.poll_interval],
            debounce: self.debounce,
            watch: None,
        }
    }

    /// The session.
    #[must_use]
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// The session's transcript.
    #[must_use]
    pub fn transcript_file(&self) -> &Path {
        &self.transcript_file
    }

    /// Hear about every snapshot whose fingerprint moved. Call before the poller starts.
    pub fn subscribe(&mut self) -> Receiver<SessionTreeSnapshot> {
        let (tx, rx) = mpsc::channel();
        self.subscribers.push(tx);
        rx
    }

    /// The handle the join keeps.
    #[must_use]
    pub fn handle(&self) -> Arc<SessionTreeHandle> {
        Arc::clone(&self.handle)
    }

    /// The tree as of the last pass.
    #[must_use]
    pub fn snapshot(&self) -> &SessionTreeSnapshot {
        &self.current
    }

    /// Tell the watcher its session's process is gone, directly (tests, or a caller that
    /// owns the watcher). Republishes at once, without reading, when the answer changes.
    pub fn set_session_gone(&mut self, gone: bool, now_ms: f64) {
        self.handle.set_session_gone(gone);
        if self.session_gone == gone {
            return;
        }
        self.session_gone = gone;
        let scan = std::mem::take(&mut self.last_scan);
        self.publish(&scan, now_ms);
        self.last_scan = scan;
    }

    /// The paths a pass asks to have watched: the transcript, `subagents/`, `workflows/`,
    /// each workflow run directory and each agent transcript. Empty with watching off.
    #[must_use]
    pub fn watch_targets(&self) -> Vec<PathBuf> {
        if !self.watch {
            return Vec::new();
        }
        let mut targets = vec![
            self.transcript_file.clone(),
            self.subagents_dir.clone(),
            self.workflows_dir.clone(),
        ];
        targets.extend(self.current.workflow_runs.iter().map(|run| run.dir.clone()));
        targets.extend(
            self.agent_tails
                .iter()
                .map(|(_, tail)| tail.tailer.file().to_path_buf()),
        );
        targets
    }

    /// One pass: scan the directory, read what was appended, rebuild the tree.
    pub fn refresh(&mut self, now_ms: f64) {
        let scan = read_subagents_dir(&self.subagents_dir);
        self.scan_warnings = scan.warnings;

        let options = self.extract_options;
        drain(&mut self.session_tail, options);
        for entry in &scan.transcripts {
            let at = match self
                .agent_tails
                .iter()
                .position(|(id, _)| *id == entry.agent_id)
            {
                Some(at) => at,
                None => {
                    self.agent_tails
                        .push((entry.agent_id.clone(), Tailed::new(&entry.file)));
                    self.agent_tails.len() - 1
                }
            };
            drain(&mut self.agent_tails[at].1, options);
        }

        self.publish(&scan, now_ms);
        self.last_scan = scan;
    }

    fn publish(&mut self, scan: &SubagentsScan, now: f64) {
        // Bridges are session-wide: a depth-2 agent is named in its depth-1 parent's
        // transcript. Later tails overwrite earlier ones, as `Map.set` did.
        let mut bridges: HashMap<String, AgentBridge> =
            self.session_tail.stats.agent_bridges().clone();
        for (_, tail) in &self.agent_tails {
            for (agent_id, bridge) in tail.stats.agent_bridges() {
                bridges.insert(agent_id.clone(), bridge.clone());
            }
        }

        let mut activity: HashMap<String, AgentActivity> = HashMap::new();
        for (agent_id, tail) in &self.agent_tails {
            let stats = &tail.stats;
            activity.insert(
                agent_id.clone(),
                AgentActivity {
                    tokens: stats.tokens().map(TokenTotals::to_session_tokens),
                    effort: stats.effort().map(str::to_owned),
                    model: stats.model().map(str::to_owned),
                    current_tool: stats.current_tool().map(str::to_owned),
                    // The first human turn of a subagent's transcript is its brief.
                    task: stats.first_task().map(str::to_owned),
                    tool_calls: Some(stats.tool_calls()),
                    started_at: stats.started_at(),
                    last_event_at: stats.last_event_at(),
                    last_write_at: tail.last_write_at,
                    last_line_type: stats.last_line_type(),
                    pending_tool_use: Some(stats.pending_tool_use()),
                },
            );
        }

        let tree = build_agent_tree(&BuildAgentTreeOptions {
            session_id: &self.session_id,
            metas: &scan.metas,
            activity: &activity,
            bridges: &bridges,
            now,
            running_window_ms: self.running_window_ms,
            quiet_ms: self.quiet_ms,
            session_gone: self.session_gone,
            omit_description: false,
        });

        let session_stats = &self.session_tail.stats;
        let last_write_at = self.session_tail.last_write_at;
        let bytes_read = self.session_tail.tailer.bytes_read()
            + self
                .agent_tails
                .iter()
                .map(|(_, tail)| tail.tailer.bytes_read())
                .sum::<u64>();

        let tokens = session_stats.tokens();
        let mut all_tokens = vec![tokens];
        all_tokens.extend(self.agent_tails.iter().map(|(_, tail)| tail.stats.tokens()));

        let snapshot = SessionTreeSnapshot {
            session_id: self.session_id.clone(),
            tokens,
            tree_tokens: add_totals(&all_tokens),
            model: session_stats.model().map(str::to_owned),
            effort: session_stats.effort().map(str::to_owned),
            current_tool: session_stats.current_tool().map(str::to_owned),
            // The last human turn of the session's own transcript: what it was asked most
            // recently.
            task: session_stats.last_task().map(str::to_owned),
            tool_calls: Some(session_stats.tool_calls()),
            started_at: session_stats.started_at(),
            last_write_at,
            write_age_ms: last_write_at.map(|at| js::max_zero(now - at)),
            agents: tree.agents,
            roots: tree.roots,
            orphans: tree.orphans,
            workflow_runs: scan.workflow_runs.clone(),
            dedupe_fallbacks: session_stats.dedupe_fallbacks()
                + self
                    .agent_tails
                    .iter()
                    .map(|(_, tail)| tail.stats.dedupe_fallbacks())
                    .sum::<u64>(),
            warnings: self.scan_warnings,
            bytes_read,
            files_tailed: 1 + self.agent_tails.len() as u64,
        };

        self.handle.store(&snapshot);
        let next = Fingerprint::of(&snapshot);
        self.current = snapshot;
        if next == self.current_fingerprint {
            return;
        }
        self.current_fingerprint = next;
        let current = &self.current;
        self.subscribers
            .retain(|subscriber| subscriber.send(current.clone()).is_ok());
    }
}

/// Read one file's appended bytes into its stats.
fn drain(tail: &mut Tailed, options: ExtractOptions) {
    let result = tail.tailer.read();
    if result.restarted {
        tail.stats.reset();
    }
    if let Some(mtime) = result.mtime_ms {
        tail.last_write_at = Some(mtime);
    }
    for line in &result.lines {
        if let Some(event) = extract_transcript_line(line, options) {
            tail.stats.add(&event);
        }
    }
}

impl Refresh for SessionTreeWatcher {
    fn refresh(&mut self, pass: &mut Pass) {
        let gone = self.handle.session_gone();
        if gone != self.session_gone {
            self.session_gone = gone;
            if pass.cause() == Cause::Kick {
                // What `setSessionGone` did: republish from the last scan, read nothing.
                let scan = std::mem::take(&mut self.last_scan);
                self.publish(&scan, pass.now_ms());
                self.last_scan = scan;
                for target in self.watch_targets() {
                    pass.watch(target);
                }
                return;
            }
        }
        SessionTreeWatcher::refresh(self, pass.now_ms());
        for target in self.watch_targets() {
            pass.watch(target);
        }
    }
}
