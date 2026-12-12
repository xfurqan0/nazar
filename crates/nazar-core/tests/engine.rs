//! The engine over a throwaway home: one live session (this test's own pid, so the liveness
//! probe answers yes), its transcript under the slug of its cwd, no agents command. Nothing
//! here reads this machine's `~/.claude`, `~/.codex` or `~/.nazar`.
//!
//! The latency tests append one transcript line and time the publish that carries it, with
//! and without the watch accelerator; the bound without it is the poll floor plus the join's
//! coalescing, with the 2 s floor's whole interval of margin.

mod support;

use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nazar_core::engine::{Engine, EngineOptions, EngineSink};
use nazar_core::model::{SessionEnded, StateSnapshot};
use nazar_core::paths::PathEnv;
use nazar_core::poll::SystemClock;
use nazar_core::project_slug::{Platform, project_slug_for};
use support::TempDir;

const SESSION: &str = "00000000-0000-4000-8000-0000000000e1";
const CWD: &str = "C:/proj/engine-test";

enum Heard {
    State(Box<StateSnapshot>),
    Ended(SessionEnded),
}

struct Sink(Mutex<Sender<Heard>>);

impl EngineSink for Sink {
    fn publish(&self, snapshot: &StateSnapshot) {
        let _ = self
            .0
            .lock()
            .unwrap()
            .send(Heard::State(Box::new(snapshot.clone())));
    }
    fn ended(&self, ended: SessionEnded) {
        let _ = self.0.lock().unwrap().send(Heard::Ended(ended));
    }
}

struct Home {
    dir: TempDir,
}

impl Home {
    fn new() -> Home {
        let dir = TempDir::new("engine");
        let sessions = dir.path().join(".claude").join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let body = serde_json::json!({
            "pid": std::process::id(),
            "sessionId": SESSION,
            "cwd": CWD,
            "kind": "interactive",
            "name": "engine-test",
            "status": "busy",
            "startedAt": 1_788_756_000_000_u64,
            "updatedAt": 1_788_756_000_000_u64,
        });
        std::fs::write(
            sessions.join(format!("{}.json", std::process::id())),
            body.to_string(),
        )
        .unwrap();
        let home = Home { dir };
        std::fs::create_dir_all(home.transcript().parent().unwrap()).unwrap();
        home.append(0);
        home
    }

    fn transcript(&self) -> PathBuf {
        self.dir
            .path()
            .join(".claude")
            .join("projects")
            .join(project_slug_for(CWD, Platform::current()))
            .join(format!("{SESSION}.jsonl"))
    }

    fn session_file(&self) -> PathBuf {
        self.dir
            .path()
            .join(".claude")
            .join("sessions")
            .join(format!("{}.json", std::process::id()))
    }

    /// One assistant line with its own message id, so the deduplicated totals move.
    fn append(&self, n: u32) {
        let line = serde_json::json!({
            "type": "assistant",
            "timestamp": "2026-12-12T00:00:00.000Z",
            "requestId": format!("req_{n}"),
            "message": {
                "id": format!("msg_{n}"),
                "model": "claude-opus-5",
                "usage": { "input_tokens": 5, "output_tokens": 7 },
                "content": [{ "type": "tool_use", "name": "Bash", "id": format!("toolu_{n}") }],
            },
        });
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.transcript())
            .unwrap();
        writeln!(file, "{line}").unwrap();
    }

    fn start(&self, watch: bool) -> (Engine, Receiver<Heard>) {
        let (tx, rx) = mpsc::channel();
        #[cfg_attr(not(feature = "watch"), allow(unused_mut))]
        let mut options =
            EngineOptions::new(PathEnv::with_home(self.dir.path()), Arc::new(SystemClock));
        #[cfg(feature = "watch")]
        if watch {
            options.watch = Some(Arc::new(nazar_core::watch::NotifyWatches::new()));
        }
        #[cfg(not(feature = "watch"))]
        assert!(
            !watch,
            "the watch accelerator is behind the `watch` feature"
        );
        let engine = Engine::start(options, Sink(Mutex::new(tx))).unwrap();
        (engine, rx)
    }
}

fn next_state(rx: &Receiver<Heard>, within: Duration) -> Option<StateSnapshot> {
    let deadline = Instant::now() + within;
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(Heard::State(snapshot)) => return Some(*snapshot),
            Ok(Heard::Ended(_)) => {}
            Err(_) => return None,
        }
    }
    None
}

fn tool_calls(snapshot: &StateSnapshot) -> Option<u64> {
    snapshot
        .sessions
        .iter()
        .find(|view| view.session.id == SESSION)
        .and_then(|view| view.tool_calls)
}

/// Append, and time the first publish that carries the new line.
fn latency(home: &Home, rx: &Receiver<Heard>, n: u32, bound: Duration) -> Duration {
    // Let the append land on a quiet pipeline.
    while rx.try_recv().is_ok() {}
    let started = Instant::now();
    home.append(n);
    loop {
        let snapshot = next_state(rx, bound).expect("a publish within the bound");
        if tool_calls(&snapshot) == Some(u64::from(n) + 1) {
            return started.elapsed();
        }
    }
}

#[test]
fn the_first_snapshot_is_whole_and_an_ending_is_announced_once() {
    let home = Home::new();
    let (engine, rx) = home.start(false);
    let first = next_state(&rx, Duration::from_secs(1)).expect("the start publishes");
    let view = first
        .sessions
        .iter()
        .find(|view| view.session.id == SESSION)
        .expect("the session is on the first snapshot");
    assert!(view.tree_read, "its tree was read before the first publish");
    assert_eq!(view.tool_calls, Some(1));
    assert!(!first.command_available, "no agents command was given");

    std::fs::remove_file(home.session_file()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut endings = 0;
    let mut gone = false;
    while Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(Heard::Ended(ended)) => {
                assert_eq!(ended.id, SESSION);
                endings += 1;
            }
            Ok(Heard::State(snapshot)) => gone |= snapshot.sessions.is_empty(),
            Err(_) => {}
        }
    }
    assert_eq!(endings, 1, "an ending is announced exactly once");
    assert!(gone, "and the session left the snapshot");
    engine.stop();
}

#[cfg(feature = "watch")]
#[test]
fn with_the_watch_a_transcript_append_is_published_within_a_fraction_of_the_floor() {
    let home = Home::new();
    let (engine, rx) = home.start(true);
    next_state(&rx, Duration::from_secs(1)).unwrap();
    let mut times: Vec<Duration> = (1..=5)
        .map(|n| latency(&home, &rx, n, Duration::from_secs(5)))
        .collect();
    times.sort();
    eprintln!("append to publish, watch on: {times:?}");
    assert!(
        times[2] < Duration::from_millis(1000),
        "the median is under the poll floor: {times:?}"
    );
    engine.stop();
}

#[test]
fn without_the_watch_the_poll_floor_still_publishes_every_append() {
    let home = Home::new();
    let (engine, rx) = home.start(false);
    next_state(&rx, Duration::from_secs(1)).unwrap();
    let mut times: Vec<Duration> = (1..=3)
        .map(|n| latency(&home, &rx, n, Duration::from_secs(5)))
        .collect();
    times.sort();
    eprintln!("append to publish, poll only: {times:?}");
    assert!(times[2] < Duration::from_millis(4100), "{times:?}");
    engine.stop();
}
