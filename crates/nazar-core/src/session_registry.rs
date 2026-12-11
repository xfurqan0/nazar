//! The live registry of Claude Code sessions on this machine. The port of
//! `packages/core/src/session-registry.ts`.
//!
//! Two sources, in this order of authority:
//!
//! 1. `~/.claude/sessions/<pid>.json` ([`crate::session_file`]), read on the poll floor
//!    (2 s) and, when the poller has a watch, a debounced 100 ms after it moves. An idle pass
//!    publishes nothing: the fingerprint decides that.
//! 2. `claude agents --json` ([`crate::claude_agents`]), run on the start pass and every
//!    25 s as the **liveness gate**, the poller's second timer. A failed call clears the
//!    list rather than keeping a stale one: "no news" must not keep a session on the canvas.
//!
//! Liveness is decided by neither, but by a probe of the pid ([`crate::liveness`]). A session
//! whose process is gone goes to `state: unknown` and is removed at the next gate: one gate
//! interval of "we no longer know", then gone. And it stays gone (N-WP20): the verdict is
//! remembered against the identity of the file it was made about, so a crash's leftover file
//! does not put the session straight back on the next pass, while a file whose bytes change
//! (a reused pid writes a new session id) gets a fresh hearing.
//!
//! # Driving it
//!
//! [`SessionRegistry`] is a [`Refresh`] reader. Run it with a [`crate::poll::Poller`] built
//! from [`SessionRegistry::poll_options`] (the shell adds a watch factory if it has one), or
//! call [`SessionRegistry::gate`] and [`SessionRegistry::refresh_files`] directly. The start
//! pass and timer 1 are gates; timer 0, a watch and a kick are plain passes.
//!
//! # What the join reads
//!
//! - [`SessionRegistry::subscribe`]: one [`SessionChange`] per pass that added, updated or
//!   removed a session, in the order the TypeScript emitted `change`. `removed` is what
//!   `session-ended` is built from.
//! - [`SessionRegistry::view`]: a shared [`RegistryView`] replaced after every pass, holding
//!   what `state.ts` reads off the registry: the sorted sessions, `commandAvailable`,
//!   `warnings`, `sessionFiles` and `sessionsDirectoryMissing`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::claude_agents::{AgentsEntry, AgentsRunner};
use crate::js;
use crate::liveness::{self, LivenessProbe};
use crate::model::{Provider, Session, SessionSource, SessionState, SessionStatus};
use crate::poll::{Cause, DEFAULT_DEBOUNCE, DEFAULT_POLL_INTERVAL, Pass, PollOptions, Refresh};
use crate::session_file::{SessionFileEntry, read_sessions_dir};

/// How often the liveness gate runs: inside the 20-30 s band.
pub const DEFAULT_GATE_INTERVAL: Duration = Duration::from_secs(25);

/// The timer index of the gate in [`SessionRegistry::poll_options`].
pub const GATE_TIMER: usize = 1;

/// Sessions added, updated and removed by one pass. Never all three empty.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SessionChange {
    /// New this pass.
    pub added: Vec<Session>,
    /// Changed in anything but `last_seen_at`.
    pub updated: Vec<Session>,
    /// Gone this pass: each one exactly once.
    pub removed: Vec<Session>,
}

/// What the join reads off the registry, as of the last pass.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RegistryView {
    /// Sessions, oldest start first, then by pid.
    pub sessions: Vec<Session>,
    /// Whether the last gate reached `claude agents --json`.
    pub command_available: bool,
    /// Malformed session files skipped so far, cumulative.
    pub warnings: u64,
    /// Session files the last scan found, alive or not.
    pub session_files: u64,
    /// The sessions directory does not exist.
    pub sessions_directory_missing: bool,
    /// Wall time of the last `claude agents --json` call.
    pub last_gate_ms: Option<f64>,
}

/// How a registry is built.
pub struct SessionRegistryOptions {
    /// Directory read. `paths::sessions_dir_path` in the shell; a temporary directory in
    /// every test.
    pub sessions_dir: PathBuf,
    /// The gate's period.
    pub gate_interval: Duration,
    /// The poll floor.
    pub poll_interval: Duration,
    /// How long after a watch event the pass runs.
    pub debounce: Duration,
    /// Whether to ask the poller to watch the sessions directory.
    pub watch: bool,
    /// The liveness probe.
    pub is_alive: Box<LivenessProbe>,
    /// The gate's command. `None` runs from the files alone: every session is then
    /// `source: files` and `command_available` stays false.
    pub run_agents: Option<AgentsRunner>,
}

impl std::fmt::Debug for SessionRegistryOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionRegistryOptions")
            .field("sessions_dir", &self.sessions_dir)
            .field("gate_interval", &self.gate_interval)
            .field("poll_interval", &self.poll_interval)
            .field("debounce", &self.debounce)
            .field("watch", &self.watch)
            .field("run_agents", &self.run_agents.is_some())
            .finish_non_exhaustive()
    }
}

impl SessionRegistryOptions {
    /// The shipped timings and the real liveness probe, over `sessions_dir`, with the gate
    /// command the caller chose (`claude_agents::default_runner()` in the shell).
    #[must_use]
    pub fn new(sessions_dir: impl Into<PathBuf>, run_agents: Option<AgentsRunner>) -> Self {
        SessionRegistryOptions {
            sessions_dir: sessions_dir.into(),
            gate_interval: DEFAULT_GATE_INTERVAL,
            poll_interval: DEFAULT_POLL_INTERVAL,
            debounce: DEFAULT_DEBOUNCE,
            watch: true,
            is_alive: Box::new(liveness::is_pid_alive),
            run_agents,
        }
    }
}

/// One pid's sources on one pass.
struct Draft<'a> {
    pid: u32,
    file: Option<&'a SessionFileEntry>,
    agent: Option<&'a AgentsEntry>,
}

impl Draft<'_> {
    fn source(&self) -> SessionSource {
        match (self.file.is_some(), self.agent.is_some()) {
            (true, true) => SessionSource::FilesAndCommand,
            (true, false) => SessionSource::Files,
            _ => SessionSource::Command,
        }
    }

    /// What a "this pid is dead" verdict was made about: the session file's content identity
    /// when there is one, the command's view of the session when there is not.
    fn identity(&self) -> String {
        if let Some(file) = self.file {
            return format!("file:{}", file.identity);
        }
        let agent = self.agent;
        format!(
            "command:{}:{}:{}",
            agent.and_then(|a| a.session_id.as_deref()).unwrap_or(""),
            agent.map_or("", |a| status_str(a.status)),
            agent
                .and_then(|a| a.started_at)
                .map(js::number_to_string)
                .unwrap_or_default()
        )
    }
}

fn status_str(status: SessionStatus) -> &'static str {
    match status {
        SessionStatus::Busy => "busy",
        SessionStatus::Idle => "idle",
        SessionStatus::Waiting => "waiting",
        SessionStatus::Unknown => "unknown",
    }
}

/// Everything but `last_seen_at`, which moves on every pass by design, and `agents`, which
/// the registry never fills.
fn same_fingerprint(a: &Session, b: &Session) -> bool {
    a.id == b.id
        && a.pid == b.pid
        && a.cwd == b.cwd
        && a.kind == b.kind
        && a.name == b.name
        && a.status == b.status
        && a.waiting_for == b.waiting_for
        && a.started_at == b.started_at
        && a.last_write_at == b.last_write_at
        && a.status_updated_at == b.status_updated_at
        && a.version == b.version
        && a.state == b.state
        && a.source == b.source
}

/// The registry. See the module documentation.
pub struct SessionRegistry {
    sessions_dir: PathBuf,
    gate_interval: Duration,
    poll_interval: Duration,
    debounce: Duration,
    watch: bool,
    is_alive: Box<LivenessProbe>,
    run_agents: Option<AgentsRunner>,
    /// Insertion-ordered, as the TypeScript's `Map` was.
    sessions: Vec<Session>,
    /// Gate number at which a pid first failed its liveness probe.
    unknown_at_gate: HashMap<u32, u64>,
    /// Pids already judged dead and dropped, against the identity that was judged.
    buried: HashMap<u32, String>,
    last_agents: Vec<AgentsEntry>,
    agents_ok: bool,
    warning_count: u64,
    last_gate_ms: Option<f64>,
    session_file_count: u64,
    sessions_dir_missing: bool,
    gate_count: u64,
    subscribers: Vec<Sender<SessionChange>>,
    view: Arc<Mutex<RegistryView>>,
}

impl std::fmt::Debug for SessionRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionRegistry")
            .field("sessions_dir", &self.sessions_dir)
            .field("sessions", &self.sessions.len())
            .field("gate_count", &self.gate_count)
            .finish_non_exhaustive()
    }
}

impl SessionRegistry {
    /// A registry that has read nothing yet.
    #[must_use]
    pub fn new(options: SessionRegistryOptions) -> Self {
        SessionRegistry {
            sessions_dir: options.sessions_dir,
            gate_interval: options.gate_interval,
            poll_interval: options.poll_interval,
            debounce: options.debounce,
            watch: options.watch,
            is_alive: options.is_alive,
            run_agents: options.run_agents,
            sessions: Vec::new(),
            unknown_at_gate: HashMap::new(),
            buried: HashMap::new(),
            last_agents: Vec::new(),
            agents_ok: false,
            warning_count: 0,
            last_gate_ms: None,
            session_file_count: 0,
            sessions_dir_missing: false,
            gate_count: 0,
            subscribers: Vec::new(),
            view: Arc::new(Mutex::new(RegistryView::default())),
        }
    }

    /// The schedule this registry wants: the poll floor as timer 0 and the gate as timer 1
    /// ([`GATE_TIMER`]), no watch factory (the shell adds one if it has one).
    #[must_use]
    pub fn poll_options(&self) -> PollOptions {
        PollOptions {
            timers: vec![self.poll_interval, self.gate_interval],
            debounce: self.debounce,
            watch: None,
        }
    }

    /// The directory this registry reads.
    #[must_use]
    pub fn sessions_dir(&self) -> &Path {
        &self.sessions_dir
    }

    /// Hear about every change from now on. Call before the poller starts.
    pub fn subscribe(&mut self) -> Receiver<SessionChange> {
        let (tx, rx) = mpsc::channel();
        self.subscribers.push(tx);
        rx
    }

    /// The shared view the join reads; replaced after every pass.
    #[must_use]
    pub fn view(&self) -> Arc<Mutex<RegistryView>> {
        Arc::clone(&self.view)
    }

    /// Sessions as of the last pass, oldest start first, then by pid.
    #[must_use]
    pub fn snapshot(&self) -> Vec<Session> {
        let mut out = self.sessions.clone();
        out.sort_by(|a, b| {
            let (x, y) = (a.started_at.unwrap_or(0.0), b.started_at.unwrap_or(0.0));
            x.partial_cmp(&y)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.pid.cmp(&b.pid))
        });
        out
    }

    /// Session files skipped so far because they were malformed.
    #[must_use]
    pub fn warnings(&self) -> u64 {
        self.warning_count
    }

    /// Wall time of the last `claude agents --json` call, in milliseconds.
    #[must_use]
    pub fn last_gate_ms(&self) -> Option<f64> {
        self.last_gate_ms
    }

    /// Whether the last gate reached `claude agents --json` successfully.
    #[must_use]
    pub fn command_available(&self) -> bool {
        self.agents_ok
    }

    /// Session files the last scan found, alive or not.
    #[must_use]
    pub fn session_files(&self) -> u64 {
        self.session_file_count
    }

    /// True when the sessions directory itself does not exist.
    #[must_use]
    pub fn sessions_directory_missing(&self) -> bool {
        self.sessions_dir_missing
    }

    /// One pass over the session files, without running the command.
    pub fn refresh_files(&mut self, now_ms: f64) {
        self.reconcile(false, now_ms);
    }

    /// One pass that also runs the command and ages out `unknown`.
    pub fn gate(&mut self, now_ms: f64) {
        self.reconcile(true, now_ms);
    }

    fn reconcile(&mut self, is_gate: bool, now: f64) {
        let scan = read_sessions_dir(&self.sessions_dir);
        self.warning_count += scan.warnings;
        self.session_file_count = scan.entries.len() as u64;
        self.sessions_dir_missing = scan.missing_directory;

        if is_gate {
            self.gate_count += 1;
            match self.run_agents.as_mut() {
                None => {
                    self.last_agents.clear();
                    self.agents_ok = false;
                }
                Some(run) => {
                    let result = run();
                    self.last_gate_ms = Some(result.duration_ms);
                    self.agents_ok = result.ok;
                    // A failed call is never patched over with a stale list.
                    self.last_agents = if result.ok {
                        result.entries
                    } else {
                        Vec::new()
                    };
                }
            }
        }

        // Drafts in the TypeScript's `Map` order: files in directory order, then command
        // entries, a command entry for a pid already seen keeping that pid's place.
        let mut drafts: Vec<Draft<'_>> = Vec::new();
        let mut index: HashMap<u32, usize> = HashMap::new();
        for file in &scan.entries {
            match index.get(&file.pid) {
                Some(&at) => {
                    drafts[at] = Draft {
                        pid: file.pid,
                        file: Some(file),
                        agent: None,
                    }
                }
                None => {
                    index.insert(file.pid, drafts.len());
                    drafts.push(Draft {
                        pid: file.pid,
                        file: Some(file),
                        agent: None,
                    });
                }
            }
        }
        for agent in &self.last_agents {
            match index.get(&agent.pid) {
                Some(&at) => drafts[at].agent = Some(agent),
                None => {
                    index.insert(agent.pid, drafts.len());
                    drafts.push(Draft {
                        pid: agent.pid,
                        file: None,
                        agent: Some(agent),
                    });
                }
            }
        }

        let mut next: Vec<Session> = Vec::new();
        for draft in &drafts {
            let identity = draft.identity();
            if let Some(grave) = self.buried.get(&draft.pid) {
                // Already judged dead, and the evidence has not moved since.
                if *grave == identity {
                    continue;
                }
                self.buried.remove(&draft.pid);
            }

            let alive = (self.is_alive)(draft.pid);
            if alive {
                self.unknown_at_gate.remove(&draft.pid);
            } else {
                match self.unknown_at_gate.get(&draft.pid) {
                    None => {
                        self.unknown_at_gate.insert(draft.pid, self.gate_count);
                    }
                    Some(&since) if self.gate_count > since => {
                        // A full gate interval as `unknown`: drop it, and remember which
                        // file the verdict was about.
                        self.unknown_at_gate.remove(&draft.pid);
                        self.buried.insert(draft.pid, identity);
                        continue;
                    }
                    Some(_) => {}
                }
            }
            next.push(self.to_session(draft, alive, now));
        }

        self.unknown_at_gate
            .retain(|pid, _| next.iter().any(|session| session.pid == *pid));
        // A grave with no file left behind it is nothing to remember.
        self.buried.retain(|pid, _| index.contains_key(pid));

        self.publish(next);
    }

    fn to_session(&self, draft: &Draft<'_>, alive: bool, now: f64) -> Session {
        let file = draft.file;
        let agent = draft.agent;
        let pick = |from_file: Option<&String>, from_agent: Option<&String>| {
            from_file.or(from_agent).cloned()
        };
        let session_id = pick(
            file.and_then(|f| f.session_id.as_ref()),
            agent.and_then(|a| a.session_id.as_ref()),
        );
        let status = file.map_or(SessionStatus::Unknown, |f| f.status);
        Session {
            id: session_id.unwrap_or_else(|| format!("pid-{}", draft.pid)),
            provider: Provider::Claude,
            pid: draft.pid,
            cwd: pick(
                file.and_then(|f| f.cwd.as_ref()),
                agent.and_then(|a| a.cwd.as_ref()),
            ),
            kind: pick(
                file.and_then(|f| f.kind.as_ref()),
                agent.and_then(|a| a.kind.as_ref()),
            ),
            name: pick(
                file.and_then(|f| f.name.as_ref()),
                agent.and_then(|a| a.name.as_ref()),
            ),
            // The session file is written on every status transition, so it leads; the
            // command fills in only what the file never carries.
            status: if status == SessionStatus::Unknown {
                agent.map_or(SessionStatus::Unknown, |a| a.status)
            } else {
                status
            },
            waiting_for: agent.and_then(|a| a.waiting_for.clone()),
            started_at: file
                .and_then(|f| f.started_at)
                .or_else(|| agent.and_then(|a| a.started_at)),
            last_write_at: file.and_then(|f| f.updated_at),
            status_updated_at: file.and_then(|f| f.status_updated_at),
            version: file.and_then(|f| f.version.clone()),
            agents: Vec::new(),
            state: if alive {
                SessionState::Alive
            } else {
                SessionState::Unknown
            },
            source: draft.source(),
            // Every draft has a source, so this is always the pass time; the TypeScript's
            // fallback to the previous value could not be reached.
            last_seen_at: now,
            ..Session::default()
        }
    }

    fn publish(&mut self, next: Vec<Session>) {
        let mut change = SessionChange::default();
        for session in &next {
            match self.sessions.iter().find(|old| old.pid == session.pid) {
                None => change.added.push(session.clone()),
                Some(previous) if !same_fingerprint(previous, session) => {
                    change.updated.push(session.clone());
                }
                Some(_) => {}
            }
        }
        for session in &self.sessions {
            if !next.iter().any(|new| new.pid == session.pid) {
                change.removed.push(session.clone());
            }
        }
        self.sessions = next;

        let view = RegistryView {
            sessions: self.snapshot(),
            command_available: self.agents_ok,
            warnings: self.warning_count,
            session_files: self.session_file_count,
            sessions_directory_missing: self.sessions_dir_missing,
            last_gate_ms: self.last_gate_ms,
        };
        *self.view.lock().unwrap_or_else(PoisonError::into_inner) = view;

        if change.added.is_empty() && change.updated.is_empty() && change.removed.is_empty() {
            return;
        }
        self.subscribers
            .retain(|subscriber| subscriber.send(change.clone()).is_ok());
    }
}

impl Refresh for SessionRegistry {
    fn refresh(&mut self, pass: &mut Pass) {
        let gate = matches!(pass.cause(), Cause::Start | Cause::Timer(GATE_TIMER));
        self.reconcile(gate, pass.now_ms());
        if self.watch {
            pass.watch(self.sessions_dir.clone());
        }
    }
}
