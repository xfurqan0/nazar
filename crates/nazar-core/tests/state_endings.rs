//! `packages/core/test/state-endings.test.ts`, test for test under the same names.
//!
//! N-WP16: when the join says a session has ended. Three things have to be true of it and
//! each is a different failure: it fires **once** per session, because a canvas turns it into
//! a sound; it does **not** fire for a session that is merely quiet or has failed a single
//! liveness probe; and it does **not** fire on start-up, however many sessions were already
//! gone. Nothing here touches `~/.claude` or `~/.codex`.

mod support;

use support::TempDir;
use support::join::{Harness, NOW, Sources, no_trees, session_file, write_session};

fn make_state(dir: &TempDir, alive: bool) -> Harness {
    let (trees, _) = no_trees();
    Harness::new(
        dir.path().to_path_buf(),
        move |_| alive,
        None,
        Sources::default(),
        trees,
    )
}

#[test]
fn a_session_whose_file_goes_ends_exactly_once_and_says_who_it_was() {
    let dir = TempDir::new("ended");
    write_session(&dir, 4242, &session_file(4242, "sess-a"));
    let mut h = make_state(&dir, true);
    let mut ended = h.start();
    assert!(ended.is_empty(), "a session that is *there* has not ended");

    std::fs::remove_file(dir.join("4242.json")).unwrap();
    ended.extend(h.refresh());
    assert_eq!(ended.len(), 1);
    let one = &ended[0];
    assert_eq!(one.id, "sess-a");
    assert_eq!(one.name.as_deref(), Some("session-4242"));
    assert_eq!(one.cwd.as_deref(), Some("C:/proj/nazar"));
    assert_eq!(
        one.at, NOW,
        "the timestamp is the join's clock, not the file's"
    );

    // Every later pass finds the same nothing.
    ended.extend(h.refresh());
    ended.extend(h.gate());
    assert_eq!(ended.len(), 1, "the ending was announced more than once");
}

#[test]
fn a_dead_pid_is_unknown_for_one_gate_before_it_has_ended() {
    let dir = TempDir::new("ended");
    // The file stays on disk: the crash case.
    write_session(&dir, 4243, &session_file(4243, "sess-b"));
    let mut h = make_state(&dir, false);
    let mut ended = h.start();
    let view = &h.state.snapshot().sessions[0];
    assert_eq!(
        view.session.state,
        nazar_core::model::SessionState::Unknown,
        "the first failed probe is a doubt, not a verdict"
    );
    assert!(ended.is_empty(), "a doubt must not make a sound");

    ended.extend(h.gate());
    assert_eq!(ended.len(), 1, "a full gate as unknown is the end");
    assert_eq!(ended[0].id, "sess-b");
}

#[test]
fn nothing_is_announced_for_sessions_that_were_already_gone_at_start_up() {
    let dir = TempDir::new("ended");
    let mut h = make_state(&dir, true);
    let mut ended = h.start();
    ended.extend(h.gate());
    assert!(ended.is_empty());
    assert!(h.state.snapshot().sessions.is_empty());
}

#[test]
fn a_session_with_no_name_and_no_cwd_ends_with_neither_invented() {
    let dir = TempDir::new("ended");
    write_session(
        &dir,
        4244,
        &serde_json::json!({ "pid": 4244, "sessionId": "sess-c", "status": "busy" }),
    );
    let mut h = make_state(&dir, true);
    h.start();
    std::fs::remove_file(dir.join("4244.json")).unwrap();
    let ended = h.refresh();
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0].id, "sess-c");
    assert_eq!(ended[0].name, None);
    assert_eq!(ended[0].cwd, None);
}
