//! The data engine inside the application, and the canvas's way to it.
//!
//! Until this, the canvas was a page served by a Node child over the loopback address and
//! read its state from an event stream there. Now `nazar_core::engine::Engine` runs in this
//! process — every reader on its own poller, the join on its own thread — and the canvas
//! asks for what it draws through five commands, granted to the canvas's page in the
//! `canvas` webview and to nothing else (`capabilities/canvas.json`):
//!
//! | Command | Was | Answers |
//! |---|---|---|
//! | `state_subscribe { task }` | opening `GET /api/events` | `{"cursor", "state"}`: the whole state now |
//! | `state_next { cursor, task }` | the next frames on that stream | `{"cursor", "ended": […], "state"?}` |
//! | `history_list { limit?, offset?, project? }` | `GET /api/history` | the page |
//! | `history_ids` | `GET /api/history/ids` | every id |
//! | `history_open { sessionId, task }` | `GET /api/history/<id>` | one session |
//!
//! **Delivery is a request the canvas makes, never a push to a webview.** `state_next` waits
//! until something changed (or 20 s passed) and answers *that* request; nothing is evaluated
//! into a page and nothing is emitted as an event. That is the property that matters here:
//! Tauri's `emit_to` still evaluates the payload into every webview that listens for the
//! event name with the default target, and a large `Channel` message is parked in an
//! application-wide queue any page may fetch from (N-WP26s). A command's answer goes to the
//! page that asked. Every answer is also a JSON **string** rather than an object, because
//! Tauri's fallback IPC path hands object answers over 8 KiB to that same queue and string
//! answers straight back to the caller.
//!
//! **The semantics of the old stream are kept.** A subscription starts with the whole state;
//! after that a state is sent only when the engine published a new one, and only the newest
//! (each is whole, so skipping one loses nothing). A `session-ended` is sent once, to the
//! subscriptions that were open when it happened, and never replayed: a page that subscribes
//! later starts past it. The canvas's own task-text choice is applied per request on top of
//! the machine's switch, which decides what the readers read at all.
//!
//! **Errors are words the canvas tells apart**, as it told 404 from 503: `not-found` (an id
//! nobody has, or one that is not an id) and `unavailable` (the engine is starting, being
//! restarted for the task-text switch, or failed).

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use nazar_core::claude_agents::{self, AgentsRunnerOptions, CommandRunner};
use nazar_core::engine::{Engine, EngineOptions, EngineSink};
use nazar_core::history::HistoryListOptions;
use nazar_core::model::{SessionEnded, StateSnapshot};
use nazar_core::paths::PathEnv;
use nazar_core::poll::SystemClock;
use nazar_core::redact::RedactOptions;
use nazar_core::wire::{self, WireOptions};
use tauri::{AppHandle, Manager, Webview};

/// How long `state_next` waits for a change before answering with none.
const NEXT_WAIT: Duration = Duration::from_secs(20);

/// How long `state_subscribe` waits for the engine's first snapshot.
const FIRST_WAIT: Duration = Duration::from_secs(20);

/// Endings kept for subscriptions that have not asked yet. A canvas asks again within a
/// moment of every answer; this is only the bound on a page that stopped asking.
const ENDINGS_KEPT: usize = 256;

/// A session id as the history route accepted it.
const MAX_SESSION_ID: usize = 120;

/// Debug builds only: the program the registry runs instead of `claude`, so the acceptance
/// never starts the real one. A release build never reads it.
pub const AGENTS_COMMAND_VAR: &str = "NAZAR_ACCEPTANCE_AGENTS_COMMAND";

/// Debug builds only: `1` runs the engine poll-only, so the acceptance can measure the
/// latency the watch accelerator buys. A release build never reads it.
pub const NO_WATCH_VAR: &str = "NAZAR_ACCEPTANCE_NO_WATCH";

/// Debug builds only: `1` lets the canvas's task-text choice through without the machine's
/// switch, so the acceptance can show that with the switch off the *readers* hold no task
/// text — rather than the wire merely leaving it out. A release build never reads it.
pub const UNMASK_TASK_VAR: &str = "NAZAR_ACCEPTANCE_UNMASK_TASK";

fn unmasked() -> bool {
    cfg!(debug_assertions) && std::env::var_os(UNMASK_TASK_VAR).is_some_and(|v| v == "1")
}

/// What the canvas reads, shared by the engine's thread and the commands.
#[derive(Default)]
struct Feed {
    /// Moves on every publish and every ending.
    seq: u64,
    /// The newest snapshot, or `None` while no engine has published (start, restart).
    latest: Option<Arc<StateSnapshot>>,
    latest_seq: u64,
    endings: VecDeque<(u64, SessionEnded)>,
    /// What the running engine reads and collapses: the wire options' half the machine owns.
    task_text: bool,
    home: String,
}

/// The engine and its feed. Managed by the application.
#[derive(Default)]
pub struct Data {
    feed: Arc<(Mutex<Feed>, Condvar)>,
    engine: Mutex<Option<Engine>>,
    /// Serialises start, restart and stop, so two switches cannot race two engines.
    lifecycle: Mutex<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The engine's two callbacks, into the feed.
struct Sink(Arc<(Mutex<Feed>, Condvar)>);

impl EngineSink for Sink {
    fn publish(&self, snapshot: &StateSnapshot) {
        let (feed, changed) = &*self.0;
        let mut feed = lock(feed);
        feed.seq += 1;
        feed.latest_seq = feed.seq;
        feed.latest = Some(Arc::new(snapshot.clone()));
        changed.notify_all();
    }

    fn ended(&self, ended: SessionEnded) {
        let (feed, changed) = &*self.0;
        let mut feed = lock(feed);
        feed.seq += 1;
        let seq = feed.seq;
        feed.endings.push_back((seq, ended));
        while feed.endings.len() > ENDINGS_KEPT {
            feed.endings.pop_front();
        }
        changed.notify_all();
    }
}

/// The registry's gate command: `claude agents --json`, or in a debug build the stand-in
/// the acceptance names.
fn agents_runner() -> claude_agents::AgentsRunner {
    if cfg!(debug_assertions)
        && let Some(command) = std::env::var_os(AGENTS_COMMAND_VAR).filter(|v| !v.is_empty())
    {
        return CommandRunner::new(AgentsRunnerOptions {
            command,
            ..AgentsRunnerOptions::default()
        })
        .into_runner();
    }
    claude_agents::default_runner()
}

fn watch() -> Option<Arc<dyn nazar_core::poll::WatchFactory>> {
    if cfg!(debug_assertions) && std::env::var_os(NO_WATCH_VAR).is_some_and(|v| v == "1") {
        return None;
    }
    Some(Arc::new(nazar_core::watch::NotifyWatches::new()))
}

impl Data {
    /// Start an engine reading task text or not. Blocks for the readers' first passes (the
    /// agents gate has a 5 s budget), so it is called off the UI thread.
    pub fn start(&self, task_text: bool) -> Result<(), String> {
        let _serial = lock(&self.lifecycle);
        self.start_locked(task_text)
    }

    fn start_locked(&self, task_text: bool) -> Result<(), String> {
        let env = PathEnv::from_process()
            .ok_or_else(|| "this machine has no home directory to read from".to_owned())?;
        {
            let mut feed = lock(&self.feed.0);
            feed.task_text = task_text;
            feed.home = env.home.to_string_lossy().into_owned();
        }
        let mut options = EngineOptions::new(env, Arc::new(SystemClock));
        options.task_text = task_text;
        options.agents = Some(agents_runner());
        options.watch = watch();
        let engine = Engine::start(options, Sink(Arc::clone(&self.feed)))
            .map_err(|error| format!("the data engine could not start: {error}"))?;
        *lock(&self.engine) = Some(engine);
        Ok(())
    }

    /// Stop the engine and forget everything it published: after a task-text switch nothing
    /// the old readers read may reach a page, so the old snapshot goes with them.
    pub fn stop(&self) {
        let _serial = lock(&self.lifecycle);
        self.stop_locked();
    }

    fn stop_locked(&self) {
        let engine = lock(&self.engine).take();
        {
            let (feed, changed) = &*self.feed;
            let mut feed = lock(feed);
            feed.latest = None;
            feed.endings.clear();
            feed.seq += 1;
            changed.notify_all();
        }
        if let Some(engine) = engine {
            engine.stop();
        }
    }

    /// The task-text switch moved: a new engine whose readers read, or do not read, the text.
    pub fn restart(&self, task_text: bool) -> Result<(), String> {
        let _serial = lock(&self.lifecycle);
        self.stop_locked();
        self.start_locked(task_text)
    }

    /// The wire options for one request: the canvas's choice under the machine's switch.
    fn options(feed: &Feed, task: bool) -> WireOptions {
        WireOptions {
            task: task && (feed.task_text || unmasked()),
            redact: RedactOptions {
                home: Some(feed.home.clone()),
                ..RedactOptions::default()
            },
        }
    }

    fn subscribe(&self, task: bool) -> Result<String, String> {
        let (feed, changed) = &*self.feed;
        let deadline = Instant::now() + FIRST_WAIT;
        let mut feed = lock(feed);
        while feed.latest.is_none() {
            let left = deadline
                .checked_duration_since(Instant::now())
                .ok_or_else(|| "unavailable".to_owned())?;
            feed = changed
                .wait_timeout(feed, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        let snapshot = feed.latest.clone().expect("checked above");
        let options = Self::options(&feed, task);
        let cursor = feed.seq;
        drop(feed);
        Ok(format!(
            r#"{{"cursor":{cursor},"state":{}}}"#,
            wire::to_json(&wire::to_wire_state(&snapshot, &options))
        ))
    }

    fn next(&self, cursor: u64, task: bool) -> String {
        let (feed, changed) = &*self.feed;
        let deadline = Instant::now() + NEXT_WAIT;
        let mut feed = lock(feed);
        while feed.seq <= cursor {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            feed = changed
                .wait_timeout(feed, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        let options = Self::options(&feed, task);
        let ended: Vec<String> = feed
            .endings
            .iter()
            .filter(|(seq, _)| *seq > cursor)
            .map(|(_, ended)| wire::to_json(&wire::to_wire_session_ended(ended, &options)))
            .collect();
        let state = feed.latest.clone().filter(|_| feed.latest_seq > cursor);
        let now = feed.seq;
        drop(feed);
        let state = state
            .map(|snapshot| {
                format!(
                    r#","state":{}"#,
                    wire::to_json(&wire::to_wire_state(&snapshot, &options))
                )
            })
            .unwrap_or_default();
        format!(r#"{{"cursor":{now},"ended":[{}]{state}}}"#, ended.join(","))
    }

    /// Run `call` against the history scanner of the running engine.
    fn history<T>(
        &self,
        call: impl FnOnce(&mut nazar_core::history::HistoryScanner, &WireOptions) -> T,
        task: bool,
    ) -> Result<T, String> {
        let scanner = lock(&self.engine)
            .as_ref()
            .map(Engine::history)
            .ok_or_else(|| "unavailable".to_owned())?;
        let options = Self::options(&lock(&self.feed.0), task);
        let mut scanner = scanner.lock().map_err(|_| "unavailable".to_owned())?;
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            call(&mut scanner, &options)
        }))
        .map_err(|_| "unavailable".to_owned())
    }
}

/// A history route's session id: what `SESSION_ID_PATTERN` accepted.
fn is_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_SESSION_ID
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn data(app: &AppHandle) -> Result<tauri::State<'_, Data>, String> {
    app.try_state::<Data>()
        .ok_or_else(|| "unavailable".to_owned())
}

/// Run a blocking call on the runtime's blocking pool, so a wait never holds a worker.
async fn blocking<T: Send + 'static>(
    app: AppHandle,
    call: impl FnOnce(&Data) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let data = data(&app)?;
        call(&data)
    })
    .await
    .map_err(|_| "unavailable".to_owned())?
}

/// The whole state now, and the cursor the next call continues from.
#[tauri::command]
pub async fn state_subscribe(
    app: AppHandle,
    webview: Webview,
    task: bool,
) -> Result<String, String> {
    crate::webviews::from_canvas_page(&webview)?;
    blocking(app, move |data| data.subscribe(task)).await
}

/// What happened after `cursor`: the endings, then the newest state if there is one. Waits
/// up to 20 s for something to happen.
#[tauri::command]
pub async fn state_next(
    app: AppHandle,
    webview: Webview,
    cursor: u64,
    task: bool,
) -> Result<String, String> {
    crate::webviews::from_canvas_page(&webview)?;
    blocking(app, move |data| Ok(data.next(cursor, task))).await
}

/// One page of past sessions, newest first.
#[tauri::command]
pub async fn history_list(
    app: AppHandle,
    webview: Webview,
    limit: Option<u64>,
    offset: Option<u64>,
    project: Option<String>,
) -> Result<String, String> {
    crate::webviews::from_canvas_page(&webview)?;
    blocking(app, move |data| {
        data.history(
            |scanner, options| {
                let page = scanner.list(&HistoryListOptions {
                    limit: Some(limit.unwrap_or(nazar_core::history::DEFAULT_PAGE_SIZE)),
                    offset,
                    project: project.filter(|project| !project.is_empty()),
                });
                wire::to_json(&wire::to_wire_history_page(&page, options))
            },
            false,
        )
    })
    .await
}

/// Every session id in the transcript store, unpaged.
#[tauri::command]
pub async fn history_ids(app: AppHandle, webview: Webview) -> Result<String, String> {
    crate::webviews::from_canvas_page(&webview)?;
    blocking(app, move |data| {
        data.history(
            |scanner, _| wire::to_json(&wire::to_wire_history_ids(&scanner.ids())),
            false,
        )
    })
    .await
}

/// One past session, frozen.
#[tauri::command]
pub async fn history_open(
    app: AppHandle,
    webview: Webview,
    session_id: String,
    task: bool,
) -> Result<String, String> {
    crate::webviews::from_canvas_page(&webview)?;
    if !is_session_id(&session_id) {
        return Err("not-found".into());
    }
    blocking(app, move |data| {
        data.history(
            |scanner, options| {
                scanner
                    .open(&session_id)
                    .map(|history| wire::to_json(&wire::to_wire_history(&history, options)))
            },
            task,
        )?
        .ok_or_else(|| "not-found".to_owned())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ended(id: &str) -> SessionEnded {
        SessionEnded {
            id: id.to_owned(),
            at: 1.0,
            ..SessionEnded::default()
        }
    }

    fn data_with(snapshot: StateSnapshot) -> Data {
        let data = Data::default();
        Sink(Arc::clone(&data.feed)).publish(&snapshot);
        data
    }

    #[test]
    fn a_subscription_starts_whole_and_hears_an_ending_once_and_only_after_it() {
        let data = data_with(StateSnapshot::default());
        let first = data.subscribe(false).unwrap();
        assert!(first.starts_with(r#"{"cursor":1,"state":{"generatedAt":0,"sessions":[]"#));

        let sink = Sink(Arc::clone(&data.feed));
        sink.ended(ended("sess-a"));
        let next = data.next(1, false);
        assert_eq!(
            next, r#"{"cursor":2,"ended":[{"type":"session-ended","id":"sess-a","at":1}]}"#,
            "an ending, and no state: none was published"
        );
        // Asked again from where it left off: nothing is replayed.
        let quiet = std::thread::spawn({
            let feed = Arc::clone(&data.feed);
            move || {
                std::thread::sleep(Duration::from_millis(50));
                Sink(feed).publish(&StateSnapshot {
                    generated_at: 5.0,
                    ..StateSnapshot::default()
                });
            }
        });
        let after = data.next(2, false);
        quiet.join().unwrap();
        assert!(after.starts_with(r#"{"cursor":3,"ended":[],"state":{"generatedAt":5"#));

        // A page that subscribes now starts past the ending.
        let late = data.subscribe(false).unwrap();
        assert!(late.starts_with(r#"{"cursor":3,"#));
    }

    #[test]
    fn the_canvas_cannot_ask_for_task_text_the_machine_switched_off() {
        let data = data_with(StateSnapshot::default());
        lock(&data.feed.0).task_text = false;
        assert!(!Data::options(&lock(&data.feed.0), true).task);
        lock(&data.feed.0).task_text = true;
        assert!(Data::options(&lock(&data.feed.0), true).task);
        assert!(!Data::options(&lock(&data.feed.0), false).task);
    }

    #[test]
    fn a_stopped_engine_leaves_nothing_it_read_on_the_feed() {
        let data = data_with(StateSnapshot::default());
        Sink(Arc::clone(&data.feed)).ended(ended("sess-b"));
        data.stop();
        let feed = lock(&data.feed.0);
        assert!(feed.latest.is_none());
        assert!(feed.endings.is_empty());
    }

    #[test]
    fn a_history_id_is_what_the_route_accepted() {
        for good in ["00000000-0000-4000-8000-000000000001", "a.b_c-d", "x"] {
            assert!(is_session_id(good), "{good}");
        }
        let long = "a".repeat(121);
        for bad in ["", "../x", "a/b", "a b", "ä", long.as_str()] {
            assert!(!is_session_id(bad), "{bad}");
        }
    }
}
