//! `packages/core/test/session-tree.test.ts`, test for test under the same names.
//!
//! Every test builds a fake `~/.claude/projects/<slug>` in a temporary directory from the
//! shipped fixtures. The real transcript store is never read here.

mod support;

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use nazar_core::js;
use nazar_core::model::{AgentDoneSignal, AgentState};
use nazar_core::poll::{
    Cause, Driver, ManualClock, Poller, SystemClock, WatchCallback, WatchEvent, WatchFactory,
    WatchHandle,
};
use nazar_core::session_tree::{SessionTreeOptions, SessionTreeSnapshot, SessionTreeWatcher};
use nazar_core::transcript_stats::TokenTotals;
use support::{TempDir, fixtures_dir};

const SESSION: &str = "00000000-0000-4000-8000-000000000005";
const BOUND: Duration = Duration::from_secs(4);
const LONG: Duration = Duration::from_secs(60);

fn now() -> f64 {
    js::system_time_ms(SystemTime::now())
}

/// A project directory holding one session, and optionally its subagents.
fn project(with_agents: bool) -> TempDir {
    let dir = TempDir::new("tree");
    let subagent_fixtures = fixtures_dir().join("subagents");
    fs::copy(
        subagent_fixtures.join("parent-slice.jsonl"),
        dir.join(&format!("{SESSION}.jsonl")),
    )
    .unwrap();
    if with_agents {
        let subagents = subagents_dir(dir.path());
        fs::create_dir_all(&subagents).unwrap();
        for id in [
            "a0000000000000005",
            "a0000000000000006",
            "a0000000000000007",
        ] {
            let name = format!("agent-{id}.meta.json");
            fs::copy(subagent_fixtures.join(&name), subagents.join(&name)).unwrap();
        }
        fs::copy(
            subagent_fixtures.join("agent-a0000000000000006.jsonl"),
            subagents.join("agent-a0000000000000006.jsonl"),
        )
        .unwrap();
    }
    dir
}

fn subagents_dir(project: &Path) -> PathBuf {
    project.join(SESSION).join("subagents")
}

fn options(dir: &Path) -> SessionTreeOptions {
    SessionTreeOptions {
        watch: false,
        poll_interval: LONG,
        ..SessionTreeOptions::new(SESSION, dir)
    }
}

fn started(options: SessionTreeOptions) -> SessionTreeWatcher {
    let mut watcher = SessionTreeWatcher::new(options);
    watcher.refresh(now());
    watcher
}

fn totals(input: f64, output: f64, cache_read: f64, cache_write: f64) -> TokenTotals {
    TokenTotals {
        input,
        output,
        cache_read,
        cache_write,
    }
}

fn new_meta(project: &Path, body: &str) {
    fs::write(
        subagents_dir(project).join("agent-a0000000000000009.meta.json"),
        body,
    )
    .unwrap();
}

fn next(rx: &Receiver<SessionTreeSnapshot>) -> SessionTreeSnapshot {
    rx.recv_timeout(BOUND).expect("a change inside the bound")
}

/// Drain the changes already queued, then wait for one with four agents.
fn four_agents(rx: &Receiver<SessionTreeSnapshot>) -> SessionTreeSnapshot {
    loop {
        let snapshot = next(rx);
        if snapshot.agents.len() == 4 {
            return snapshot;
        }
    }
}

/// A watch factory a test drives by hand.
#[derive(Default)]
struct FakeWatches {
    held: Mutex<Vec<(PathBuf, WatchCallback, Arc<AtomicUsize>)>>,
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
        let released = Arc::new(AtomicUsize::new(0));
        self.held
            .lock()
            .unwrap()
            .push((target.to_path_buf(), on_event, Arc::clone(&released)));
        Ok(Box::new(FakeHandle(released)))
    }
}

fn poller(
    watcher: SessionTreeWatcher,
    poll: Duration,
    factory: Option<Arc<FakeWatches>>,
) -> Poller<SessionTreeWatcher> {
    let mut schedule = watcher.poll_options();
    schedule.timers[0] = poll;
    schedule.watch = factory.map(|f| f as Arc<dyn WatchFactory>);
    Poller::start("tree-test", watcher, Arc::new(SystemClock), schedule).unwrap()
}

#[test]
fn a_session_with_three_subagents_comes_up_with_tokens_tree_and_bridges() {
    let dir = project(true);
    let watcher = started(options(dir.path()));
    let snapshot = watcher.snapshot();

    assert_eq!(snapshot.session_id, SESSION);
    assert_eq!(
        snapshot.tokens,
        Some(totals(663.0, 17371.0, 1_100_486.0, 21031.0))
    );
    assert_eq!(
        snapshot.tree_tokens,
        Some(totals(675.0, 18471.0, 1_325_013.0, 42622.0))
    );
    assert_eq!(snapshot.model.as_deref(), Some("claude-fable-5-1"));
    assert_eq!(snapshot.effort.as_deref(), Some("xhigh"));
    assert_eq!(snapshot.current_tool.as_deref(), Some("Agent"));
    assert_eq!(snapshot.dedupe_fallbacks, 0);
    assert_eq!(snapshot.warnings, 0);
    assert_eq!(
        snapshot.files_tailed, 2,
        "the session transcript plus the one agent transcript"
    );
    assert!(snapshot.write_age_ms.unwrap() >= 0.0);

    assert_eq!(snapshot.agents.len(), 3);
    assert!(snapshot.orphans.is_empty());
    let by_id = |id: &str| snapshot.agents.iter().find(|a| a.id == id).unwrap();
    assert_eq!(by_id("a0000000000000006").model.as_deref(), Some("opus"));
    assert_eq!(
        by_id("a0000000000000006").model_id.as_deref(),
        Some("claude-opus-5[1m]")
    );
    assert_eq!(
        by_id("a0000000000000005").model_id.as_deref(),
        Some("claude-haiku-4-5-20251001")
    );
    assert_eq!(by_id("a0000000000000005").model, None);
    assert_eq!(
        by_id("a0000000000000006").tokens,
        Some(totals(12.0, 1100.0, 224_527.0, 21591.0).to_session_tokens())
    );
    assert_eq!(by_id("a0000000000000006").effort.as_deref(), Some("xhigh"));
    assert_eq!(by_id("a0000000000000006").tool_calls, Some(9));
    // The slice ends inside a message, on its `thinking` block: nothing known.
    assert_eq!(by_id("a0000000000000006").current_tool, None);
    assert_eq!(by_id("a0000000000000007").tokens, None);
}

#[test]
fn appending_to_a_transcript_costs_only_the_appended_bytes() {
    let dir = project(true);
    let mut watcher = started(options(dir.path()));
    let read_after_first_pass = watcher.snapshot().bytes_read;
    assert!(
        read_after_first_pass > 20_000,
        "the first pass reads both files whole"
    );

    watcher.refresh(now());
    assert_eq!(
        watcher.snapshot().bytes_read,
        read_after_first_pass,
        "an idle pass reads nothing"
    );

    let line = format!(
        "{}\n",
        serde_json::json!({
            "type": "assistant",
            "timestamp": "2026-09-07T00:00:00.000Z",
            "sessionId": SESSION,
            "agentId": "a0000000000000006",
            "isSidechain": true,
            "requestId": "req_000000000000000000000999",
            "effort": "xhigh",
            "message": {
                "id": "msg_000000000000000000000999",
                "model": "claude-opus-5",
                "role": "assistant",
                "content": [{ "type": "tool_use", "name": "Grep" }],
                "usage": { "input_tokens": 5, "output_tokens": 7, "cache_creation_input_tokens": 11, "cache_read_input_tokens": 13 },
            },
        })
    );
    let mut file = OpenOptions::new()
        .append(true)
        .open(subagents_dir(dir.path()).join("agent-a0000000000000006.jsonl"))
        .unwrap();
    file.write_all(line.as_bytes()).unwrap();
    drop(file);

    watcher.refresh(now());
    let second = watcher.snapshot();
    assert_eq!(
        second.bytes_read - read_after_first_pass,
        line.len() as u64,
        "the session transcript is not re-read to see one new line"
    );
    let agent = second
        .agents
        .iter()
        .find(|a| a.id == "a0000000000000006")
        .unwrap();
    assert_eq!(
        agent.tokens,
        Some(totals(17.0, 1107.0, 224_540.0, 21602.0).to_session_tokens())
    );
    assert_eq!(agent.current_tool.as_deref(), Some("Grep"));
}

/// The bound, on a real thread with the shipped defaults. This build ships poll-only, so
/// the bound is met with no watch at all.
#[test]
fn a_new_agent_lands_inside_the_cross_platform_bound() {
    let dir = project(true);
    let mut watcher = SessionTreeWatcher::new(SessionTreeOptions::new(SESSION, dir.path()));
    let schedule = watcher.poll_options();
    assert_eq!(
        schedule.timers,
        [Duration::from_secs(2)],
        "the bound below is made of the shipped default"
    );
    assert_eq!(schedule.debounce, Duration::from_millis(100));
    let rx = watcher.subscribe();
    let poller = Poller::start("tree-bound", watcher, Arc::new(SystemClock), schedule).unwrap();
    next(&rx);

    new_meta(
        dir.path(),
        r#"{"agentType":"Explore","model":"opus","spawnDepth":1,"description":"task placeholder"}"#,
    );
    assert_eq!(four_agents(&rx).agents.len(), 4);
    drop(poller);
}

#[test]
fn the_poll_alone_sees_the_same_change_when_fs_watch_is_off() {
    let dir = project(true);
    let mut watcher = SessionTreeWatcher::new(options(dir.path()));
    assert!(watcher.watch_targets().is_empty());
    let rx = watcher.subscribe();
    let factory = Arc::new(FakeWatches::default());
    let poller = poller(
        watcher,
        Duration::from_millis(40),
        Some(Arc::clone(&factory)),
    );
    next(&rx);

    new_meta(dir.path(), r#"{"agentType":"Explore","spawnDepth":1}"#);
    assert_eq!(four_agents(&rx).agents.len(), 4);
    assert_eq!(factory.calls.load(Ordering::SeqCst), 0);
    drop(poller);
}

#[test]
fn watches_that_never_deliver_still_land_the_change_on_the_poll() {
    let dir = project(true);
    let mut watcher = SessionTreeWatcher::new(SessionTreeOptions {
        watch: true,
        ..options(dir.path())
    });
    let rx = watcher.subscribe();
    let factory = Arc::new(FakeWatches::default());
    let poller = poller(
        watcher,
        Duration::from_millis(200),
        Some(Arc::clone(&factory)),
    );
    next(&rx);
    // The poller takes the watches right after the pass that asked for them.
    let started = std::time::Instant::now();
    while factory.calls.load(Ordering::SeqCst) == 0 {
        assert!(
            started.elapsed() < BOUND,
            "the watches are held; they are just mute"
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    new_meta(dir.path(), r#"{"agentType":"Explore","spawnDepth":1}"#);
    assert_eq!(four_agents(&rx).agents.len(), 4);
    drop(poller);
}

#[test]
fn fs_watch_is_taken_on_every_path_of_the_tree_and_its_event_drives_a_pass() {
    let dir = project(true);
    let mut watcher = SessionTreeWatcher::new(SessionTreeOptions {
        watch: true,
        debounce: Duration::from_millis(20),
        // Long enough that only the watch can deliver the change below.
        ..options(dir.path())
    });
    let rx = watcher.subscribe();
    let options = watcher.poll_options();
    let mut driver = Driver::start(watcher, Arc::new(ManualClock::new(now())), &options);
    let _ = rx.try_recv();

    let subagents = subagents_dir(dir.path());
    let mut watched = driver.watched().to_vec();
    watched.sort();
    let mut expected = vec![
        dir.join(&format!("{SESSION}.jsonl")),
        subagents.clone(),
        subagents.join("agent-a0000000000000006.jsonl"),
        subagents.join("workflows"),
    ];
    expected.sort();
    assert_eq!(watched, expected);

    new_meta(dir.path(), r#"{"agentType":"Explore","spawnDepth":1}"#);
    driver.watch_event();
    assert_eq!(driver.advance(Duration::from_millis(20)), [Cause::Watch]);
    assert_eq!(rx.try_recv().expect("a change").agents.len(), 4);
}

#[test]
fn a_watch_that_errors_is_closed_and_dropped_and_the_poll_carries_on_alone() {
    let dir = project(true);
    let mut watcher = SessionTreeWatcher::new(SessionTreeOptions {
        watch: true,
        ..options(dir.path())
    });
    let rx = watcher.subscribe();
    let factory = Arc::new(FakeWatches::default());
    let poller = poller(
        watcher,
        Duration::from_millis(40),
        Some(Arc::clone(&factory)),
    );
    next(&rx);

    let subagents = subagents_dir(dir.path());
    let started = std::time::Instant::now();
    let (callback, released) = loop {
        let found = factory
            .held
            .lock()
            .unwrap()
            .iter()
            .find(|(target, _, _)| *target == subagents)
            .map(|(_, callback, released)| (callback.clone(), Arc::clone(released)));
        if let Some(found) = found {
            break found;
        }
        assert!(
            started.elapsed() < BOUND,
            "the subagents directory is watched"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    callback(WatchEvent::Failed);
    while released.load(Ordering::SeqCst) == 0 {
        assert!(
            started.elapsed() < BOUND,
            "the dead handle is released, not leaked"
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    new_meta(dir.path(), r#"{"agentType":"Explore","spawnDepth":1}"#);
    assert_eq!(
        four_agents(&rx).agents.len(),
        4,
        "the poll was already running; nothing had to take over"
    );
    drop(poller);
}

#[test]
fn a_session_with_no_subagents_yet_is_a_valid_empty_tree() {
    let dir = project(false);
    let watcher = started(options(dir.path()));
    let snapshot = watcher.snapshot();
    assert!(snapshot.agents.is_empty());
    assert!(snapshot.workflow_runs.is_empty());
    assert_eq!(snapshot.files_tailed, 1);
    assert!(snapshot.tokens.is_some());
}

#[test]
fn a_session_whose_transcript_does_not_exist_yet_shows_nothing_and_does_not_throw() {
    let dir = TempDir::new("tree-empty");
    let watcher = started(options(dir.path()));
    let snapshot = watcher.snapshot();
    assert_eq!(snapshot.tokens, None);
    assert_eq!(snapshot.last_write_at, None);
    assert!(snapshot.agents.is_empty());
}

#[test]
fn a_truncated_transcript_is_recounted_rather_than_double_counted() {
    let dir = project(false);
    let mut watcher = started(options(dir.path()));
    assert_eq!(watcher.snapshot().tokens.unwrap().output, 17371.0);

    fs::write(
        dir.join(&format!("{SESSION}.jsonl")),
        format!(
            "{}\n",
            serde_json::json!({
                "type": "assistant",
                "requestId": "req_000000000000000000000001",
                "message": { "id": "msg_000000000000000000000001", "model": "claude-opus-5", "usage": { "output_tokens": 3 } },
            })
        ),
    )
    .unwrap();
    watcher.refresh(now());
    assert_eq!(
        watcher.snapshot().tokens.unwrap().output,
        3.0,
        "the old totals were thrown away"
    );
}

#[test]
fn workflow_runs_reach_the_snapshot() {
    let dir = project(true);
    let run_dir = subagents_dir(dir.path()).join("workflows").join("run-0001");
    fs::create_dir_all(&run_dir).unwrap();
    fs::write(
        run_dir.join("agent-a0000000000000010.meta.json"),
        r#"{"agentType":"general-purpose","model":"sonnet","spawnDepth":1}"#,
    )
    .unwrap();
    let watcher = started(options(dir.path()));
    let snapshot = watcher.snapshot();
    assert_eq!(
        snapshot
            .workflow_runs
            .iter()
            .map(|run| (run.run_id.as_str(), run.agent_ids.clone()))
            .collect::<Vec<_>>(),
        [("run-0001", vec!["a0000000000000010".to_owned()])]
    );
    assert_eq!(
        snapshot
            .agents
            .iter()
            .find(|a| a.id == "a0000000000000010")
            .and_then(|a| a.workflow_run_id.as_deref()),
        Some("run-0001")
    );
}

// Beyond the TypeScript suite: the join's two seams.

#[test]
fn a_gone_session_republishes_at_once_from_the_last_scan_without_reading() {
    let dir = project(true);
    let mut watcher = SessionTreeWatcher::new(options(dir.path()));
    let rx = watcher.subscribe();
    let handle = watcher.handle();
    let options = watcher.poll_options();
    let mut driver = Driver::start(watcher, Arc::new(ManualClock::new(now())), &options);
    let first = rx.try_recv().expect("the start pass publishes");
    assert!(
        first
            .agents
            .iter()
            .all(|a| a.done_signal != Some(AgentDoneSignal::SessionGone))
    );
    assert!(first.agents.iter().any(|a| a.state != AgentState::Done));
    assert_eq!(handle.snapshot(), Some(first.clone()));
    let bytes = first.bytes_read;

    // Something appended meanwhile must not be read by the republish.
    let mut file = OpenOptions::new()
        .append(true)
        .open(dir.join(&format!("{SESSION}.jsonl")))
        .unwrap();
    file.write_all(b"{\"type\":\"user\"}\n").unwrap();
    drop(file);

    assert!(handle.set_session_gone(true));
    assert!(!handle.set_session_gone(true), "unchanged is not a change");
    assert_eq!(driver.kick(), [Cause::Kick]);
    let gone = rx.try_recv().expect("an immediate republish");
    assert!(
        gone.agents
            .iter()
            .all(|a| a.done_signal == Some(AgentDoneSignal::SessionGone))
    );
    assert_eq!(gone.bytes_read, bytes, "nothing was read for it");
    // The next ordinary pass reads the appended line as usual.
    let causes = driver.advance(LONG);
    assert_eq!(causes, [Cause::Timer(0)]);
    assert!(
        driver.reader().snapshot().bytes_read > bytes,
        "{} {bytes}",
        driver.reader().snapshot().bytes_read
    );
}

#[test]
fn an_idle_pass_publishes_nothing_but_the_handle_still_moves_with_the_clock() {
    let dir = project(false);
    let mut watcher = SessionTreeWatcher::new(options(dir.path()));
    let rx = watcher.subscribe();
    let handle = watcher.handle();
    let options = watcher.poll_options();
    let mut driver = Driver::start(watcher, Arc::new(ManualClock::new(now())), &options);
    let first = rx.try_recv().unwrap();
    driver.advance(LONG);
    assert!(rx.try_recv().is_err(), "the fingerprint is clock-free");
    let later = handle.snapshot().unwrap();
    assert!(later.write_age_ms.unwrap() >= first.write_age_ms.unwrap() + 59_000.0);
}
