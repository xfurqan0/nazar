//! `packages/core/test/state.test.ts`, test for test under the same names.
//!
//! Nothing here touches `~/.claude`: the registry runs over a temporary directory with no
//! agents command, and the trees are handed in by the test. What is checked is the wiring —
//! a session that appears gets a tree, a session that goes loses it, and the snapshot
//! carries what both halves know without inventing anything neither of them does.
//!
//! `projectDirFor puts a session under the slug the resolver produces` is a unit test in
//! `src/state.rs`, because it needs no directory.

mod support;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nazar_core::model::{EmptyReason, SessionState, SessionTokens};
use nazar_core::session_tree::SessionTreeSnapshot;
use nazar_core::state::StateEvent;
use support::TempDir;
use support::join::{
    Harness, NOW, Sources, agents_ok, fake_trees, no_trees, session_file, tree_snapshot,
    write_session,
};

fn tokens(input: f64, output: f64, cache_read: f64, cache_write: f64) -> Option<SessionTokens> {
    Some(SessionTokens {
        input: Some(input),
        output: Some(output),
        cache_read: Some(cache_read),
        cache_write: Some(cache_write),
    })
}

#[test]
fn a_session_gets_a_tree_watcher_and_its_snapshot_carries_both_halves() {
    let dir = TempDir::new("state");
    write_session(&dir, 4242, &session_file(4242, "sess-a"));
    let (trees, created) = fake_trees(tree_snapshot);
    let mut h = Harness::new(
        dir.path().to_path_buf(),
        |_| true,
        None,
        Sources::default(),
        trees,
    );
    h.start();
    let snapshot = h.state.snapshot();

    assert_eq!(created.lock().unwrap().len(), 1);
    assert_eq!(snapshot.sessions.len(), 1);
    let view = &snapshot.sessions[0];
    assert_eq!(view.session.id, "sess-a");
    assert_eq!(view.session.cwd.as_deref(), Some("C:/proj/nazar"));
    assert_eq!(view.session.state, SessionState::Alive);
    assert_eq!(view.session.model.as_deref(), Some("claude-opus-5[1m]"));
    assert_eq!(view.session.effort.as_deref(), Some("high"));
    assert_eq!(view.session.current_tool.as_deref(), Some("Grep"));
    assert_eq!(view.tool_calls, Some(7));
    assert_eq!(view.session.tokens, tokens(1.0, 2.0, 3.0, 4.0));
    assert_eq!(view.tree_tokens, tokens(11.0, 22.0, 33.0, 44.0));
    assert_eq!(view.session.agents.len(), 1);
    assert_eq!(view.roots.len(), 1);
    assert!(view.tree_read);
    assert_eq!(
        view.write_age_ms,
        Some(3_000.0),
        "the age is measured against the snapshot clock"
    );
    assert_eq!(view.transcript_at, Some(NOW - 3_000.0));
    // The session file carried startedAt, so the transcript does not override it.
    assert_eq!(view.session.started_at, Some(NOW - 120_000.0));
}

#[test]
fn a_session_with_no_tree_yet_reads_as_unread_rather_than_as_empty() {
    let dir = TempDir::new("state");
    write_session(&dir, 4243, &session_file(4243, "sess-b"));
    let (trees, _) = no_trees();
    let mut h = Harness::new(
        dir.path().to_path_buf(),
        |_| true,
        None,
        Sources::default(),
        trees,
    );
    h.start();
    let view = &h.state.snapshot().sessions[0];
    assert!(
        !view.tree_read,
        "the canvas must be able to say \"unknown\", not \"none\""
    );
    assert!(view.roots.is_empty());
    assert_eq!(view.session.tokens, None, "no counter is invented");
    assert_eq!(view.session.model, None);
}

#[test]
fn a_session_with_no_session_id_of_its_own_gets_no_tree() {
    let dir = TempDir::new("state");
    // No `sessionId`: the registry falls back to `pid-<pid>`, and there is no transcript
    // directory to watch.
    write_session(
        &dir,
        4244,
        &serde_json::json!({ "pid": 4244, "cwd": "C:/proj/nazar", "status": "idle" }),
    );
    let (trees, calls) = no_trees();
    let mut h = Harness::new(
        dir.path().to_path_buf(),
        |_| true,
        None,
        Sources::default(),
        trees,
    );
    h.start();
    assert_eq!(*calls.lock().unwrap(), 0);
    assert_eq!(h.state.snapshot().sessions[0].session.id, "pid-4244");
}

#[test]
fn a_session_that_goes_away_takes_its_watcher_with_it() {
    let dir = TempDir::new("state");
    write_session(&dir, 4245, &session_file(4245, "sess-c"));
    let alive = Arc::new(Mutex::new(true));
    let probe = Arc::clone(&alive);
    let (trees, created) = fake_trees(tree_snapshot);
    let mut h = Harness::new(
        dir.path().to_path_buf(),
        move |pid| pid == 4245 && *probe.lock().unwrap(),
        None,
        Sources::default(),
        trees,
    );
    h.start();
    assert_eq!(created.lock().unwrap().len(), 1);

    std::fs::remove_file(dir.join("4245.json")).unwrap();
    *alive.lock().unwrap() = false;
    h.gate();
    h.gate();
    h.state.publish();

    assert!(h.state.snapshot().sessions.is_empty());
    assert!(
        created.lock().unwrap()[0].stopped.load(Ordering::SeqCst),
        "the tree watcher was left running"
    );
}

#[test]
fn a_change_on_either_half_publishes_one_coalesced_snapshot() {
    let dir = TempDir::new("state");
    write_session(&dir, 4246, &session_file(4246, "sess-d"));
    let (trees, created) = fake_trees(tree_snapshot);
    let mut h = Harness::new(
        dir.path().to_path_buf(),
        |_| true,
        None,
        Sources::default(),
        trees,
    );
    h.start();
    let sink = created.lock().unwrap()[0]
        .sink
        .lock()
        .unwrap()
        .clone()
        .expect("the tree was given a sink");
    let stop = h.state.sender();
    let mut state = h.state;

    let seen: Arc<Mutex<Vec<usize>>> = Arc::default();
    let record = Arc::clone(&seen);
    let runner = std::thread::spawn(move || {
        state.run(
            Duration::from_millis(5),
            |snapshot| record.lock().unwrap().push(snapshot.sessions.len()),
            |_| {},
        );
        state
    });

    let next = SessionTreeSnapshot {
        tool_calls: Some(99),
        ..tree_snapshot("sess-d")
    };
    sink.send(next.clone());
    sink.send(next.clone());
    sink.send(next);

    std::thread::sleep(Duration::from_millis(40));
    stop.send(StateEvent::Stop).unwrap();
    let state = runner.join().unwrap();
    assert_eq!(
        seen.lock().unwrap().len(),
        1,
        "three watcher events became one publish"
    );
    assert_eq!(state.snapshot().sessions[0].tool_calls, Some(99));
}

#[test]
fn the_snapshot_header_reports_what_the_registry_knows_about_its_sources() {
    let dir = TempDir::new("state");
    let (trees, _) = no_trees();
    let mut h = Harness::new(
        dir.path().to_path_buf(),
        |_| true,
        None,
        Sources::default(),
        trees,
    );
    h.start();
    let snapshot = h.state.snapshot();
    assert_eq!(snapshot.generated_at, NOW);
    assert!(snapshot.sessions.is_empty());
    assert!(!snapshot.command_available, "runAgents was disabled");
    assert_eq!(snapshot.warnings, 0);
}

/// Type-level in the TypeScript; here a `SessionView` holds its `Session` whole.
#[test]
fn a_session_view_is_usable_anywhere_a_session_is() {
    let dir = TempDir::new("state");
    write_session(&dir, 4247, &session_file(4247, "sess-e"));
    let (trees, _) = no_trees();
    let mut h = Harness::new(
        dir.path().to_path_buf(),
        |_| true,
        None,
        Sources::default(),
        trees,
    );
    h.start();
    let as_session: &nazar_core::model::Session = &h.state.snapshot().sessions[0].session;
    assert_eq!(as_session.pid, 4247);
}

/* ---- N-WP20: why the canvas is empty --------------------------------- */

fn empty_state(dir: std::path::PathBuf, alive: bool, agents: bool) -> Harness {
    let (trees, _) = no_trees();
    Harness::new(
        dir,
        move |_| alive,
        agents.then(agents_ok),
        Sources::default(),
        trees,
    )
}

#[test]
fn n_wp20_an_empty_canvas_says_which_of_the_three_empties_it_is() {
    // (1) No sessions directory: Claude Code has never run under this config dir.
    let scratch = TempDir::new("state-absent");
    let mut absent = empty_state(scratch.join("nazar-state-absent-4676"), false, true);
    absent.start();
    let snapshot = absent.state.snapshot();
    assert!(snapshot.sessions.is_empty());
    let empty = snapshot.empty.expect("an empty canvas explains itself");
    assert_eq!(empty.reason, EmptyReason::NoConfigDir);
    assert_eq!(empty.session_files, 0);

    // (2) The directory exists and holds nothing.
    let dir = TempDir::new("state");
    let mut state = empty_state(dir.path().to_path_buf(), false, true);
    state.start();
    let empty = state.state.snapshot().empty.unwrap();
    assert_eq!(empty.reason, EmptyReason::NoSessions);
    assert!(empty.agents_ok);

    // (3) Session files, none of them alive: leftovers Nazar refuses to draw.
    let dir = TempDir::new("state");
    write_session(&dir, 4242, &session_file(4242, "sess-dead"));
    let mut state = empty_state(dir.path().to_path_buf(), false, true);
    state.start();
    // One gate of "we no longer know" comes first: an unknown session is still drawn.
    assert_eq!(state.state.snapshot().sessions.len(), 1);
    assert_eq!(state.state.snapshot().empty, None);

    state.gate();
    state.state.publish();
    let snapshot = state.state.snapshot();
    assert!(snapshot.sessions.is_empty(), "the second gate drops it");
    let empty = snapshot.empty.unwrap();
    assert_eq!(empty.reason, EmptyReason::StaleSessions);
    assert_eq!(empty.session_files, 1, "and the leftover file is why");
}

#[test]
fn n_wp20_the_two_asides_are_reported_and_neither_is_ever_the_reason() {
    let dir = TempDir::new("state");
    let mut state = empty_state(dir.path().to_path_buf(), false, false);
    state.start();
    let diagnosis = state.state.snapshot().empty.unwrap();
    assert_eq!(
        diagnosis.reason,
        EmptyReason::NoSessions,
        "the reason comes from the files alone"
    );
    assert!(!diagnosis.agents_ok);
    assert!(!diagnosis.wrapper);
}

#[test]
fn n_wp20_a_canvas_with_something_on_it_carries_no_diagnosis_at_all() {
    let dir = TempDir::new("state");
    write_session(&dir, 4242, &session_file(4242, "sess-a"));
    let mut state = empty_state(dir.path().to_path_buf(), true, true);
    state.start();
    assert_eq!(state.state.snapshot().sessions.len(), 1);
    assert_eq!(state.state.snapshot().empty, None);
}

/* ---- beyond the TypeScript ------------------------------------------- */

#[test]
fn a_late_snapshot_from_a_tree_that_was_replaced_is_not_the_new_trees() {
    let dir = TempDir::new("state");
    write_session(&dir, 4248, &session_file(4248, "sess-f"));
    let alive = Arc::new(Mutex::new(true));
    let probe = Arc::clone(&alive);
    let (trees, created) = fake_trees(tree_snapshot);
    let mut h = Harness::new(
        dir.path().to_path_buf(),
        move |_| *probe.lock().unwrap(),
        None,
        Sources::default(),
        trees,
    );
    h.start();
    let old_sink = created.lock().unwrap()[0]
        .sink
        .lock()
        .unwrap()
        .clone()
        .unwrap();

    // The session goes, and comes back under the same id: a new tree.
    std::fs::remove_file(dir.join("4248.json")).unwrap();
    h.refresh();
    write_session(&dir, 4248, &session_file(4248, "sess-f"));
    h.refresh();
    assert_eq!(created.lock().unwrap().len(), 2);

    old_sink.send(SessionTreeSnapshot {
        tool_calls: Some(1234),
        ..tree_snapshot("sess-f")
    });
    h.pump();
    h.state.publish();
    assert_eq!(h.state.snapshot().sessions[0].tool_calls, Some(7));
}

#[test]
fn an_unknown_session_tells_its_tree_the_process_is_gone() {
    let dir = TempDir::new("state");
    write_session(&dir, 4249, &session_file(4249, "sess-g"));
    let (trees, created) = fake_trees(tree_snapshot);
    let mut h = Harness::new(
        dir.path().to_path_buf(),
        |_| false,
        None,
        Sources::default(),
        trees,
    );
    h.start();
    assert_eq!(*created.lock().unwrap()[0].gone.lock().unwrap(), Some(true));
}
