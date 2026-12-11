//! The half of `packages/core/test/codex-rollout.test.ts` that needs a store on disk, under
//! the same names: one rollout read through its tailer, and the store with its locks. Every
//! test runs over a [`support::TempDir`]; nothing here touches `~/.codex`.

mod support;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use nazar_core::codex_rollout::{
    CODEX_ROLLOUT_COMPRESSED_SUFFIX, CodexRollout, CodexSessions, CodexSessionsOptions,
    read_codex_store,
};
use nazar_core::model::{NO_PID, Provider, SessionState, SessionStatus};
use nazar_core::task_text::ExtractOptions;
use support::TempDir;

const THREAD: &str = "00000000-0000-7000-8000-000000000001";
const CHILD: &str = "00000000-0000-7000-8000-000000000002";
const NOW: f64 = 1_788_756_000_000.0;

fn fixture(name: &str) -> String {
    std::fs::read_to_string(support::fixtures_dir().join("codex").join(name)).unwrap()
}

/// A temporary Codex store: `<root>/sessions/2026/09/09` plus a lock directory. The date
/// is the fixture's own, which is what makes the day walk meaningful.
struct Store {
    root: TempDir,
    day: PathBuf,
}

impl Store {
    fn new() -> Store {
        let root = TempDir::new("codex");
        let day = root.join("sessions").join("2026").join("09").join("09");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::create_dir_all(root.join("thread-writer-locks")).unwrap();
        Store { root, day }
    }

    fn sessions_dir(&self) -> PathBuf {
        self.root.join("sessions")
    }

    fn locks_dir(&self) -> PathBuf {
        self.root.join("thread-writer-locks")
    }

    fn options(&self) -> CodexSessionsOptions {
        CodexSessionsOptions::new(self.sessions_dir(), self.locks_dir())
    }

    fn put(&self, name: &str, fixture_name: &str) -> PathBuf {
        put_in(&self.day, name, fixture_name)
    }

    /// The compressed fixture, copied byte for byte: it is not text.
    fn put_compressed(&self, name: &str) {
        std::fs::copy(
            support::fixtures_dir()
                .join("codex")
                .join("rollout-compressed.jsonl.zst"),
            self.day.join(name),
        )
        .unwrap();
    }

    fn lock(&self, thread_id: &str) {
        std::fs::write(self.locks_dir().join(format!("{thread_id}.lock")), "").unwrap();
    }
}

fn put_in(dir: &Path, name: &str, fixture_name: &str) -> PathBuf {
    let file = dir.join(name);
    std::fs::write(&file, fixture(fixture_name)).unwrap();
    file
}

fn rollout_name(thread: &str) -> String {
    format!("rollout-2026-09-09T04-00-00-{thread}.jsonl")
}

fn wall_clock() -> f64 {
    nazar_core::js::system_time_ms(SystemTime::now())
}

fn task_on() -> ExtractOptions {
    ExtractOptions { task_text: true }
}

/* ---- one rollout ------------------------------------------------- */

#[test]
fn a_finished_rollout_reads_as_a_closed_turn_with_its_tools_counted() {
    let store = Store::new();
    let file = store.put(&rollout_name(THREAD), "rollout-closed.jsonl");
    let mut rollout = CodexRollout::new(file, task_on());
    rollout.read();
    let facts = rollout.facts();
    assert_eq!(facts.thread_id.as_deref(), Some(THREAD));
    assert_eq!(facts.cwd.as_deref(), Some("/proj/demo"));
    assert_eq!(facts.model.as_deref(), Some("gpt-0-demo"));
    assert_eq!(facts.effort.as_deref(), Some("high"));
    assert_eq!(facts.open_turns, 0, "every turn in this file was completed");
    assert!(facts.saw_turn);
    assert_eq!(facts.tool_calls, 1);
    assert_eq!(
        facts.current_tool, None,
        "nothing is running: the call got its output"
    );
    assert_eq!(facts.task.as_deref(), Some("task placeholder"));
}

#[test]
fn an_unfinished_rollout_keeps_its_turn_open_and_names_the_tool_still_out() {
    let store = Store::new();
    let file = store.put(&rollout_name(THREAD), "rollout-open.jsonl");
    let mut rollout = CodexRollout::new(file, task_on());
    rollout.read();
    let facts = rollout.facts();
    assert_eq!(facts.open_turns, 1);
    assert_eq!(facts.tool_calls, 3);
    assert_eq!(
        facts.current_tool.as_deref(),
        Some("exec"),
        "the third call never got its output"
    );
    assert_eq!(facts.task.as_deref(), Some("second task placeholder"));
}

#[test]
fn an_mcp_call_sharpens_the_tool_name_from_exec_to_what_actually_ran() {
    let store = Store::new();
    let file = store.day.join(rollout_name(THREAD));
    let text = fixture("rollout-open.jsonl");
    let lines: Vec<&str> = text.split('\n').filter(|l| !l.is_empty()).collect();
    let upto = lines
        .iter()
        .position(|line| line.contains("McpToolCall"))
        .unwrap();
    std::fs::write(&file, format!("{}\n", lines[..=upto].join("\n"))).unwrap();

    let mut rollout = CodexRollout::new(file, ExtractOptions::default());
    rollout.read();
    assert_eq!(rollout.facts().current_tool.as_deref(), Some("search"));
}

#[test]
fn a_rollout_is_read_once_appending_costs_only_the_appended_bytes() {
    let store = Store::new();
    let file = store.put(&rollout_name(THREAD), "rollout-closed.jsonl");
    let mut rollout = CodexRollout::new(&file, ExtractOptions::default());
    rollout.read();
    let first = rollout.bytes_read();
    assert!(first > 0);

    rollout.read();
    assert_eq!(
        rollout.bytes_read(),
        first,
        "a second pass over an unchanged file reads nothing"
    );

    let line = format!(
        "{}\n",
        serde_json::json!({
            "timestamp": "2026-09-09T04:10:00.000Z",
            "type": "event_msg",
            "payload": { "type": "task_started", "turn_id": "later" },
        })
    );
    std::fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .unwrap()
        .write_all(line.as_bytes())
        .unwrap();
    rollout.read();
    assert_eq!(rollout.bytes_read(), first + line.len() as u64);
    assert_eq!(rollout.facts().open_turns, 1, "the appended turn is open");
}

/* ---- the store --------------------------------------------------- */

#[test]
fn a_locked_thread_is_alive_an_unlocked_quiet_one_is_unknown_and_then_gone() {
    let store = Store::new();
    store.put(&rollout_name(THREAD), "rollout-open.jsonl");
    store.lock(THREAD);

    // The clock sits on the file's timeline: the silence window is measured against the
    // rollout's real mtime.
    let mut codex = CodexSessions::new(CodexSessionsOptions {
        silence_ms: 1000.0,
        ..store.options()
    });
    codex.refresh_at(wall_clock());

    let snapshot = codex.snapshot();
    let session = &snapshot[0].session;
    assert_eq!(session.provider, Provider::Codex);
    assert_eq!(session.id, THREAD);
    assert_eq!(session.pid, NO_PID, "a rollout names no process");
    assert_eq!(
        session.state,
        SessionState::Alive,
        "the lock is the whole of alive"
    );
    assert_eq!(session.status, SessionStatus::Busy, "a turn is open");
    assert_eq!(session.cwd.as_deref(), Some("/proj/demo"));
    assert_eq!(session.model.as_deref(), Some("gpt-0-demo"));
    assert_eq!(snapshot[0].tool_calls, Some(3));
    assert_eq!(session.current_tool.as_deref(), Some("exec"));
    assert!(
        session.agents.is_empty(),
        "a Codex thread never nests another one"
    );

    // Release the lock. The file has not been appended to for longer than the silence
    // window, so the thread is `unknown` for one window and then gone.
    std::fs::remove_file(store.locks_dir().join(format!("{THREAD}.lock"))).unwrap();
    codex.refresh_at(wall_clock() + 5000.0);
    assert_eq!(
        codex.snapshot()[0].session.state,
        SessionState::Unknown,
        "never promoted back to alive"
    );

    codex.refresh_at(wall_clock() + 20_000.0);
    assert!(
        codex.snapshot().is_empty(),
        "one window of \"we no longer know\", then dropped"
    );
}

#[test]
fn a_closed_rollout_is_idle_and_never_waiting() {
    let store = Store::new();
    store.put(&rollout_name(THREAD), "rollout-closed.jsonl");
    store.lock(THREAD);
    let mut codex = CodexSessions::new(store.options());
    codex.refresh_at(NOW);
    let snapshot = codex.snapshot();
    assert_eq!(snapshot[0].session.status, SessionStatus::Idle);
    assert_ne!(snapshot[0].session.status, SessionStatus::Waiting);
    assert_eq!(snapshot[0].session.waiting_for, None);
}

#[test]
fn a_spawned_thread_is_a_card_of_its_own_beside_its_parent() {
    let store = Store::new();
    store.put(&rollout_name(THREAD), "rollout-open.jsonl");
    store.put(
        &format!("rollout-2026-09-09T04-00-01-{THREAD}_{CHILD}.jsonl"),
        "rollout-subagent.jsonl",
    );
    store.lock(THREAD);
    store.lock(CHILD);
    let mut codex = CodexSessions::new(store.options());
    codex.refresh_at(NOW);
    let mut ids: Vec<String> = codex
        .snapshot()
        .iter()
        .map(|s| s.session.id.clone())
        .collect();
    ids.sort();
    assert_eq!(ids, [THREAD, CHILD]);
    for session in codex.snapshot() {
        assert!(session.session.agents.is_empty(), "siblings, not children");
    }
}

#[test]
fn a_rollout_that_was_already_cold_when_it_was_first_seen_gets_no_card() {
    let store = Store::new();
    store.put(&rollout_name(THREAD), "rollout-closed.jsonl");
    let mut codex = CodexSessions::new(CodexSessionsOptions {
        silence_ms: 0.0,
        ..store.options()
    });
    codex.refresh_at(wall_clock() + 3_600_000.0);
    assert!(
        codex.snapshot().is_empty(),
        "a finished thread is history, not a card"
    );
    assert_eq!(
        codex.scan().rollouts,
        1,
        "it is still listed; it is just not drawn"
    );
}

#[test]
fn a_machine_with_no_codex_reports_not_installed_rather_than_failing() {
    let root = TempDir::new("codex");
    let (scan, sessions) = read_codex_store(
        CodexSessionsOptions::new(root.join("sessions"), root.join("thread-writer-locks")),
        NOW,
    );
    assert!(!scan.configured);
    assert!(!scan.locks_configured);
    assert_eq!(scan.rollouts, 0);
    assert!(sessions.is_empty());
}

#[test]
fn the_scan_counts_what_doctor_prints() {
    let store = Store::new();
    store.put(&rollout_name(THREAD), "rollout-open.jsonl");
    store.put(
        &format!("rollout-2026-09-09T04-00-01-{CHILD}.jsonl"),
        "rollout-closed.jsonl",
    );
    store.lock(THREAD);
    // Codex's own global lock is not a thread and must not be counted as one.
    std::fs::write(store.locks_dir().join(".coordination.lock"), "").unwrap();

    let (scan, _) = read_codex_store(store.options(), NOW);
    assert!(scan.configured);
    assert!(scan.locks_configured);
    assert_eq!(scan.rollouts, 2);
    assert_eq!(scan.locks, 1);
    assert_eq!(scan.warnings, 0);
    assert_eq!(scan.compressed, 0);
}

#[test]
fn n_wp_l6_a_compressed_rollout_is_no_session_and_is_not_counted_as_nothing_either() {
    let store = Store::new();
    store.put(&rollout_name(THREAD), "rollout-open.jsonl");
    store.lock(THREAD);
    store.put_compressed(&format!(
        "rollout-2026-09-01T04-00-00-{CHILD}{CODEX_ROLLOUT_COMPRESSED_SUFFIX}"
    ));

    let mut codex = CodexSessions::new(store.options());
    codex.refresh_at(NOW);
    let ids: Vec<String> = codex
        .snapshot()
        .iter()
        .map(|s| s.session.id.clone())
        .collect();
    assert_eq!(
        ids,
        [THREAD],
        "the plain rollout is a card and the compressed one is not"
    );
    let scan = codex.scan();
    assert_eq!(
        scan.rollouts, 1,
        "a compressed file is not a rollout this reader listed"
    );
    assert_eq!(
        scan.compressed, 1,
        "but it is counted, so the report can say why"
    );
    assert_eq!(scan.warnings, 0, "and it is not an error");
}

#[test]
fn n_wp_l6_a_store_of_nothing_but_compressed_rollouts_is_not_reported_as_empty() {
    let store = Store::new();
    store.put_compressed(&format!("rollout-2026-09-01T04-00-00-{THREAD}.jsonl.zst"));
    store.put_compressed(&format!("rollout-2026-09-01T05-00-00-{CHILD}.jsonl.zst"));
    let (scan, _) = read_codex_store(store.options(), NOW);
    assert!(
        scan.configured,
        "Codex is installed; the store is right there"
    );
    assert_eq!(scan.rollouts, 0);
    assert_eq!(scan.compressed, 2);
}

#[test]
fn a_file_with_no_session_meta_yet_produces_no_card() {
    let store = Store::new();
    std::fs::write(
        store.day.join("rollout-2026-09-09T04-00-00-nothing.jsonl"),
        "",
    )
    .unwrap();
    let mut codex = CodexSessions::new(store.options());
    codex.refresh_at(NOW);
    assert!(codex.snapshot().is_empty());
    assert_eq!(
        codex.scan().rollouts,
        1,
        "the file is listed, it just says nothing yet"
    );
}

#[test]
fn a_stray_file_in_the_date_tree_does_not_break_the_pass() {
    let store = Store::new();
    std::fs::write(store.sessions_dir().join("notes.txt"), "x").unwrap();
    store.put(&rollout_name(THREAD), "rollout-open.jsonl");
    store.lock(THREAD);
    let mut codex = CodexSessions::new(store.options());
    codex.refresh_at(wall_clock());
    assert_eq!(codex.snapshot().len(), 1, "the readable half is still read");
    assert!(codex.scan().configured);
}

#[test]
fn the_day_walk_is_bounded_newest_first() {
    let store = Store::new();
    for day in 1..=10 {
        let dir = store
            .sessions_dir()
            .join("2026")
            .join("09")
            .join(format!("{day:02}"));
        std::fs::create_dir_all(&dir).unwrap();
        put_in(
            &dir,
            &format!("rollout-2026-09-01T04-00-00-{THREAD}.jsonl"),
            "rollout-closed.jsonl",
        );
    }
    let mut codex = CodexSessions::new(CodexSessionsOptions {
        days: 3,
        ..store.options()
    });
    codex.refresh_at(NOW);
    assert_eq!(codex.scan().rollouts, 3, "three days back, not ten");
}

/* ---- beyond the TypeScript suite --------------------------------- */

#[test]
fn a_codex_session_reaches_the_canvas_as_state_ts_built_its_view() {
    let store = Store::new();
    store.put(&rollout_name(THREAD), "rollout-open.jsonl");
    store.lock(THREAD);
    let mut codex = CodexSessions::new(store.options());
    let changes = codex.subscribe();
    assert!(codex.refresh_at(NOW), "the first pass is a change");
    assert!(
        !codex.refresh_at(NOW + 1.0),
        "lastSeenAt alone is not a change"
    );
    assert_eq!(changes.try_iter().count(), 1);

    let view = codex.snapshot()[0].to_view();
    assert!(view.tree_read);
    assert!(view.roots.is_empty() && view.orphans.is_empty());
    assert_eq!(view.transcript_at, view.session.last_write_at);
    assert_eq!(view.tool_calls, Some(3));
    assert_eq!(view.session.last_seen_at, NOW + 1.0);
    assert_eq!(view.session.kind.as_deref(), Some("exec"));
    assert_eq!(view.session.task, None, "task text is off unless asked");
    assert_eq!(codex.shared().lock().unwrap().len(), 1);
}

#[test]
fn a_truncated_rollout_starts_over_and_keeps_no_stale_facts() {
    let store = Store::new();
    let file = store.put(&rollout_name(THREAD), "rollout-open.jsonl");
    let mut rollout = CodexRollout::new(&file, ExtractOptions::default());
    rollout.read();
    assert_eq!(rollout.facts().tool_calls, 3);
    let text = fixture("rollout-open.jsonl");
    let first = text.split('\n').next().unwrap();
    std::fs::write(&file, format!("{first}\n")).unwrap();
    let read = rollout.read();
    assert!(read.changed);
    let facts = rollout.facts();
    assert_eq!(facts.tool_calls, 0);
    assert!(!facts.saw_turn);
    assert_eq!(facts.thread_id.as_deref(), Some(THREAD));
}
