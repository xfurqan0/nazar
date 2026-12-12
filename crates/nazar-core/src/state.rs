//! The join: one snapshot of everything the canvas draws. The port of
//! `packages/core/src/state.ts`.
//!
//! The registry ([`crate::session_registry`]) knows which sessions exist, where they run and
//! whether they are waiting for the user. A tree watcher ([`crate::session_tree`]) knows, per
//! session, the subagent forest, the model, the effort, the current tool and the exact
//! deduplicated token totals. Neither knows about the other, and the canvas needs both, so
//! this module is the join. Three optional sources join it too: the Codex rollout store
//! ([`crate::codex_rollout`]), the status-line captures ([`crate::statusline_captures`]) and
//! `limits.json` ([`crate::limits_file`]). A machine without them produces exactly the state
//! it produced before them, because each reader answers "not configured" rather than zero.
//!
//! The join is deliberately thin: it owns no parsing and no watching of its own. It starts a
//! tree when a session appears with both a real session id and a working directory, stops it
//! when the session goes, and coalesces the readers' changes into one publish carrying the
//! whole state. Full snapshots rather than deltas: a canvas that subscribes late must be
//! correct without replaying anything.
//!
//! A field no source can fill stays `None` and is never invented as `0`
//! (`docs/pinned-internal-formats.md`, rule 3).
//!
//! # Threads
//!
//! The readers run on their own [`crate::poll::Poller`] threads and the join never reads a
//! file. It holds what each reader shares (the registry's [`RegistryView`], the capture
//! scan, the limits scan, the Codex sessions) and one channel of [`StateEvent`]s: a registry
//! change, a tree snapshot, or "a source moved". Whoever owns the join drains that channel —
//! [`NazarState::run`] on the engine's thread, a test by hand with [`NazarState::drain`] —
//! so every decision the TypeScript made on its one event loop is made here on one thread,
//! in the same order: a session that ended is announced **before** its tree is stopped,
//! because that is the last moment anything about it can still be said.
//!
//! # What moved from the TypeScript
//!
//! - **The project probe** is read after the snapshot is built instead of fired before it.
//!   The TypeScript fired it without waiting, so its answer reached the *next* publish; this
//!   reads it synchronously once the snapshot exists, which lands the answer in the same
//!   place — one publish later — without a thread.
//! - **A tree's first pass** is run by whoever creates the tree ([`CreateTree`]), and its
//!   snapshot handed back with the link, which is `tracked.snapshot ??= watcher.snapshot()`
//!   after `await watcher.start()`.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::codex_rollout::SharedCodexSessions;
use crate::limits_file::{LimitsScan, SharedLimitsScan};
use crate::model::{
    CaptureBlockReason, EmptyDiagnosis, EmptyReason, Session, SessionEnded, SessionState,
    SessionView, StateSnapshot,
};
use crate::poll::SharedClock;
use crate::project_settings::{CAPTURE_GRACE_MS, ProjectStatusLineProbe};
use crate::project_slug::{Platform, project_slug_for};
use crate::quota::select_quota;
use crate::session_registry::{RegistryView, SessionChange};
use crate::session_tree::SessionTreeSnapshot;
use crate::statusline_captures::{CaptureScan, SharedCaptureScan, capture_age_source};

/// How long the join waits for more changes before it publishes.
pub const DEFAULT_COALESCE: Duration = Duration::from_millis(60);

/// What reaches the join from the readers.
#[derive(Debug)]
pub enum StateEvent {
    /// The registry added, updated or removed sessions.
    Registry(SessionChange),
    /// A tree's fingerprint moved.
    Tree {
        /// The session the tree belongs to.
        session_id: String,
        /// Which tree for that session: a session that went and came back has a new one,
        /// and a late snapshot from the old one is not this tree's.
        generation: u64,
        /// What it read.
        snapshot: Box<SessionTreeSnapshot>,
    },
    /// The captures, `limits.json` or the Codex store moved. The join reads their shared
    /// state when it publishes, as the TypeScript read `snapshot()`.
    Sources,
    /// End [`NazarState::run`].
    Stop,
}

/// Where one tree sends its snapshots: the join's channel, addressed to one tree.
#[derive(Debug, Clone)]
pub struct TreeSink {
    tx: Sender<StateEvent>,
    session_id: String,
    generation: u64,
}

impl TreeSink {
    /// Hand the join a snapshot. False once the join is gone.
    pub fn send(&self, snapshot: SessionTreeSnapshot) -> bool {
        self.tx
            .send(StateEvent::Tree {
                session_id: self.session_id.clone(),
                generation: self.generation,
                snapshot: Box::new(snapshot),
            })
            .is_ok()
    }

    /// Forward every snapshot a watcher publishes, on a thread of its own that ends when the
    /// watcher is dropped (its sender goes with it) or the join is gone.
    ///
    /// # Errors
    ///
    /// Only when the thread cannot be spawned.
    pub fn forward(self, rx: Receiver<SessionTreeSnapshot>) -> io::Result<JoinHandle<()>> {
        thread::Builder::new()
            .name("nazar-tree-events".into())
            .spawn(move || {
                for snapshot in rx {
                    if !self.send(snapshot) {
                        break;
                    }
                }
            })
    }
}

/// Forward a reader's change channel into the join's as `event`, on a thread of its own that
/// ends when the reader is dropped or the join is gone.
///
/// # Errors
///
/// Only when the thread cannot be spawned.
pub fn forward<T: Send + 'static>(
    name: &str,
    rx: Receiver<T>,
    tx: Sender<StateEvent>,
    event: impl Fn(T) -> StateEvent + Send + 'static,
) -> io::Result<JoinHandle<()>> {
    thread::Builder::new().name(name.to_owned()).spawn(move || {
        for item in rx {
            if tx.send(event(item)).is_err() {
                break;
            }
        }
    })
}

/// The join's hold on one running tree. Dropping it stops the tree.
pub trait TreeLink: Send {
    /// The owning session's process is gone, or back (WP4b signal (c)): a session that
    /// stopped answering will never append another line, so every agent under it is done.
    fn set_session_gone(&self, gone: bool);
}

/// A tree that has been started, with the snapshot of its first pass when it had one.
pub struct StartedTree {
    /// The running tree.
    pub link: Box<dyn TreeLink>,
    /// Its first pass: what `watcher.snapshot()` answered after `await watcher.start()`.
    pub first: Option<SessionTreeSnapshot>,
}

impl std::fmt::Debug for StartedTree {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StartedTree")
            .field("first", &self.first.is_some())
            .finish_non_exhaustive()
    }
}

/// Builds the tree for one session under `<projects>/<slug>`, sending its snapshots to the
/// sink. `None` means "no tree for this session". Tests inject one so no tree ever reads.
pub type CreateTree = Box<dyn FnMut(&Session, &Path, TreeSink) -> Option<StartedTree> + Send>;

/// What the join reads, each shared with the reader that fills it.
#[derive(Clone)]
pub struct StateSources {
    /// The registry's view, replaced after each of its passes.
    pub registry: Arc<Mutex<RegistryView>>,
    /// The status-line captures, or `None` to run without them.
    pub captures: Option<SharedCaptureScan>,
    /// `limits.json`, or `None` to run without it.
    pub limits: Option<SharedLimitsScan>,
    /// The Codex sessions, or `None` (`--no-codex`, and every test that is not about Codex).
    pub codex: Option<SharedCodexSessions>,
    /// The project settings probe that explains a missing capture, or `None`.
    pub status_lines: Option<Arc<ProjectStatusLineProbe>>,
}

impl std::fmt::Debug for StateSources {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StateSources")
            .field("captures", &self.captures.is_some())
            .field("limits", &self.limits.is_some())
            .field("codex", &self.codex.is_some())
            .field("status_lines", &self.status_lines.is_some())
            .finish_non_exhaustive()
    }
}

/// How a join is built.
pub struct NazarStateOptions {
    /// What it reads.
    pub sources: StateSources,
    /// Root of the per-project transcript store (`paths::projects_dir_path`).
    pub projects_dir: PathBuf,
    /// The slug rule the project directory is found with.
    pub platform: Platform,
    /// Builds one session's tree.
    pub create_tree: CreateTree,
    /// The clock every age and `generated_at` come from.
    pub clock: SharedClock,
}

impl std::fmt::Debug for NazarStateOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NazarStateOptions")
            .field("sources", &self.sources)
            .field("projects_dir", &self.projects_dir)
            .field("platform", &self.platform)
            .finish_non_exhaustive()
    }
}

/// A session id Claude Code wrote, as opposed to Nazar's `pid-<pid>` stand-in.
fn has_real_session_id(session: &Session) -> bool {
    !session.id.starts_with("pid-")
}

struct Tracked {
    link: Box<dyn TreeLink>,
    generation: u64,
    snapshot: Option<SessionTreeSnapshot>,
}

fn lock<T>(shared: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Registry plus one tree per session plus the optional sources, joined into one snapshot.
pub struct NazarState {
    sources: StateSources,
    projects_dir: PathBuf,
    platform: Platform,
    create_tree: CreateTree,
    clock: SharedClock,
    trees: HashMap<String, Tracked>,
    next_generation: u64,
    started: bool,
    wants_publish: bool,
    current: StateSnapshot,
    tx: Sender<StateEvent>,
    rx: Receiver<StateEvent>,
}

impl std::fmt::Debug for NazarState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NazarState")
            .field("trees", &self.trees.len())
            .field("started", &self.started)
            .finish_non_exhaustive()
    }
}

impl NazarState {
    /// A join that has published nothing yet: its snapshot is the empty one, stamped now.
    #[must_use]
    pub fn new(options: NazarStateOptions) -> Self {
        let (tx, rx) = mpsc::channel();
        let current = StateSnapshot {
            generated_at: options.clock.now_ms(),
            ..StateSnapshot::default()
        };
        NazarState {
            sources: options.sources,
            projects_dir: options.projects_dir,
            platform: options.platform,
            create_tree: options.create_tree,
            clock: options.clock,
            trees: HashMap::new(),
            next_generation: 0,
            started: false,
            wants_publish: false,
            current,
            tx,
            rx,
        }
    }

    /// The channel the readers' changes go into. [`forward`] a reader's subscription here.
    #[must_use]
    pub fn sender(&self) -> Sender<StateEvent> {
        self.tx.clone()
    }

    /// The state as of the last publish. Cheap; never touches the disk.
    #[must_use]
    pub fn snapshot(&self) -> &StateSnapshot {
        &self.current
    }

    /// `<projects>/<slug>` for a session's working directory.
    #[must_use]
    pub fn project_dir_for(&self, cwd: &str) -> PathBuf {
        self.projects_dir.join(project_slug_for(cwd, self.platform))
    }

    /// How many trees are running.
    #[must_use]
    pub fn tree_count(&self) -> usize {
        self.trees.len()
    }

    /// Whether something changed since the last publish.
    #[must_use]
    pub fn wants_publish(&self) -> bool {
        self.wants_publish
    }

    /// Attach a tree to every session the registry holds, and publish once. The readers'
    /// first passes have already run, so this snapshot is a whole one, as the TypeScript's
    /// was when `start()` resolved.
    pub fn start(&mut self) -> &StateSnapshot {
        self.started = true;
        self.sync_trees();
        self.publish()
    }

    /// Stop every tree. The readers belong to whoever started them.
    pub fn stop(&mut self) {
        self.started = false;
        self.wants_publish = false;
        self.trees.clear();
    }

    /// Handle one event. Returns the sessions it announced as ended, in order.
    pub fn handle(&mut self, event: StateEvent) -> Vec<SessionEnded> {
        match event {
            StateEvent::Registry(change) => self.on_registry_change(&change),
            StateEvent::Tree {
                session_id,
                generation,
                snapshot,
            } => {
                if let Some(tracked) = self.trees.get_mut(&session_id)
                    && tracked.generation == generation
                {
                    tracked.snapshot = Some(*snapshot);
                }
                self.schedule_publish();
                Vec::new()
            }
            StateEvent::Sources => {
                self.schedule_publish();
                Vec::new()
            }
            StateEvent::Stop => Vec::new(),
        }
    }

    /// Handle every event already waiting, without blocking. For tests and for a caller
    /// that steps the join by hand.
    pub fn drain(&mut self) -> Vec<SessionEnded> {
        let mut ended = Vec::new();
        while let Ok(event) = self.rx.try_recv() {
            ended.extend(self.handle(event));
        }
        ended
    }

    /// A registry pass changed something: announce what ended, sync the trees, publish soon.
    pub fn on_registry_change(&mut self, change: &SessionChange) -> Vec<SessionEnded> {
        if !self.started {
            return Vec::new();
        }
        // N-WP16, and before the trees are synced: syncing stops the tree of a session that
        // has gone, so this is the last moment the join can still say anything about it.
        let ended = self.announce_ended(&change.removed);
        self.sync_trees();
        self.schedule_publish();
        ended
    }

    /// N-WP16: say, once, that each of these sessions has ended. Nothing to deduplicate: a
    /// session is in `removed` on the pass that takes it out of the registry's map, and the
    /// map cannot lose it twice.
    fn announce_ended(&self, removed: &[Session]) -> Vec<SessionEnded> {
        if removed.is_empty() {
            return Vec::new();
        }
        let at = self.clock.now_ms();
        removed
            .iter()
            .map(|session| SessionEnded {
                id: session.id.clone(),
                name: session.name.clone(),
                cwd: session.cwd.clone(),
                at,
            })
            .collect()
    }

    fn schedule_publish(&mut self) {
        if self.started {
            self.wants_publish = true;
        }
    }

    /// Add a tree for every new session, drop the ones whose session is gone.
    fn sync_trees(&mut self) {
        let sessions = lock(&self.sources.registry).sessions.clone();
        let mut wanted: HashSet<String> = HashSet::new();

        for session in &sessions {
            let Some(cwd) = session.cwd.as_deref() else {
                continue;
            };
            if !has_real_session_id(session) {
                continue;
            }
            wanted.insert(session.id.clone());
            let gone = session.state == SessionState::Unknown;
            if let Some(existing) = self.trees.get(&session.id) {
                existing.link.set_session_gone(gone);
                continue;
            }

            self.next_generation += 1;
            let generation = self.next_generation;
            let sink = TreeSink {
                tx: self.tx.clone(),
                session_id: session.id.clone(),
                generation,
            };
            let project_dir = self.project_dir_for(cwd);
            let Some(started) = (self.create_tree)(session, &project_dir, sink) else {
                continue;
            };
            started.link.set_session_gone(gone);
            self.trees.insert(
                session.id.clone(),
                Tracked {
                    link: started.link,
                    generation,
                    snapshot: started.first,
                },
            );
        }

        self.trees.retain(|id, _| wanted.contains(id));
    }

    /// The two optional quota sources as of their last pass. Neither ever fails.
    #[must_use]
    pub fn quota_sources(&self) -> (LimitsScan, CaptureScan) {
        let limits = self
            .sources
            .limits
            .as_ref()
            .map(|shared| lock(shared).clone())
            .unwrap_or_default();
        let captures = self
            .sources
            .captures
            .as_ref()
            .map(|shared| lock(shared).clone())
            .unwrap_or_default();
        (limits, captures)
    }

    /// Build the snapshot. It becomes [`NazarState::snapshot`].
    pub fn publish(&mut self) -> &StateSnapshot {
        self.wants_publish = false;
        let now = self.clock.now_ms();
        let captures: Option<CaptureScan> = self
            .sources
            .captures
            .as_ref()
            .map(|shared| lock(shared).clone());
        let registry = lock(&self.sources.registry).clone();

        let mut sessions: Vec<SessionView> = registry
            .sessions
            .iter()
            .map(|session| self.view_of(session, now, captures.as_ref()))
            .collect();
        // N-WP18. A Codex thread arrives complete: no tree, no capture, no forest of its own.
        if let Some(codex) = &self.sources.codex {
            sessions.extend(lock(codex).iter().map(|session| session.to_view()));
        }

        let (limits, capture_scan) = self.quota_sources();
        let quota = select_quota(&limits, &capture_scan);

        // N-WP20. Only when there is nothing to draw, from what the registry already read.
        let empty = sessions.is_empty().then_some(EmptyDiagnosis {
            reason: if registry.sessions_directory_missing {
                EmptyReason::NoConfigDir
            } else if registry.session_files > 0 {
                EmptyReason::StaleSessions
            } else {
                EmptyReason::NoSessions
            },
            agents_ok: registry.command_available,
            session_files: registry.session_files,
            wrapper: capture_scan.configured,
        });

        self.current = StateSnapshot {
            generated_at: now,
            sessions,
            command_available: registry.command_available,
            warnings: registry.warnings,
            quota,
            empty,
        };

        // WP4f, after the views: the answer belongs to the next publish, as the TypeScript's
        // fire-and-forget probe's did, and the probe caches for minutes, so a machine at rest
        // reads nothing.
        self.probe_status_lines(&registry.sessions, now, captures.as_ref());
        &self.current
    }

    fn view_of(&self, session: &Session, now: f64, captures: Option<&CaptureScan>) -> SessionView {
        let tree = self
            .trees
            .get(&session.id)
            .and_then(|tracked| tracked.snapshot.as_ref());
        let mut view = SessionView {
            session: session.clone(),
            roots: tree.map(|tree| tree.roots.clone()).unwrap_or_default(),
            orphans: tree.map(|tree| tree.orphans.clone()).unwrap_or_default(),
            tree_read: tree.is_some(),
            ..SessionView::default()
        };
        if let Some(tree) = tree {
            view.session.agents = tree.agents.clone();
            if tree.model.is_some() {
                view.session.model = tree.model.clone();
            }
            if tree.effort.is_some() {
                view.session.effort = tree.effort.clone();
            }
            if tree.current_tool.is_some() {
                view.session.current_tool = tree.current_tool.clone();
            }
            // N-WP15a. Absent on every session unless the reader was asked for it.
            if tree.task.is_some() {
                view.session.task = tree.task.clone();
            }
            if let Some(tokens) = tree.session_tokens() {
                view.session.tokens = Some(tokens);
            }
            view.tree_tokens = tree.tree_session_tokens();
            view.tool_calls = tree.tool_calls;
            // The transcript's first time stamp beats the file's only when the file had none.
            if view.session.started_at.is_none() && tree.started_at.is_some() {
                view.session.started_at = tree.started_at;
            }
            if let Some(at) = tree.last_write_at {
                view.transcript_at = Some(at);
                view.write_age_ms = Some(crate::js::max_zero(now - at));
            }
        }

        let capture = captures.and_then(|scan| scan.get(&session.id));
        let Some(capture) = capture else {
            // WP4f: a blank with a reason, set only when the wrapper is installed.
            if self.capture_blocked(session, now, captures) {
                view.session.capture_blocked_by = Some(CaptureBlockReason::ProjectStatusLine);
            }
            return view;
        };

        if capture.cost_usd.is_some() {
            view.session.cost_usd = capture.cost_usd;
        }
        if capture.context_window.is_some() {
            view.session.context_window = capture.context_window;
        }
        let captured_at = capture_age_source(capture);
        if captured_at.is_some() {
            view.session.captured_at = captured_at;
        }

        // Effort has two sources that disagree by design: the transcript's is the last
        // *written* turn, flushed with lag; the capture's is what the session is set to now.
        // The newer wins, measured against the transcript's own mtime rather than the wall
        // clock. With no transcript read yet the capture is the only answer.
        if let Some(effort) = &capture.effort {
            let written_at = tree.and_then(|tree| tree.last_write_at);
            let newer = match written_at {
                None => true,
                Some(written_at) => captured_at.unwrap_or(f64::NEG_INFINITY) >= written_at,
            };
            if view.session.effort.is_none() || newer {
                view.session.effort = Some(effort.clone());
            }
        }

        // The model is left to the transcript: it is the model that actually answered.
        view
    }

    /// Old enough, alive, wrapper installed, and no capture: worth asking about.
    fn capture_pending(&self, session: &Session, now: f64, captures: Option<&CaptureScan>) -> bool {
        let Some(captures) = captures else {
            return false;
        };
        if !captures.configured || captures.contains(&session.id) {
            return false;
        }
        if session.state != SessionState::Alive {
            return false;
        }
        session
            .started_at
            .is_some_and(|started_at| now - started_at > CAPTURE_GRACE_MS)
    }

    /// Pending *and* the project displaces the status line.
    fn capture_blocked(&self, session: &Session, now: f64, captures: Option<&CaptureScan>) -> bool {
        let Some(probe) = &self.sources.status_lines else {
            return false;
        };
        self.capture_pending(session, now, captures) && probe.overrides(session.cwd.as_deref())
    }

    /// Read the settings of every project that owes the canvas an explanation.
    fn probe_status_lines(&self, sessions: &[Session], now: f64, captures: Option<&CaptureScan>) {
        let Some(probe) = &self.sources.status_lines else {
            return;
        };
        for session in sessions {
            let Some(cwd) = session.cwd.as_deref() else {
                continue;
            };
            if self.capture_pending(session, now, captures) {
                probe.probe(cwd);
            }
        }
    }

    /// Run the join on this thread until [`StateEvent::Stop`] arrives or every sender is
    /// gone: handle each event as it comes, and publish `coalesce` after the first change
    /// that follows a publish, as `schedulePublish` did with its one pending timer.
    ///
    /// `on_ended` hears each ended session the moment it is decided, before the publish that
    /// no longer holds it; `on_publish` hears each snapshot. The trees are stopped on the
    /// way out.
    pub fn run(
        &mut self,
        coalesce: Duration,
        mut on_publish: impl FnMut(&StateSnapshot),
        mut on_ended: impl FnMut(SessionEnded),
    ) {
        let mut due: Option<Instant> = None;
        loop {
            let event = match due {
                Some(at) => match self
                    .rx
                    .recv_timeout(at.saturating_duration_since(Instant::now()))
                {
                    Ok(event) => Some(event),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                },
                None => match self.rx.recv() {
                    Ok(event) => Some(event),
                    Err(_) => break,
                },
            };
            if let Some(event) = event {
                if matches!(event, StateEvent::Stop) {
                    break;
                }
                for ended in self.handle(event) {
                    on_ended(ended);
                }
                if self.wants_publish && due.is_none() {
                    due = Some(Instant::now() + coalesce);
                }
            }
            if due.is_some_and(|at| Instant::now() >= at) {
                due = None;
                if self.wants_publish {
                    on_publish(self.publish());
                }
            }
        }
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::poll::ManualClock;

    fn state(projects: &str) -> NazarState {
        NazarState::new(NazarStateOptions {
            sources: StateSources {
                registry: Arc::new(Mutex::new(RegistryView::default())),
                captures: None,
                limits: None,
                codex: None,
                status_lines: None,
            },
            projects_dir: PathBuf::from(projects),
            platform: Platform::Windows,
            create_tree: Box::new(|_, _, _| None),
            clock: Arc::new(ManualClock::new(0.0)),
        })
    }

    /// `projectDirFor puts a session under the slug the resolver produces`.
    #[test]
    fn project_dir_for_puts_a_session_under_the_slug_the_resolver_produces() {
        let projects = Path::new("X:").join("projects");
        let state = state(projects.to_str().unwrap());
        let cwd = "C:/proj/nazar";
        let dir = state.project_dir_for(cwd);
        assert_eq!(dir.parent(), Some(projects.as_path()));
        let slug = dir.file_name().unwrap().to_str().unwrap();
        assert_eq!(slug, project_slug_for(cwd, Platform::Windows));
        // Below the 200-character limit both separators become `-` on every platform.
        assert_eq!(slug, "C--proj-nazar");
        assert!(!slug.contains(['\\', '/']));
    }

    #[test]
    fn the_first_snapshot_is_empty_and_stamped_with_the_clock() {
        let state = state("projects");
        assert_eq!(state.snapshot().generated_at, 0.0);
        assert!(state.snapshot().sessions.is_empty());
        assert!(!state.wants_publish());
    }
}
