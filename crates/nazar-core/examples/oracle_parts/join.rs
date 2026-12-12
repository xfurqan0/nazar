//! The join's half of `scripts/core-differential.mjs`: one `join` op over a generated home
//! (a sessions directory, the project transcripts its sessions name, sometimes a capture
//! directory and a `limits.json`), joined once at a fixed clock and answered as the exact
//! wire text the canvas receives, `{"wire": <text>, "meta": <value>}`.
//!
//! The trees run one synchronous pass each, as `await watcher.start()` did, and are never
//! polled again (a session-gone verdict republishes from that pass, as it did); the registry runs its start pass as a gate with no agents command and the
//! case's liveness answer.

use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use nazar_core::limits_file::LimitsWatcher;
use nazar_core::poll::ManualClock;
use nazar_core::project_slug::Platform;
use nazar_core::redact::RedactOptions;
use nazar_core::session_registry::{SessionRegistry, SessionRegistryOptions};
use nazar_core::session_tree::{SessionTreeOptions, SessionTreeSnapshot, SessionTreeWatcher};
use nazar_core::state::{
    NazarState, NazarStateOptions, StartedTree, StateSources, TreeLink, TreeSink,
};
use nazar_core::statusline_captures::StatuslineCaptures;
use nazar_core::wire;
use serde_json::{Value, json};

/// The ops this file answers.
pub const OPS: [&str; 1] = ["join"];

fn text<'a>(case: &'a Value, key: &str) -> Option<&'a str> {
    case.get(key).and_then(Value::as_str)
}

/// A tree that is never polled: told the session is gone, it republishes at once from what
/// it read, as `setSessionGone` did, and hands the join that snapshot.
struct Still {
    watcher: Mutex<(SessionTreeWatcher, Receiver<SessionTreeSnapshot>)>,
    sink: TreeSink,
    now: f64,
}

impl TreeLink for Still {
    fn set_session_gone(&self, gone: bool) {
        let mut held = self.watcher.lock().unwrap();
        held.0.set_session_gone(gone, self.now);
        while let Ok(snapshot) = held.1.try_recv() {
            self.sink.send(snapshot);
        }
    }
}

/// Answer one case.
pub fn run(op: &str, case: &Value) -> Result<Value, String> {
    if op != "join" {
        return Err(format!("unknown join op {op}"));
    }
    let now = case.get("now").and_then(Value::as_f64).unwrap_or(0.0);
    let task_text = case
        .get("taskText")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let alive: Vec<u32> = case
        .get("alive")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_u64)
                .map(|n| n as u32)
                .collect()
        })
        .unwrap_or_default();

    let mut options = SessionRegistryOptions::new(text(case, "sessionsDir").unwrap_or(""), None);
    options.watch = false;
    options.is_alive = Box::new(move |pid| alive.contains(&pid));
    let mut registry = SessionRegistry::new(options);
    registry.gate(now);

    let captures = text(case, "capturesDir").map(|dir| {
        let mut reader = StatuslineCaptures::new(dir);
        reader.refresh_now();
        reader.shared()
    });
    let limits = text(case, "limitsFile").map(|file| {
        let mut reader = LimitsWatcher::new(file);
        reader.refresh_now();
        reader.shared()
    });

    let clock = Arc::new(ManualClock::new(now));
    let mut state = NazarState::new(NazarStateOptions {
        sources: StateSources {
            registry: registry.view(),
            captures,
            limits,
            codex: None,
            status_lines: None,
        },
        projects_dir: text(case, "projectsDir").unwrap_or("").into(),
        platform: Platform::current(),
        create_tree: Box::new(move |session, project_dir, sink| {
            let mut watcher = SessionTreeWatcher::new(SessionTreeOptions {
                watch: false,
                task_text,
                ..SessionTreeOptions::new(&session.id, project_dir)
            });
            let rx = watcher.subscribe();
            watcher.refresh(now);
            while rx.try_recv().is_ok() {}
            let first = watcher.snapshot().clone();
            Some(StartedTree {
                link: Box::new(Still {
                    watcher: Mutex::new((watcher, rx)),
                    sink,
                    now,
                }),
                first: Some(first),
            })
        }),
        clock,
    });
    state.start();
    state.drain();
    let trees = state.tree_count();
    let snapshot = state.publish().clone();

    let options = wire::WireOptions {
        task: case.get("task").and_then(Value::as_bool).unwrap_or(false),
        redact: RedactOptions {
            home: text(case, "home").map(str::to_owned),
            ..RedactOptions::default()
        },
    };
    Ok(json!({
        "wire": wire::to_json(&wire::to_wire_state(&snapshot, &options)),
        "meta": { "trees": trees, "sessionFiles": registry.session_files() },
    }))
}
