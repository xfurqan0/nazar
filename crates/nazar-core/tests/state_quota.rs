//! `packages/core/test/state-quota.test.ts`, test for test under the same names.
//!
//! WP3'/WP5: where the two optional sources meet the two mandatory ones. Does a session pick
//! up its own capture's cost and context window? Which effort wins? Does the snapshot carry
//! a quota only when something can fill it? And WP4f: the blank with a reason. Both readers
//! are handed in as shared scans, so nothing depends on what is installed on the machine.

mod support;

use std::sync::Arc;

use nazar_core::limits_file::{LimitsDocument, LimitsScan};
use nazar_core::model::{
    CaptureBlockReason, QuotaProvider, QuotaSource, QuotaWindow, SessionContextWindow,
};
use nazar_core::poll::SystemClock;
use nazar_core::project_settings::{
    CAPTURE_GRACE_MS, ProbeOptions, ProjectStatusLine, ProjectStatusLineProbe,
};
use nazar_core::session_tree::SessionTreeSnapshot;
use nazar_core::statusline_captures::{CaptureScan, StatuslineCapture};
use nazar_core::transcript_stats::TokenTotals;
use support::TempDir;
use support::join::{Harness, NOW, Sources, fake_trees, no_trees, write_session};

/// The transcript half: effort `high`, last written three seconds ago.
fn tree_snapshot(session_id: &str) -> SessionTreeSnapshot {
    let totals = TokenTotals {
        input: 1.0,
        output: 2.0,
        cache_read: 3.0,
        cache_write: 4.0,
    };
    SessionTreeSnapshot {
        session_id: session_id.to_owned(),
        tokens: Some(totals),
        tree_tokens: Some(totals),
        model: Some("claude-opus-5[1m]".to_owned()),
        effort: Some("high".to_owned()),
        tool_calls: Some(7),
        started_at: Some(NOW - 60_000.0),
        last_write_at: Some(NOW - 3_000.0),
        write_age_ms: Some(3_000.0),
        bytes_read: 512,
        files_tailed: 1,
        ..SessionTreeSnapshot::default()
    }
}

fn capture(session_id: &str) -> StatuslineCapture {
    StatuslineCapture {
        session_id: session_id.to_owned(),
        ..StatuslineCapture::default()
    }
}

fn capture_scan(list: Vec<StatuslineCapture>) -> CaptureScan {
    CaptureScan::with_captures(true, list)
}

fn session_at(dir: &TempDir, pid: u32, session_id: &str, cwd: &str, started_at: f64) {
    write_session(
        dir,
        pid,
        &serde_json::json!({
            "pid": pid,
            "sessionId": session_id,
            "cwd": cwd,
            "kind": "interactive",
            "name": format!("session-{pid}"),
            "status": "busy",
            "startedAt": started_at,
            "updatedAt": NOW - 5_000.0,
            "statusUpdatedAt": NOW - 5_000.0,
            "version": "2.1.263",
        }),
    );
}

fn with_session(pid: u32, session_id: &str) -> TempDir {
    let dir = TempDir::new("state-quota");
    session_at(&dir, pid, session_id, "C:/proj/nazar", NOW - 120_000.0);
    dir
}

/// `stateOver(dir, sources)`: a join with the fake tree unless `tree` is false.
fn state_over(dir: &TempDir, sources: Sources, tree: bool) -> Harness {
    let trees = if tree {
        fake_trees(tree_snapshot).0
    } else {
        no_trees().0
    };
    let mut h = Harness::new(dir.path().to_path_buf(), |_| true, None, sources, trees);
    h.start();
    h
}

fn captures(scan: CaptureScan) -> Sources {
    Sources {
        captures: Some(scan),
        ..Sources::default()
    }
}

#[test]
fn a_session_gains_its_own_captures_cost_and_context_window() {
    let dir = with_session(4300, "sess-cap");
    let h = state_over(
        &dir,
        captures(capture_scan(vec![StatuslineCapture {
            captured_at: Some(NOW - 1_000.0),
            cost_usd: Some(9.6),
            context_window: Some(SessionContextWindow {
                used: Some(159_283.0),
                size: Some(1_000_000.0),
                percent: Some(16.0),
            }),
            ..capture("sess-cap")
        }])),
        true,
    );
    let view = &h.state.snapshot().sessions[0];
    assert_eq!(view.session.cost_usd, Some(9.6));
    assert_eq!(
        view.session.context_window,
        Some(SessionContextWindow {
            used: Some(159_283.0),
            size: Some(1_000_000.0),
            percent: Some(16.0),
        })
    );
    assert_eq!(view.session.captured_at, Some(NOW - 1_000.0));
}

#[test]
fn a_session_no_capture_names_keeps_both_fields_absent_never_zero() {
    let dir = with_session(4301, "sess-none");
    let h = state_over(
        &dir,
        captures(capture_scan(vec![StatuslineCapture {
            captured_at: Some(NOW),
            cost_usd: Some(1.0),
            ..capture("someone-else")
        }])),
        true,
    );
    let view = &h.state.snapshot().sessions[0];
    assert_eq!(view.session.cost_usd, None);
    assert_eq!(view.session.context_window, None);
    assert_eq!(view.session.captured_at, None);
}

#[test]
fn effort_the_newer_of_the_capture_and_the_transcript_wins() {
    for (captured_at, expected, why) in [
        (
            NOW - 1_000.0,
            "medium",
            "the capture is newer than the transcript",
        ),
        (
            NOW - 10_000.0,
            "high",
            "the transcript is newer than the capture",
        ),
    ] {
        let dir = with_session(4302, "sess-effort");
        let h = state_over(
            &dir,
            captures(capture_scan(vec![StatuslineCapture {
                captured_at: Some(captured_at),
                effort: Some("medium".to_owned()),
                ..capture("sess-effort")
            }])),
            true,
        );
        assert_eq!(
            h.state.snapshot().sessions[0].session.effort.as_deref(),
            Some(expected),
            "{why}"
        );
    }
}

#[test]
fn with_no_transcript_read_yet_the_capture_is_the_only_answer_on_effort() {
    let dir = with_session(4303, "sess-fresh");
    let h = state_over(
        &dir,
        captures(capture_scan(vec![StatuslineCapture {
            captured_at: Some(NOW - 90_000.0),
            effort: Some("low".to_owned()),
            ..capture("sess-fresh")
        }])),
        false,
    );
    assert_eq!(
        h.state.snapshot().sessions[0].session.effort.as_deref(),
        Some("low")
    );
}

#[test]
fn the_model_stays_the_transcripts_it_is_the_one_that_answered() {
    let dir = with_session(4305, "sess-model");
    let h = state_over(
        &dir,
        captures(capture_scan(vec![StatuslineCapture {
            captured_at: Some(NOW),
            model: Some("Sonnet 5".to_owned()),
            model_id: Some("claude-sonnet-5".to_owned()),
            ..capture("sess-model")
        }])),
        true,
    );
    assert_eq!(
        h.state.snapshot().sessions[0].session.model.as_deref(),
        Some("claude-opus-5[1m]")
    );
}

#[test]
fn no_source_means_no_quota_on_the_snapshot_at_all() {
    let dir = with_session(4304, "sess-quota");
    let h = state_over(&dir, Sources::default(), false);
    assert_eq!(h.state.snapshot().quota, None);
}

#[test]
fn limits_json_fills_the_snapshot_quota_codex_included() {
    let dir = with_session(4306, "sess-tray");
    let window = |key: &str, percent: f64, minutes: f64| QuotaWindow {
        key: key.to_owned(),
        state: "ok".to_owned(),
        percent: Some(percent),
        window_minutes: Some(minutes),
        ..QuotaWindow::default()
    };
    let h = state_over(
        &dir,
        Sources {
            captures: Some(CaptureScan::default()),
            limits: Some(LimitsScan {
                configured: true,
                document: Some(LimitsDocument {
                    schema_version: 1.0,
                    updated_at: Some(NOW - 2_000.0),
                    providers: vec![
                        QuotaProvider {
                            name: "claude".to_owned(),
                            configured: false,
                            ..QuotaProvider::default()
                        },
                        QuotaProvider {
                            name: "codex".to_owned(),
                            configured: true,
                            plan: Some("plus".to_owned()),
                            source: Some("rollout".to_owned()),
                            source_at: Some(NOW - 3_000.0),
                            binding: Some("secondary".to_owned()),
                            windows: vec![
                                window("primary", 54.0, 300.0),
                                window("secondary", 70.0, 10_080.0),
                            ],
                        },
                    ],
                }),
                ..LimitsScan::default()
            }),
            ..Sources::default()
        },
        false,
    );
    let quota = h.state.snapshot().quota.as_ref().expect("a quota");
    assert_eq!(quota.source, QuotaSource::LimitsJson);
    assert_eq!(quota.providers.len(), 2);
    assert_eq!(quota.providers[1].windows.len(), 2);
}

#[test]
fn quota_sources_answers_for_both_readers_even_when_neither_exists() {
    let dir = with_session(4307, "sess-sources");
    let h = state_over(&dir, Sources::default(), false);
    let (limits, captures) = h.state.quota_sources();
    assert!(!limits.configured);
    assert!(!captures.configured);
    assert!(captures.is_empty());
}

/* ---- WP4f: a blank with a reason -------------------------------------- */

/// A probe that has already read, and answers whatever the test says.
fn probe_saying(cwd: &str, overrides: bool) -> Arc<ProjectStatusLineProbe> {
    let file = format!("{cwd}/.claude/settings.json");
    let probe = ProjectStatusLineProbe::new(ProbeOptions {
        read: Some(Arc::new(move |_: &str| {
            Ok(vec![ProjectStatusLine {
                file: file.clone().into(),
                command: None,
                overrides,
            }])
        })),
        clock: Arc::new(SystemClock),
        ..ProbeOptions::default()
    });
    probe.probe(cwd);
    Arc::new(probe)
}

/// An empty capture directory the wrapper *has* written into before.
fn wrapper_installed() -> CaptureScan {
    CaptureScan::with_captures(true, Vec::new())
}

#[derive(Default)]
struct BlockedCase {
    captures: Option<CaptureScan>,
    started_at: Option<f64>,
    overrides: Option<bool>,
}

fn blocked_verdict(pid: u32, case: BlockedCase) -> Option<CaptureBlockReason> {
    let cwd = "C:/proj/overridden";
    let probe = probe_saying(cwd, case.overrides.unwrap_or(true));
    let dir = TempDir::new("state-blocked");
    session_at(
        &dir,
        pid,
        &format!("sess-{pid}"),
        cwd,
        case.started_at.unwrap_or(NOW - 120_000.0),
    );
    let h = state_over(
        &dir,
        Sources {
            captures: case.captures,
            status_lines: Some(probe),
            ..Sources::default()
        },
        false,
    );
    h.state.snapshot().sessions[0].session.capture_blocked_by
}

#[test]
fn a_session_in_an_overriding_project_with_no_capture_says_why() {
    assert_eq!(
        blocked_verdict(
            4400,
            BlockedCase {
                captures: Some(wrapper_installed()),
                ..BlockedCase::default()
            }
        ),
        Some(CaptureBlockReason::ProjectStatusLine)
    );
}

#[test]
fn a_session_that_has_a_capture_says_nothing_whatever_its_project_does() {
    let verdict = blocked_verdict(
        4401,
        BlockedCase {
            captures: Some(capture_scan(vec![StatuslineCapture {
                cost_usd: Some(1.5),
                ..capture("sess-4401")
            }])),
            ..BlockedCase::default()
        },
    );
    assert_eq!(
        verdict, None,
        "the numbers are there; there is nothing to explain"
    );
}

#[test]
fn a_machine_with_no_wrapper_is_not_a_project_problem() {
    assert_eq!(
        blocked_verdict(
            4402,
            BlockedCase {
                captures: Some(CaptureScan::default()),
                ..BlockedCase::default()
            }
        ),
        None
    );
    assert_eq!(
        blocked_verdict(4403, BlockedCase::default()),
        None,
        "nor is a canvas with no reader"
    );
}

#[test]
fn a_young_session_is_given_time_to_have_a_first_redraw() {
    assert_eq!(
        blocked_verdict(
            4404,
            BlockedCase {
                captures: Some(wrapper_installed()),
                started_at: Some(NOW - (CAPTURE_GRACE_MS - 1_000.0)),
                ..BlockedCase::default()
            }
        ),
        None,
        "a wrong explanation is worse than none"
    );
    assert_eq!(
        blocked_verdict(
            4405,
            BlockedCase {
                captures: Some(wrapper_installed()),
                started_at: Some(NOW - (CAPTURE_GRACE_MS + 1_000.0)),
                ..BlockedCase::default()
            }
        ),
        Some(CaptureBlockReason::ProjectStatusLine)
    );
}

#[test]
fn a_project_that_points_its_own_status_line_at_the_wrapper_is_not_blamed() {
    assert_eq!(
        blocked_verdict(
            4406,
            BlockedCase {
                captures: Some(wrapper_installed()),
                overrides: Some(false),
                ..BlockedCase::default()
            }
        ),
        None
    );
}

#[test]
fn an_unread_project_directory_draws_nothing_rather_than_guessing() {
    let dir = TempDir::new("state-blocked");
    session_at(
        &dir,
        4407,
        "sess-4407",
        "C:/proj/never-read",
        NOW - 120_000.0,
    );
    // A probe that has read nothing at all: the first publish after the grace period fires
    // the read, and the *next* one carries the verdict.
    let probe = Arc::new(ProjectStatusLineProbe::new(ProbeOptions {
        read: Some(Arc::new(|_: &str| {
            Ok(vec![ProjectStatusLine {
                file: "x".into(),
                command: None,
                overrides: true,
            }])
        })),
        ..ProbeOptions::default()
    }));
    let mut h = state_over(
        &dir,
        Sources {
            captures: Some(wrapper_installed()),
            status_lines: Some(probe),
            ..Sources::default()
        },
        false,
    );
    assert_eq!(
        h.state.snapshot().sessions[0].session.capture_blocked_by,
        None
    );
    assert_eq!(
        h.state.publish().sessions[0].session.capture_blocked_by,
        Some(CaptureBlockReason::ProjectStatusLine)
    );
}
