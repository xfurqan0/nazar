//! `packages/core/test/history.test.ts`, test for test under the same names, over a
//! temporary transcript store built from the shipped fixtures. The real
//! `~/.claude/projects` is never listed, opened or written here.
//!
//! Two properties get most of the weight: **a listing opens nothing** (the read counters are
//! asserted, not the timing) and **the cache is bounded and keyed on the files**.

mod support;

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use nazar_core::history::{HistoryListOptions, HistoryScanner, HistoryScannerOptions};
use nazar_core::model::AgentState;
use nazar_core::poll::{Clock, ManualClock, SystemClock};
use nazar_core::project_slug::{Platform, project_slug_for};
use nazar_core::session_tree::{SessionTreeOptions, SessionTreeWatcher};
use nazar_core::transcript_tailer::{TailerOptions, TranscriptTailer};
use support::{TempDir, fixtures_dir};

const SESSIONS: [&str; 3] = [
    "00000000-0000-4000-8000-000000000005",
    "00000000-0000-4000-8000-000000000006",
    "00000000-0000-4000-8000-000000000007",
];
const HOME: &str = "C:\\Users\\nobody";

fn set_mtime(path: &Path, time: SystemTime) {
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(time)
        .unwrap();
}

fn append(path: &Path, text: &str) {
    let mut file = OpenOptions::new().append(true).open(path).unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

/// Three sessions across two projects. The first has a `subagents/` directory with three
/// meta files and one agent transcript; the other two are bare.
struct Store {
    root: TempDir,
    alpha: PathBuf,
    beta: PathBuf,
}

fn store() -> Store {
    let root = TempDir::new("history");
    let alpha = root.join("C--proj-alpha");
    let beta = root.join("C--proj-beta");
    fs::create_dir_all(&alpha).unwrap();
    fs::create_dir_all(&beta).unwrap();
    let fixtures = fixtures_dir();
    fs::copy(
        fixtures.join("subagents").join("parent-slice.jsonl"),
        alpha.join(format!("{}.jsonl", SESSIONS[0])),
    )
    .unwrap();
    fs::copy(
        fixtures.join("transcript-slice.jsonl"),
        alpha.join(format!("{}.jsonl", SESSIONS[1])),
    )
    .unwrap();
    fs::copy(
        fixtures.join("transcript-slice.jsonl"),
        beta.join(format!("{}.jsonl", SESSIONS[2])),
    )
    .unwrap();
    let subagents = alpha.join(SESSIONS[0]).join("subagents");
    fs::create_dir_all(&subagents).unwrap();
    for id in [
        "a0000000000000005",
        "a0000000000000006",
        "a0000000000000007",
    ] {
        let name = format!("agent-{id}.meta.json");
        fs::copy(
            fixtures.join("subagents").join(&name),
            subagents.join(&name),
        )
        .unwrap();
    }
    fs::copy(
        fixtures
            .join("subagents")
            .join("agent-a0000000000000006.jsonl"),
        subagents.join("agent-a0000000000000006.jsonl"),
    )
    .unwrap();

    // Distinct, old mtimes: the listing sorts by last write, and none of these is live.
    let yesterday = SystemTime::now() - Duration::from_secs(24 * 3600);
    set_mtime(&alpha.join(format!("{}.jsonl", SESSIONS[0])), yesterday);
    set_mtime(
        &alpha.join(format!("{}.jsonl", SESSIONS[1])),
        yesterday - Duration::from_secs(3600),
    );
    set_mtime(
        &beta.join(format!("{}.jsonl", SESSIONS[2])),
        yesterday - Duration::from_secs(7200),
    );
    Store { root, alpha, beta }
}

fn options(root: &Path) -> HistoryScannerOptions {
    HistoryScannerOptions {
        index_ttl_ms: 0.0,
        platform: Platform::Windows,
        ..HistoryScannerOptions::new(root, HOME, Arc::new(SystemClock))
    }
}

fn scanner(root: &Path) -> HistoryScanner {
    HistoryScanner::new(options(root))
}

fn all() -> HistoryListOptions {
    HistoryListOptions::default()
}

#[test]
fn a_listing_finds_every_session_newest_write_first_and_opens_no_transcript() {
    let store = store();
    let mut scan = scanner(store.root.path());
    let page = scan.list(&all());

    assert_eq!(page.total, 3);
    assert_eq!(
        page.sessions
            .iter()
            .map(|s| s.session_id.as_str())
            .collect::<Vec<_>>(),
        SESSIONS
    );
    assert_eq!(page.projects, ["C--proj-alpha", "C--proj-beta"]);
    assert_eq!(
        scan.stats().file_reads,
        0,
        "a listing must not open a transcript"
    );
    assert_eq!(scan.stats().parses, 0);
    assert!(scan.stats().stats >= 3, "it does stat each transcript");

    let first = &page.sessions[0];
    assert_eq!(
        first.agent_count,
        Some(3),
        "counted from the directory listing alone"
    );
    assert!(!first.hydrated);
    assert_eq!(
        first.model, None,
        "a model can only come from inside the file"
    );
    assert_eq!(first.tokens, None, "and so can a token count");
    assert!(first.transcript_bytes > 0);
    assert_eq!(
        page.sessions[1].agent_count, None,
        "no subagents directory, no count"
    );
}

#[test]
fn a_project_directory_that_holds_no_transcript_a_slug_with_a_hex_suffix_adds_nothing_and_warns_of_nothing()
 {
    let store = store();
    let odd = store.root.join("C--work-vault.0123456789abcdef");
    fs::create_dir_all(odd.join("connector-downloads")).unwrap();
    fs::write(
        odd.join("connector-downloads").join("download.bin"),
        "not a transcript",
    )
    .unwrap();

    let mut scan = scanner(store.root.path());
    let page = scan.list(&all());
    assert_eq!(page.total, 3);
    assert_eq!(page.projects, ["C--proj-alpha", "C--proj-beta"]);
    assert_eq!(page.warnings, 0);
    assert_eq!(scan.stats().file_reads, 0);
    let mut ids = scan.ids().session_ids;
    ids.sort();
    assert_eq!(ids, SESSIONS);
    assert!(
        scan.open("connector-downloads").is_none(),
        "its subdirectory is not a session"
    );
}

#[test]
fn opening_one_session_parses_that_session_and_nothing_else() {
    let store = store();
    let mut scan = scanner(store.root.path());
    scan.list(&all());
    let history = scan.open(SESSIONS[0]).unwrap();

    assert_eq!(history.agent_count, 3);
    assert_eq!(scan.stats().parses, 1);
    assert_eq!(
        scan.stats().file_reads,
        2,
        "the session transcript plus the one agent transcript that exists"
    );
    assert!(
        history
            .agents
            .iter()
            .all(|agent| agent.state == AgentState::Done)
    );
    for agent in &history.agents {
        assert!(
            agent.done_signal.is_some(),
            "{} is done for no stated reason",
            agent.id
        );
    }
    let tokens = |i, o, r, w| nazar_core::model::SessionTokens {
        input: Some(i),
        output: Some(o),
        cache_read: Some(r),
        cache_write: Some(w),
    };
    assert_eq!(
        history.tokens,
        Some(tokens(663.0, 17371.0, 1_100_486.0, 21031.0))
    );
    assert_eq!(
        history.tree_tokens,
        Some(tokens(675.0, 18471.0, 1_325_013.0, 42622.0))
    );
    assert_eq!(history.model.as_deref(), Some("claude-fable-5-1"));
    assert!(history.duration_ms.unwrap_or(0.0) > 0.0);
    let (first, last) = (
        history.first_write_at.unwrap(),
        history.last_write_at.unwrap(),
    );
    assert!(first < last);
    assert_eq!(
        history.cwd, None,
        "history never learns a working directory"
    );
}

#[test]
fn a_second_open_of_an_unchanged_session_is_served_from_the_cache() {
    let store = store();
    let mut scan = scanner(store.root.path());
    let first = scan.open(SESSIONS[0]).unwrap();
    let reads = scan.stats().file_reads;
    let second = scan.open(SESSIONS[0]).unwrap();
    assert_eq!(
        scan.stats().file_reads,
        reads,
        "nothing was opened the second time"
    );
    assert_eq!(scan.stats().cache_hits, 1);
    assert!(
        Arc::ptr_eq(&first, &second),
        "the same object, not a re-parse"
    );

    let page = scan.list(&all());
    let row = page
        .sessions
        .iter()
        .find(|s| s.session_id == SESSIONS[0])
        .unwrap();
    assert!(row.hydrated);
    assert_eq!(row.model.as_deref(), Some("claude-fable-5-1"));
    assert_eq!(row.tokens, first.tokens);
}

#[test]
fn a_transcript_that_grew_since_the_parse_is_read_again_not_served_stale() {
    let store = store();
    let mut scan = scanner(store.root.path());
    let before = scan.open(SESSIONS[1]).unwrap();
    append(
        &store.alpha.join(format!("{}.jsonl", SESSIONS[1])),
        &format!(
            "{}\n",
            serde_json::json!({
                "type": "assistant",
                "timestamp": "2026-09-07T12:00:00.000Z",
                "requestId": "req_000000000000000000009999",
                "message": { "id": "msg_000000000000000000009999", "model": "claude-opus-5", "role": "assistant", "usage": { "output_tokens": 4242 } },
            })
        ),
    );
    let after = scan.open(SESSIONS[1]).unwrap();
    assert_eq!(scan.stats().parses, 2, "the changed file was parsed again");
    let out = |h: &nazar_core::model::History| h.tokens.and_then(|t| t.output).unwrap_or(0.0);
    assert_eq!(out(&after) - out(&before), 4242.0);
}

#[test]
fn the_cache_drops_its_least_recently_used_session_past_the_limit() {
    let store = store();
    let mut scan = HistoryScanner::new(HistoryScannerOptions {
        cache_limit: 2,
        ..options(store.root.path())
    });
    scan.open(SESSIONS[0]);
    scan.open(SESSIONS[1]);
    assert_eq!(scan.stats().cache_size, 2);
    assert_eq!(scan.stats().evictions, 0);

    // Touch the first again so the second becomes the coldest.
    scan.open(SESSIONS[0]);
    assert_eq!(scan.stats().cache_hits, 1);

    scan.open(SESSIONS[2]);
    assert_eq!(scan.stats().cache_size, 2);
    assert_eq!(scan.stats().evictions, 1);

    let parses = scan.stats().parses;
    scan.open(SESSIONS[0]);
    assert_eq!(
        scan.stats().parses,
        parses,
        "the recently used session survived"
    );
    scan.open(SESSIONS[1]);
    assert_eq!(
        scan.stats().parses,
        parses + 1,
        "the evicted one had to be read again"
    );
}

#[test]
fn a_session_id_nobody_has_is_undefined_rather_than_an_error() {
    let store = store();
    let mut scan = scanner(store.root.path());
    assert!(scan.open("00000000-0000-4000-8000-00000000dead").is_none());
    assert!(scan.open("../../../etc/passwd").is_none());
}

#[test]
fn a_transcript_store_that_does_not_exist_is_an_empty_listing_not_a_throw() {
    let mut scan = HistoryScanner::new(HistoryScannerOptions::new(
        std::env::temp_dir().join("nazar-history-absent-directory"),
        HOME,
        Arc::new(SystemClock),
    ));
    let page = scan.list(&all());
    assert_eq!(page.total, 0);
    assert!(page.sessions.is_empty());
    assert_eq!(
        page.warnings, 0,
        "a fresh machine has no project store, which is not a warning"
    );
}

#[test]
fn pagination_walks_the_whole_listing_exactly_once() {
    let store = store();
    let mut scan = scanner(store.root.path());
    let first = scan.list(&HistoryListOptions {
        limit: Some(2),
        ..all()
    });
    assert_eq!(first.sessions.len(), 2);
    assert_eq!(first.next_offset, Some(2));

    let second = scan.list(&HistoryListOptions {
        limit: Some(2),
        offset: Some(2),
        ..all()
    });
    assert_eq!(second.sessions.len(), 1);
    assert_eq!(second.next_offset, None);
    assert_eq!(second.sessions[0].session_id, SESSIONS[2]);

    let filtered = scan.list(&HistoryListOptions {
        project: Some("C--proj-beta".into()),
        ..all()
    });
    assert_eq!(filtered.total, 1);
    assert_eq!(filtered.sessions[0].session_id, SESSIONS[2]);
    let _ = &store.beta;
}

#[test]
fn the_home_directory_is_collapsed_to_tilde_so_a_project_label_carries_no_account_name() {
    let root = TempDir::new("history-home");
    let home = "C:\\Users\\somebody";
    let slug = format!("{}-code-thing", project_slug_for(home, Platform::Windows));
    fs::create_dir_all(root.join(&slug)).unwrap();
    fs::write(root.join(&slug).join(format!("{}.jsonl", SESSIONS[0])), "").unwrap();

    let mut scan = HistoryScanner::new(HistoryScannerOptions {
        home: home.into(),
        ..options(root.path())
    });
    let page = scan.list(&all());
    assert_eq!(page.sessions[0].project, "~/code-thing");
    assert!(!page.sessions[0].project.contains("somebody"));
}

/// A session closed yesterday opens with exactly the numbers the live watcher counted for
/// the same files: one parser, so the two cannot drift.
#[test]
fn a_session_closed_yesterday_opens_with_the_same_totals_the_live_path_counted() {
    let store = store();
    let mut watcher = SessionTreeWatcher::new(SessionTreeOptions {
        watch: false,
        ..SessionTreeOptions::new(SESSIONS[0], &store.alpha)
    });
    watcher.refresh(SystemClock.now_ms());
    let live = watcher.snapshot().clone();

    let frozen = scanner(store.root.path()).open(SESSIONS[0]).unwrap();
    assert_eq!(
        frozen.tokens,
        live.session_tokens(),
        "session totals disagree"
    );
    assert_eq!(
        frozen.tree_tokens,
        live.tree_session_tokens(),
        "tree totals disagree"
    );
    assert_eq!(frozen.model, live.model);
    assert_eq!(frozen.effort, live.effort);
    assert_eq!(frozen.tool_calls, live.tool_calls);
    assert_eq!(frozen.dedupe_fallbacks, live.dedupe_fallbacks);
    assert_eq!(frozen.agent_count, live.agents.len() as u64);
    for agent in &frozen.agents {
        let same = live
            .agents
            .iter()
            .find(|a| a.id == agent.id)
            .expect("in the live tree");
        assert_eq!(
            agent.tokens, same.tokens,
            "{} token totals disagree",
            agent.id
        );
        assert_eq!(agent.tool_calls, same.tool_calls);
        assert_eq!(agent.spawn_depth, same.spawn_depth);
        assert_eq!(agent.model_id, same.model_id);
    }
    assert!(
        frozen
            .agents
            .iter()
            .all(|agent| agent.state == AgentState::Done)
    );
}

#[test]
fn the_same_file_read_in_slices_equals_the_same_file_read_whole() {
    let store = store();
    let file = store.alpha.join(format!("{}.jsonl", SESSIONS[0]));
    let whole = TranscriptTailer::new(&file, TailerOptions::default()).read();
    let mut sliced = Vec::new();
    let mut tailer = TranscriptTailer::new(
        &file,
        TailerOptions {
            max_bytes_per_read: Some(512),
            ..TailerOptions::default()
        },
    );
    loop {
        let result = tailer.read();
        sliced.extend(result.lines);
        if result.bytes_read == 0 {
            break;
        }
    }
    assert_eq!(sliced, whole.lines);
}

#[test]
fn a_listing_is_reused_inside_its_ttl_and_rebuilt_after_it() {
    let store = store();
    let clock = Arc::new(ManualClock::new(1_000_000.0));
    let mut scan = HistoryScanner::new(HistoryScannerOptions {
        index_ttl_ms: 2000.0,
        ..HistoryScannerOptions::new(store.root.path(), HOME, clock.clone())
    });
    scan.list(&all());
    scan.list(&all());
    assert_eq!(
        scan.stats().walks,
        1,
        "a second listing inside the TTL reuses the walk"
    );
    clock.advance(3000.0);
    scan.list(&all());
    assert_eq!(scan.stats().walks, 2);
}

/* ---- N-WP20: the totals a session's subagents own ----------------------- */

fn usage_line(id: &str, out: u32) -> String {
    format!(
        "{}\n",
        serde_json::json!({
            "type": "assistant",
            "timestamp": "2026-09-01T00:00:00Z",
            "requestId": format!("req-{id}"),
            "message": { "id": id, "model": "test-model", "usage": { "input_tokens": 1, "output_tokens": out } },
        })
    )
}

struct TreeStore {
    root: TempDir,
    agent_file: PathBuf,
}

fn tree_store() -> TreeStore {
    let root = TempDir::new("history-tree");
    let project = root.join("C--proj-tree");
    let subagents = project.join(SESSIONS[0]).join("subagents");
    fs::create_dir_all(&subagents).unwrap();
    fs::write(
        project.join(format!("{}.jsonl", SESSIONS[0])),
        usage_line("parent", 1),
    )
    .unwrap();
    fs::write(
        subagents.join("agent-child.meta.json"),
        r#"{"agentType":"general-purpose","model":"opus","spawnDepth":1}"#,
    )
    .unwrap();
    let agent_file = subagents.join("agent-child.jsonl");
    fs::write(&agent_file, usage_line("child-1", 10)).unwrap();
    TreeStore { root, agent_file }
}

fn tree_out(history: &nazar_core::model::History) -> Option<f64> {
    history.tree_tokens.and_then(|t| t.output)
}

#[test]
fn n_wp20_a_subagent_gaining_a_line_invalidates_the_cached_tree_total() {
    let store = tree_store();
    let mut scan = scanner(store.root.path());
    let before = scan.open(SESSIONS[0]).unwrap();
    assert_eq!(
        tree_out(&before),
        Some(11.0),
        "1 from the session, 10 from its subagent"
    );
    let parses = scan.stats().parses;

    append(&store.agent_file, &usage_line("child-2", 20));
    let after = scan.open(SESSIONS[0]).unwrap();
    assert_eq!(
        tree_out(&after),
        Some(31.0),
        "the appended subagent line is counted"
    );
    assert_eq!(
        scan.stats().parses,
        parses + 1,
        "the tree really was read again"
    );

    let mut fresh = scanner(store.root.path());
    assert_eq!(tree_out(&fresh.open(SESSIONS[0]).unwrap()), Some(31.0));
}

#[test]
fn n_wp20_an_unchanged_tree_is_still_answered_from_the_cache() {
    let store = tree_store();
    let mut scan = scanner(store.root.path());
    scan.open(SESSIONS[0]);
    let (parses, reads) = (scan.stats().parses, scan.stats().file_reads);
    scan.open(SESSIONS[0]);
    scan.open(SESSIONS[0]);
    assert_eq!(scan.stats().parses, parses, "nothing was parsed twice");
    assert_eq!(
        scan.stats().file_reads,
        reads,
        "and no file was opened again"
    );
    assert_eq!(scan.stats().cache_hits, 2);
}

#[test]
fn n_wp20_a_new_subagent_appearing_also_invalidates_the_total() {
    let store = tree_store();
    let mut scan = scanner(store.root.path());
    assert_eq!(tree_out(&scan.open(SESSIONS[0]).unwrap()), Some(11.0));

    let subagents = store.agent_file.parent().unwrap();
    fs::write(
        subagents.join("agent-second.meta.json"),
        r#"{"agentType":"general-purpose","model":"opus","spawnDepth":1}"#,
    )
    .unwrap();
    fs::write(
        subagents.join("agent-second.jsonl"),
        usage_line("second-1", 5),
    )
    .unwrap();
    let after = scan.open(SESSIONS[0]).unwrap();
    assert_eq!(
        tree_out(&after),
        Some(16.0),
        "the new subagent is in the total"
    );
    assert_eq!(after.agent_count, 2);
}

#[test]
fn n_wp20_ids_answers_for_the_whole_store_past_any_page_boundary() {
    let root = TempDir::new("history-ids");
    let project = root.join("C--proj-many");
    fs::create_dir_all(&project).unwrap();
    for index in 0..201 {
        fs::write(
            project.join(format!("session-{index:03}.jsonl")),
            usage_line("parent", 1),
        )
        .unwrap();
    }
    let mut scan = scanner(root.path());
    let page = scan.list(&HistoryListOptions {
        limit: Some(200),
        ..all()
    });
    assert_eq!(page.total, 201);
    assert_eq!(page.sessions.len(), 200, "a page is still a page");
    assert_eq!(page.next_offset, Some(200));

    let ids = scan.ids();
    assert_eq!(ids.total, 201);
    assert_eq!(ids.session_ids.len(), 201, "the sweep is not paged");
    let unique: std::collections::HashSet<&String> = ids.session_ids.iter().collect();
    assert_eq!(unique.len(), 201, "and carries no duplicates");

    let shown: std::collections::HashSet<&str> = page
        .sessions
        .iter()
        .map(|s| s.session_id.as_str())
        .collect();
    let omitted: Vec<&String> = ids
        .session_ids
        .iter()
        .filter(|id| !shown.contains(id.as_str()))
        .collect();
    assert_eq!(omitted.len(), 1);
    let missing = omitted[0].clone();
    assert!(
        scan.open(&missing).is_some(),
        "the session the old prune forgot is still on disk"
    );

    let reads = scan.stats().file_reads;
    scan.ids();
    assert_eq!(scan.stats().file_reads, reads, "the sweep opens nothing");
}
