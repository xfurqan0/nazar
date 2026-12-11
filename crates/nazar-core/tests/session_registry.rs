//! `packages/core/test/session-registry.test.ts`, test for test under the same names.
//!
//! Every test injects a temporary directory in place of `~/.claude/sessions`. The real one is
//! never listed or watched here, the agents command is always injected (or absent), and the
//! only process a test ends is a child it spawned itself.
//!
//! The TypeScript ran the registry on real timers and waited for events. Here the pipeline
//! tests run it under `poll::Driver`, which steps time by hand, so "the change lands on the
//! next poll" is asserted exactly rather than inside a budget; the tests about the bound and
//! about the watch run a real `poll::Poller` thread with a budget, as the originals did.

mod support;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nazar_core::claude_agents::{AgentsEntry, AgentsRunResult, AgentsRunner};
use nazar_core::liveness::is_pid_alive;
use nazar_core::model::{Provider, SessionSource, SessionState, SessionStatus};
use nazar_core::poll::{
    Driver, ManualClock, Poller, SystemClock, WatchCallback, WatchEvent, WatchFactory, WatchHandle,
};
use nazar_core::session_registry::{SessionChange, SessionRegistry, SessionRegistryOptions};
use support::TempDir;

/// The bound the registry promises: one poll interval plus one pass, with a whole further
/// interval of margin for a loaded CI runner.
const BOUND: Duration = Duration::from_secs(4);
const FAST_POLL: Duration = Duration::from_millis(30);
const LONG: Duration = Duration::from_secs(60);
const EPOCH: f64 = 1_788_800_000_000.0;

/// A session file with the shape Claude Code writes, minus the ignored keys.
fn session_file(pid: u32, session_id: Option<&str>, status: &str, updated_at: f64) -> String {
    let id = session_id
        .map(str::to_owned)
        .unwrap_or_else(|| format!("00000000-0000-4000-8000-00000000000{}", pid % 10));
    serde_json::json!({
        "pid": pid,
        "sessionId": id,
        "cwd": "C:/proj/example",
        "startedAt": 1_788_697_701_170_u64,
        "version": "2.1.263",
        "kind": "interactive",
        "entrypoint": "cli",
        "name": "session-a",
        "status": status,
        "updatedAt": updated_at,
        "statusUpdatedAt": updated_at,
    })
    .to_string()
}

fn plain(pid: u32) -> String {
    session_file(pid, None, "busy", 1_788_751_348_625.0)
}

fn options(dir: &Path, run_agents: Option<AgentsRunner>) -> SessionRegistryOptions {
    SessionRegistryOptions {
        is_alive: Box::new(|_| true),
        watch: false,
        poll_interval: LONG,
        gate_interval: LONG,
        ..SessionRegistryOptions::new(dir, run_agents)
    }
}

fn runner_for(entries: Vec<AgentsEntry>) -> AgentsRunner {
    Box::new(move || AgentsRunResult {
        ok: true,
        entries: entries.clone(),
        duration_ms: 1.0,
        error: None,
    })
}

fn driver(registry: SessionRegistry) -> Driver<SessionRegistry> {
    let options = registry.poll_options();
    Driver::start(registry, Arc::new(ManualClock::new(EPOCH)), &options)
}

fn next(rx: &Receiver<SessionChange>) -> SessionChange {
    rx.recv_timeout(BOUND)
        .expect("a change event inside the bound")
}

/// A watch factory a test drives by hand.
#[derive(Default)]
struct FakeWatches {
    targets: Mutex<Vec<PathBuf>>,
    callbacks: Mutex<Vec<WatchCallback>>,
    released: Arc<AtomicUsize>,
    calls: AtomicUsize,
}

struct FakeHandle(Arc<AtomicUsize>);

impl Drop for FakeHandle {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

impl WatchFactory for FakeWatches {
    fn watch(
        &self,
        target: &Path,
        on_event: WatchCallback,
    ) -> std::io::Result<Box<dyn WatchHandle>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.targets.lock().unwrap().push(target.to_path_buf());
        self.callbacks.lock().unwrap().push(on_event);
        Ok(Box::new(FakeHandle(Arc::clone(&self.released))))
    }
}

fn poller(
    registry: SessionRegistry,
    poll: Duration,
    watch: Option<Arc<FakeWatches>>,
) -> Poller<SessionRegistry> {
    let mut schedule = registry.poll_options();
    schedule.timers[0] = poll;
    schedule.watch = watch.map(|factory| factory as Arc<dyn WatchFactory>);
    Poller::start("registry-test", registry, Arc::new(SystemClock), schedule).unwrap()
}

#[test]
fn adding_changing_and_removing_a_session_file_each_reach_the_canvas() {
    let dir = TempDir::new("registry");
    let mut registry = SessionRegistry::new(SessionRegistryOptions {
        poll_interval: FAST_POLL,
        ..options(dir.path(), None)
    });
    let rx = registry.subscribe();
    let mut driver = driver(registry);
    assert!(driver.reader().snapshot().is_empty());

    let file = dir.join("1001.json");
    std::fs::write(&file, plain(1001)).unwrap();
    driver.advance(FAST_POLL);
    let added = rx.try_recv().expect("an added change");
    assert_eq!(added.added.len(), 1);
    let session = &added.added[0];
    assert_eq!(session.pid, 1001);
    assert_eq!(session.id, "00000000-0000-4000-8000-000000000001");
    assert_eq!(session.status, SessionStatus::Busy);
    assert_eq!(session.state, SessionState::Alive);
    assert_eq!(session.source, SessionSource::Files);
    assert_eq!(session.provider, Provider::Claude);
    assert!(session.agents.is_empty());

    std::fs::write(
        &file,
        session_file(1001, None, "waiting", 1_788_751_349_000.0),
    )
    .unwrap();
    driver.advance(FAST_POLL);
    let updated = rx.try_recv().expect("an updated change");
    assert_eq!(updated.updated.len(), 1);
    assert_eq!(updated.updated[0].status, SessionStatus::Waiting);
    // The session file says a session is waiting but never says what for.
    assert_eq!(updated.updated[0].waiting_for, None);
    assert_eq!(updated.updated[0].last_write_at, Some(1_788_751_349_000.0));

    std::fs::remove_file(&file).unwrap();
    driver.advance(FAST_POLL);
    let removed = rx.try_recv().expect("a removed change");
    assert_eq!(removed.removed.len(), 1);
    assert_eq!(removed.removed[0].pid, 1001);
    assert!(driver.reader().snapshot().is_empty());

    // An idle poll publishes nothing.
    driver.advance(FAST_POLL * 3);
    assert!(rx.try_recv().is_err());
}

/// The bound, on a real thread with the shipped poll interval. This build ships poll-only
/// (`poll` module), so the bound is met with no watch at all, which is the case the
/// TypeScript test was written to survive.
#[test]
fn a_real_session_file_write_lands_inside_the_cross_platform_bound() {
    let dir = TempDir::new("registry");
    let mut registry = SessionRegistry::new(SessionRegistryOptions {
        watch: true,
        ..SessionRegistryOptions {
            is_alive: Box::new(|_| true),
            gate_interval: LONG,
            ..SessionRegistryOptions::new(dir.path(), None)
        }
    });
    let schedule = registry.poll_options();
    assert_eq!(
        schedule.timers[0],
        Duration::from_secs(2),
        "the bound below is made of the shipped default"
    );
    assert_eq!(schedule.debounce, Duration::from_millis(100));
    assert!(
        schedule.watch.is_none(),
        "poll-only unless the shell adds a watch"
    );
    let rx = registry.subscribe();
    let poller =
        Poller::start("registry-bound", registry, Arc::new(SystemClock), schedule).unwrap();

    std::fs::write(dir.join("1002.json"), plain(1002)).unwrap();
    assert_eq!(next(&rx).added[0].pid, 1002);
    drop(poller);
}

#[test]
fn a_watch_that_never_delivers_still_lands_the_change_on_the_poll() {
    let dir = TempDir::new("registry");
    let mut registry = SessionRegistry::new(SessionRegistryOptions {
        watch: true,
        ..options(dir.path(), None)
    });
    let rx = registry.subscribe();
    let factory = Arc::new(FakeWatches::default());
    let poller = poller(
        registry,
        Duration::from_millis(200),
        Some(Arc::clone(&factory)),
    );

    std::fs::write(dir.join("1003.json"), plain(1003)).unwrap();
    assert_eq!(next(&rx).added[0].pid, 1003);
    // The poller takes the watch right after the pass that asked for it.
    let started = std::time::Instant::now();
    while factory.calls.load(Ordering::SeqCst) == 0 {
        assert!(
            started.elapsed() < BOUND,
            "the watch is held; it is just mute"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(poller);
}

#[test]
fn fs_watch_is_taken_on_the_sessions_directory_and_its_event_drives_a_pass() {
    let dir = TempDir::new("registry");
    let mut registry = SessionRegistry::new(SessionRegistryOptions {
        watch: true,
        debounce: Duration::from_millis(20),
        // Long enough that only the watch can deliver the change below.
        ..options(dir.path(), None)
    });
    let rx = registry.subscribe();
    let mut driver = driver(registry);
    assert_eq!(
        driver.watched(),
        [dir.path().to_path_buf()],
        "the sessions directory, once"
    );

    std::fs::write(dir.join("1004.json"), plain(1004)).unwrap();
    driver.watch_event();
    assert!(driver.advance(Duration::from_millis(19)).is_empty());
    driver.advance(Duration::from_millis(1));
    assert_eq!(rx.try_recv().expect("a change").added[0].pid, 1004);
}

#[test]
fn a_watch_that_errors_is_closed_and_dropped_and_the_poll_carries_on_alone() {
    let dir = TempDir::new("registry");
    let mut registry = SessionRegistry::new(SessionRegistryOptions {
        watch: true,
        ..options(dir.path(), None)
    });
    let rx = registry.subscribe();
    let factory = Arc::new(FakeWatches::default());
    let poller = poller(registry, FAST_POLL, Some(Arc::clone(&factory)));

    // Wait for the first watch, then fail it.
    let started = std::time::Instant::now();
    while factory.callbacks.lock().unwrap().is_empty() {
        assert!(started.elapsed() < BOUND, "a watch is taken");
        std::thread::sleep(Duration::from_millis(5));
    }
    let callback = factory.callbacks.lock().unwrap()[0].clone();
    callback(WatchEvent::Failed);
    while factory.released.load(Ordering::SeqCst) == 0 {
        assert!(
            started.elapsed() < BOUND,
            "the dead handle is released, not leaked"
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    std::fs::write(dir.join("1005.json"), plain(1005)).unwrap();
    assert_eq!(
        next(&rx).added[0].pid,
        1005,
        "the poll was already running; nothing had to take over"
    );
    drop(poller);
}

#[test]
fn a_registry_told_not_to_watch_never_calls_the_factory() {
    let dir = TempDir::new("registry");
    let mut registry = SessionRegistry::new(options(dir.path(), None));
    let rx = registry.subscribe();
    let factory = Arc::new(FakeWatches::default());
    let poller = poller(registry, FAST_POLL, Some(Arc::clone(&factory)));

    std::fs::write(dir.join("1006.json"), plain(1006)).unwrap();
    assert_eq!(next(&rx).added[0].pid, 1006);
    assert_eq!(factory.calls.load(Ordering::SeqCst), 0);
    drop(poller);
}

#[test]
fn the_command_adds_what_the_files_cannot_and_marks_where_a_session_came_from() {
    let dir = TempDir::new("registry");
    std::fs::write(
        dir.join("1001.json"),
        session_file(1001, None, "waiting", 1.0),
    )
    .unwrap();
    std::fs::write(dir.join("1003.json"), session_file(1003, None, "idle", 1.0)).unwrap();
    let entry =
        |pid: u32, cwd: &str, name: &str, status, waiting: Option<&str>, id: &str, started| {
            AgentsEntry {
                pid,
                cwd: Some(cwd.into()),
                kind: Some("interactive".into()),
                name: Some(name.into()),
                status,
                waiting_for: waiting.map(str::to_owned),
                session_id: Some(id.into()),
                started_at: Some(started),
            }
        };
    let registry = SessionRegistry::new(options(
        dir.path(),
        Some(runner_for(vec![
            entry(
                1001,
                "C:/proj/example",
                "session-a",
                SessionStatus::Waiting,
                Some("permission prompt"),
                "00000000-0000-4000-8000-000000000001",
                1_788_697_701_170.0,
            ),
            entry(
                2002,
                "C:/proj/other",
                "session-z",
                SessionStatus::Busy,
                None,
                "00000000-0000-4000-8000-000000000009",
                1_788_697_701_171.0,
            ),
        ])),
    ));
    let driver = driver(registry);
    let registry = driver.reader();
    let sessions = registry.snapshot();
    let by_pid = |pid: u32| sessions.iter().find(|s| s.pid == pid).unwrap();

    assert!(registry.command_available());
    assert_eq!(sessions.len(), 3);
    assert_eq!(by_pid(1001).source, SessionSource::FilesAndCommand);
    assert_eq!(
        by_pid(1001).waiting_for.as_deref(),
        Some("permission prompt")
    );
    assert_eq!(by_pid(1003).source, SessionSource::Files);
    assert_eq!(by_pid(1003).waiting_for, None);
    assert_eq!(by_pid(2002).source, SessionSource::Command);
    assert_eq!(by_pid(2002).cwd.as_deref(), Some("C:/proj/other"));
}

#[test]
fn a_failing_command_leaves_the_registry_running_from_the_files_alone() {
    let dir = TempDir::new("registry");
    std::fs::write(dir.join("1001.json"), plain(1001)).unwrap();
    let registry = SessionRegistry::new(options(
        dir.path(),
        Some(Box::new(|| AgentsRunResult {
            ok: false,
            entries: Vec::new(),
            duration_ms: 3.0,
            error: Some("ENOENT".into()),
        })),
    ));
    let driver = driver(registry);
    let registry = driver.reader();
    assert!(!registry.command_available());
    assert_eq!(registry.last_gate_ms(), Some(3.0));
    assert_eq!(registry.snapshot().len(), 1);
    assert_eq!(registry.snapshot()[0].source, SessionSource::Files);
}

#[test]
fn a_killed_process_goes_to_unknown_survives_one_gate_then_disappears() {
    let dir = TempDir::new("registry");
    let mut child = if cfg!(windows) {
        std::process::Command::new("ping")
            .args(["-n", "60", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
    } else {
        std::process::Command::new("sleep").arg("60").spawn()
    }
    .expect("a child of this test's own");
    let pid = child.id();

    let mut registry = SessionRegistry::new(SessionRegistryOptions {
        is_alive: Box::new(is_pid_alive),
        ..options(dir.path(), None)
    });
    let rx = registry.subscribe();

    // The file stays on disk, which is exactly what a crash leaves behind.
    std::fs::write(dir.join(&format!("{pid}.json")), plain(pid)).unwrap();
    registry.gate(EPOCH);
    assert_eq!(registry.snapshot()[0].state, SessionState::Alive);
    let _ = rx.try_recv();

    child.kill().unwrap();
    child.wait().unwrap();
    for _ in 0..50 {
        if !is_pid_alive(pid) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    registry.gate(EPOCH + 1.0);
    let unknown = rx.try_recv().expect("a change to unknown");
    assert_eq!(unknown.updated[0].state, SessionState::Unknown);
    assert_eq!(
        registry.snapshot().len(),
        1,
        "one gate interval of unknown, not an instant delete"
    );

    registry.gate(EPOCH + 2.0);
    let gone = rx.try_recv().expect("a removal");
    assert_eq!(gone.removed[0].pid, pid);
    assert!(registry.snapshot().is_empty());
}

#[test]
fn malformed_and_credential_files_in_the_watched_directory_are_counted_and_skipped() {
    let dir = TempDir::new("registry");
    std::fs::write(dir.join("1001.json"), plain(1001)).unwrap();
    std::fs::write(dir.join("1002.json"), "{ not json").unwrap();
    std::fs::write(
        dir.join(&format!("1001.{}.key", "0".repeat(64))),
        "credential material",
    )
    .unwrap();
    let driver = driver(SessionRegistry::new(options(dir.path(), None)));
    let registry = driver.reader();
    assert_eq!(registry.snapshot().len(), 1);
    assert_eq!(registry.snapshot()[0].pid, 1001);
    assert_eq!(
        registry.warnings(),
        1,
        "the malformed file once; the key file not at all"
    );
}

#[test]
fn a_missing_sessions_directory_is_not_an_error() {
    let driver = driver(SessionRegistry::new(SessionRegistryOptions {
        watch: true,
        ..options(
            &std::env::temp_dir().join("nazar-registry-absent-4676"),
            None,
        )
    }));
    assert!(driver.reader().snapshot().is_empty());
    assert_eq!(driver.reader().warnings(), 0);
}

#[test]
fn n_wp20_a_dead_pid_is_dropped_once_and_does_not_come_back_on_the_next_scan() {
    let dir = TempDir::new("registry");
    let mut registry = SessionRegistry::new(SessionRegistryOptions {
        is_alive: Box::new(|_| false),
        ..options(dir.path(), None)
    });
    std::fs::write(dir.join("1001.json"), plain(1001)).unwrap();

    registry.gate(EPOCH);
    assert_eq!(
        registry.snapshot().len(),
        1,
        "one gate of \"we no longer know\" before it goes"
    );
    assert_eq!(registry.snapshot()[0].state, SessionState::Unknown);

    registry.gate(EPOCH);
    assert_eq!(registry.snapshot().len(), 0, "the second gate drops it");

    // The file is still there, untouched: the pass that used to undo the drop.
    registry.refresh_files(EPOCH);
    assert_eq!(
        registry.snapshot().len(),
        0,
        "a rescan of the same file adds nothing back"
    );

    registry.gate(EPOCH);
    registry.refresh_files(EPOCH);
    assert_eq!(
        registry.snapshot().len(),
        0,
        "and it stays gone across further passes"
    );
}

#[test]
fn n_wp20_a_session_file_that_changes_is_judged_again_so_a_reused_pid_is_not_buried() {
    let dir = TempDir::new("registry");
    let alive = Arc::new(AtomicBool::new(false));
    let probe = Arc::clone(&alive);
    let mut registry = SessionRegistry::new(SessionRegistryOptions {
        is_alive: Box::new(move |_| probe.load(Ordering::SeqCst)),
        ..options(dir.path(), None)
    });

    let file = dir.join("1001.json");
    std::fs::write(
        &file,
        session_file(1001, Some("first-session"), "busy", 1.0),
    )
    .unwrap();
    registry.gate(EPOCH);
    registry.gate(EPOCH);
    assert_eq!(registry.snapshot().len(), 0, "the first session is buried");

    // A new session takes the same pid: same path, different bytes.
    alive.store(true, Ordering::SeqCst);
    std::fs::write(
        &file,
        session_file(1001, Some("second-session"), "busy", 1.0),
    )
    .unwrap();
    registry.refresh_files(EPOCH);
    assert_eq!(
        registry.snapshot().len(),
        1,
        "a changed file gets a fresh hearing"
    );
    assert_eq!(registry.snapshot()[0].id, "second-session");
    assert_eq!(registry.snapshot()[0].state, SessionState::Alive);
}

#[test]
fn n_wp20_the_registry_reports_what_an_empty_canvas_needs_to_explain_itself() {
    let mut absent = SessionRegistry::new(options(
        &std::env::temp_dir().join("nazar-registry-none-4676"),
        None,
    ));
    absent.gate(EPOCH);
    assert!(absent.sessions_directory_missing());
    assert_eq!(absent.session_files(), 0);

    let dir = TempDir::new("registry");
    let mut empty = SessionRegistry::new(options(dir.path(), None));
    empty.gate(EPOCH);
    assert!(!empty.sessions_directory_missing(), "the directory exists");
    assert_eq!(empty.session_files(), 0, "and holds nothing");

    std::fs::write(dir.join("1001.json"), plain(1001)).unwrap();
    empty.refresh_files(EPOCH);
    assert_eq!(
        empty.session_files(),
        1,
        "a leftover file counts, alive or not"
    );

    // And the shared view the join reads carries the same facts.
    let view = empty.view();
    let view = view.lock().unwrap();
    assert_eq!(view.session_files, 1);
    assert!(!view.sessions_directory_missing);
    assert!(!view.command_available);
    assert_eq!(view.sessions.len(), 1);
}

// Beyond the TypeScript suite.

#[test]
fn the_gate_is_the_second_timer_and_a_command_failure_clears_the_list() {
    let dir = TempDir::new("registry");
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let registry = SessionRegistry::new(SessionRegistryOptions {
        poll_interval: Duration::from_secs(2),
        gate_interval: Duration::from_secs(25),
        ..options(
            dir.path(),
            Some(Box::new(move || {
                let call = counter.fetch_add(1, Ordering::SeqCst);
                AgentsRunResult {
                    ok: call == 0,
                    entries: if call == 0 {
                        vec![AgentsEntry {
                            pid: 4242,
                            cwd: None,
                            kind: None,
                            name: None,
                            status: SessionStatus::Busy,
                            waiting_for: None,
                            session_id: None,
                            started_at: None,
                        }]
                    } else {
                        Vec::new()
                    },
                    duration_ms: 1.0,
                    error: (call > 0).then(|| "ETIMEDOUT".to_owned()),
                }
            })),
        )
    });
    let mut driver = driver(registry);
    assert_eq!(calls.load(Ordering::SeqCst), 1, "the start pass is a gate");
    assert_eq!(driver.reader().snapshot()[0].id, "pid-4242");
    driver.advance(Duration::from_millis(24_999));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "polls do not run the command"
    );
    driver.advance(Duration::from_millis(1));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(!driver.reader().command_available());
    assert!(
        driver.reader().snapshot().is_empty(),
        "a failed call is never patched over with the stale list"
    );
}
