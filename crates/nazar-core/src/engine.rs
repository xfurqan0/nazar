//! The engine: every reader on its own poller, the join over them on a thread of its own, and
//! the history scanner beside them. What `nazar` (the Node server) started in `cli.ts`, as one
//! value the desktop shell owns.
//!
//! ```text
//!   Engine::start
//!     ├─ registry          start pass (a gate) here, then a poller: 2 s floor, 25 s gate
//!     ├─ captures, limits  start pass here, then a poller each: 2 s floor
//!     ├─ Codex             likewise, unless switched off
//!     ├─ join              first snapshot here, then `NazarState::run` on its own thread
//!     │    └─ one tree per session, built by the join: first pass, then a poller
//!     └─ history scanner   on demand, behind a mutex
//! ```
//!
//! **Start is synchronous**, as `await state.start()` was: every reader's first pass and every
//! tree's first pass run before [`Engine::start`] returns, so the first snapshot a canvas sees
//! is a whole one. It can take seconds — the gate runs `claude agents --json` with a 5 s
//! budget — so the shell calls it off its UI thread.
//!
//! **Task text is a property of the engine, not of a request.** With it off, no reader is
//! asked for the human turn's text, so it is never in this process; switching it means
//! stopping this engine and starting another, which drops every reader, every tree, every
//! cache and the history scanner's parsed sessions with it. A per-canvas choice to *show* it
//! is applied on the way out (`wire::WireOptions::task`) and can only narrow what is here.
//!
//! **Nothing here writes.** The engine reads `~/.claude`, `~/.codex` and `~/.nazar` through
//! the readers, and starts one process: the registry's agents command, which the caller
//! passes in.

use std::io;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::claude_agents::AgentsRunner;
use crate::codex_rollout::{CodexSessions, CodexSessionsOptions};
use crate::history::{HistoryScanner, HistoryScannerOptions};
use crate::limits_file::LimitsWatcher;
use crate::model::{SessionEnded, SessionState, StateSnapshot};
use crate::paths::{self, PathEnv};
use crate::poll::{Cause, Pass, PollOptions, Poller, Refresh, SharedClock, WatchFactory};
use crate::project_settings::ProjectStatusLineProbe;
use crate::project_slug::Platform;
use crate::session_registry::{SessionRegistry, SessionRegistryOptions};
use crate::session_tree::{SessionTreeHandle, SessionTreeOptions, SessionTreeWatcher};
use crate::state::{
    CreateTree, DEFAULT_COALESCE, NazarState, NazarStateOptions, StartedTree, StateEvent,
    StateSources, TreeLink, forward,
};
use crate::statusline_captures::StatuslineCaptures;

/// What the engine tells its owner. Called from the join's thread.
pub trait EngineSink: Send + 'static {
    /// A snapshot was published: the first one from inside [`Engine::start`], then one per
    /// coalesced change.
    fn publish(&self, snapshot: &StateSnapshot);
    /// A session ended. Once per session, before the publish that no longer holds it.
    fn ended(&self, ended: SessionEnded);
}

/// How an engine is built.
pub struct EngineOptions {
    /// Where the stores are.
    pub env: PathEnv,
    /// Read the human turn's text. Off unless the owner of the machine said otherwise.
    pub task_text: bool,
    /// Read the Codex store.
    pub codex: bool,
    /// The registry's gate command (`claude_agents::default_runner()` in the shell), or
    /// `None` to run from the session files alone.
    pub agents: Option<AgentsRunner>,
    /// The watch accelerator, or `None` for poll-only.
    pub watch: Option<Arc<dyn WatchFactory>>,
    /// The clock.
    pub clock: SharedClock,
    /// The join's coalescing window.
    pub coalesce: Duration,
}

impl EngineOptions {
    /// The shipped timings over `env`, task text off, Codex on, no agents command, no watch.
    #[must_use]
    pub fn new(env: PathEnv, clock: SharedClock) -> Self {
        EngineOptions {
            env,
            task_text: false,
            codex: true,
            agents: None,
            watch: None,
            clock,
            coalesce: DEFAULT_COALESCE,
        }
    }
}

impl std::fmt::Debug for EngineOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EngineOptions")
            .field("task_text", &self.task_text)
            .field("codex", &self.codex)
            .field("agents", &self.agents.is_some())
            .field("watch", &self.watch.is_some())
            .field("coalesce", &self.coalesce)
            .finish_non_exhaustive()
    }
}

/// A poller of any reader, held until the engine stops.
trait Running: Send {}
impl<R: Refresh> Running for Poller<R> {}

/// One session's tree: its poller and the handle the join tells "the session is gone".
struct TreeRun {
    handle: Arc<SessionTreeHandle>,
    poller: Poller<SessionTreeWatcher>,
}

impl TreeLink for TreeRun {
    fn set_session_gone(&self, gone: bool) {
        if self.handle.set_session_gone(gone) {
            self.poller.kick();
        }
    }
}

/// Run `reader`'s start pass here, then hand it to a poller that keeps it current.
fn resume<R: Refresh>(
    name: &str,
    mut reader: R,
    clock: &SharedClock,
    mut options: PollOptions,
    watch: Option<&Arc<dyn WatchFactory>>,
) -> io::Result<Poller<R>> {
    let mut first = Pass::new(Cause::Start, clock.now_ms());
    reader.refresh(&mut first);
    options.watch = watch.cloned();
    Poller::resume(name, reader, clock.clone(), options, &first)
}

/// The trees the engine builds: a watcher per session, its first pass on the join's thread,
/// then a poller of its own.
fn trees(task_text: bool, watch: Option<Arc<dyn WatchFactory>>, clock: SharedClock) -> CreateTree {
    Box::new(move |session, project_dir, sink| {
        let mut watcher = SessionTreeWatcher::new(SessionTreeOptions {
            task_text,
            ..SessionTreeOptions::new(&session.id, project_dir)
        });
        let rx = watcher.subscribe();
        if session.state == SessionState::Unknown {
            watcher.set_session_gone(true, clock.now_ms());
        }
        let handle = watcher.handle();
        let options = watcher.poll_options();
        let poller = resume("nazar-tree", watcher, &clock, options, watch.as_ref()).ok()?;
        let first = handle.snapshot();
        // A thread per tree carries its snapshots to the join; it ends with the poller.
        sink.forward(rx).ok()?;
        Some(StartedTree {
            link: Box::new(TreeRun { handle, poller }),
            first,
        })
    })
}

/// The running engine. Dropping it stops everything, as [`Engine::stop`] does.
pub struct Engine {
    stop: Sender<StateEvent>,
    join: Option<JoinHandle<()>>,
    readers: Vec<Box<dyn Running>>,
    history: Arc<Mutex<HistoryScanner>>,
    task_text: bool,
    home: String,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("task_text", &self.task_text)
            .field("readers", &self.readers.len())
            .finish_non_exhaustive()
    }
}

impl Engine {
    /// Start every reader, publish the first snapshot to `sink`, and keep publishing.
    ///
    /// # Errors
    ///
    /// Only when a thread cannot be spawned.
    pub fn start(options: EngineOptions, sink: impl EngineSink) -> io::Result<Engine> {
        let EngineOptions {
            env,
            task_text,
            codex,
            agents,
            watch,
            clock,
            coalesce,
        } = options;
        let watch = watch.as_ref();
        let mut readers: Vec<Box<dyn Running>> = Vec::new();

        let mut registry = SessionRegistry::new(SessionRegistryOptions::new(
            paths::sessions_dir_path(&env),
            agents,
        ));
        let registry_changes = registry.subscribe();
        let registry_view = registry.view();
        let options = registry.poll_options();
        readers.push(Box::new(resume(
            "nazar-registry",
            registry,
            &clock,
            options,
            watch,
        )?));

        let mut captures = StatuslineCaptures::new(paths::statusline_captures_dir(&env));
        let capture_changes = captures.subscribe();
        let captures_shared = captures.shared();
        readers.push(Box::new(resume(
            "nazar-captures",
            captures,
            &clock,
            PollOptions::default(),
            watch,
        )?));

        let mut limits = LimitsWatcher::new(paths::nazar_limits_path(&env));
        let limit_changes = limits.subscribe();
        let limits_shared = limits.shared();
        readers.push(Box::new(resume(
            "nazar-limits",
            limits,
            &clock,
            PollOptions::default(),
            watch,
        )?));

        let mut codex_parts = None;
        if codex {
            let mut reader = CodexSessions::new(CodexSessionsOptions {
                task_text,
                ..CodexSessionsOptions::from_env(&env)
            });
            let changes = reader.subscribe();
            let shared = reader.shared();
            readers.push(Box::new(resume(
                "nazar-codex",
                reader,
                &clock,
                PollOptions::default(),
                watch,
            )?));
            codex_parts = Some((changes, shared));
        }

        let mut state = NazarState::new(NazarStateOptions {
            sources: StateSources {
                registry: registry_view,
                captures: Some(captures_shared),
                limits: Some(limits_shared),
                codex: codex_parts.as_ref().map(|(_, shared)| Arc::clone(shared)),
                status_lines: Some(Arc::new(ProjectStatusLineProbe::default())),
            },
            projects_dir: paths::projects_dir_path(&env),
            platform: Platform::current(),
            create_tree: trees(task_text, watch.cloned(), clock.clone()),
            clock: clock.clone(),
        });
        let tx = state.sender();
        forward(
            "nazar-registry-events",
            registry_changes,
            tx.clone(),
            StateEvent::Registry,
        )?;
        forward("nazar-capture-events", capture_changes, tx.clone(), |_| {
            StateEvent::Sources
        })?;
        forward("nazar-limits-events", limit_changes, tx.clone(), |_| {
            StateEvent::Sources
        })?;
        if let Some((changes, _)) = codex_parts {
            forward("nazar-codex-events", changes, tx.clone(), |_| {
                StateEvent::Sources
            })?;
        }

        sink.publish(state.start());
        let join = thread::Builder::new()
            .name("nazar-join".into())
            .spawn(move || {
                state.run(
                    coalesce,
                    |snapshot| sink.publish(snapshot),
                    |ended| sink.ended(ended),
                );
            })?;

        let home = env.home.to_string_lossy().into_owned();
        let history = HistoryScanner::new(HistoryScannerOptions {
            task_text,
            ..HistoryScannerOptions::new(paths::projects_dir_path(&env), home.clone(), clock)
        });

        Ok(Engine {
            stop: tx,
            join: Some(join),
            readers,
            history: Arc::new(Mutex::new(history)),
            task_text,
            home,
        })
    }

    /// The history scanner. Hold the lock only for one call: it is the whole store's index.
    #[must_use]
    pub fn history(&self) -> Arc<Mutex<HistoryScanner>> {
        Arc::clone(&self.history)
    }

    /// Whether this engine's readers were built to read task text.
    #[must_use]
    pub fn task_text(&self) -> bool {
        self.task_text
    }

    /// The home directory every path on the wire is collapsed against.
    #[must_use]
    pub fn home(&self) -> &str {
        &self.home
    }

    /// Stop the join (and with it every tree), then every reader. Returns when all their
    /// threads have ended; a pass in progress finishes first.
    pub fn stop(mut self) {
        self.shut_down();
    }

    fn shut_down(&mut self) {
        let _ = self.stop.send(StateEvent::Stop);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        self.readers.clear();
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.shut_down();
    }
}
