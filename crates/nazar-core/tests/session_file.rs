//! The directory half of `packages/core/test/session-file.test.ts`, under the same names.
//!
//! Every test writes into its own temporary directory or reads `fixtures/sessions`. The real
//! sessions directory is never listed here.

mod support;

use std::fs;

use nazar_core::model::SessionStatus;
use nazar_core::session_file::read_sessions_dir;
use support::{TempDir, fixtures_dir};

#[test]
fn a_key_file_sitting_next_to_a_session_file_is_never_opened() {
    let dir = TempDir::new("sessions");
    let secret = "THIS-IS-CREDENTIAL-MATERIAL-AND-NOT-JSON";
    fs::copy(
        fixtures_dir().join("sessions").join("1001.json"),
        dir.join("1001.json"),
    )
    .unwrap();
    fs::write(dir.join(&format!("1001.{}.key", "0".repeat(64))), secret).unwrap();

    let scan = read_sessions_dir(dir.path());
    assert_eq!(scan.entries.len(), 1);
    assert_eq!(scan.entries[0].pid, 1001);
    // Had the key file been opened it would have failed to parse and counted here.
    assert_eq!(scan.warnings, 0);
    assert!(!format!("{scan:?}").contains(secret));
}

#[test]
fn malformed_json_is_skipped_and_counted() {
    let dir = TempDir::new("sessions");
    fs::write(dir.join("1001.json"), r#"{"pid":1001,"status":"busy""#).unwrap();
    fs::write(dir.join("1002.json"), "").unwrap();
    fs::write(dir.join("1003.json"), "[1,2,3]").unwrap();
    fs::write(dir.join("1004.json"), r#"{"pid":1004,"status":"idle"}"#).unwrap();

    let scan = read_sessions_dir(dir.path());
    assert_eq!(scan.warnings, 3);
    assert_eq!(scan.entries.len(), 1);
    assert_eq!(scan.entries[0].pid, 1004);
}

#[test]
fn a_missing_sessions_directory_is_a_normal_state_not_an_error() {
    let scan = read_sessions_dir(&std::env::temp_dir().join("nazar-does-not-exist-4676"));
    assert!(scan.missing_directory);
    assert_eq!(scan.warnings, 0);
    assert!(scan.entries.is_empty());
}

#[test]
fn the_sanitized_fixtures_parse_into_the_fields_the_pinned_table_names() {
    let scan = read_sessions_dir(&fixtures_dir().join("sessions"));
    assert_eq!(scan.warnings, 0);
    assert_eq!(scan.entries.len(), 3);
    let by_pid = |pid: u32| scan.entries.iter().find(|entry| entry.pid == pid).unwrap();

    let busy = by_pid(1001);
    assert_eq!(
        busy.session_id.as_deref(),
        Some("00000000-0000-4000-8000-000000000001")
    );
    assert_eq!(busy.cwd.as_deref(), Some("C:/proj/example"));
    assert_eq!(busy.kind.as_deref(), Some("interactive"));
    assert_eq!(busy.name.as_deref(), Some("session-a"));
    assert_eq!(busy.status, SessionStatus::Busy);
    assert_eq!(busy.version.as_deref(), Some("2.1.263"));
    assert_eq!(busy.started_at, Some(1_788_697_701_170.0));
    assert_eq!(busy.updated_at, Some(1_788_751_348_625.0));
    assert_eq!(busy.status_updated_at, Some(1_788_751_348_625.0));

    // The backslash form real payloads use, JSON-escaped on disk.
    assert_eq!(by_pid(1002).cwd.as_deref(), Some("C:\\proj\\example"));
    assert_eq!(by_pid(1002).status, SessionStatus::Idle);
    // The session file knows a session is waiting; it never says what for.
    assert_eq!(by_pid(1003).status, SessionStatus::Waiting);
}

// Beyond the TypeScript suite.

#[test]
fn a_directory_named_like_a_session_file_is_skipped_silently() {
    let dir = TempDir::new("sessions");
    fs::create_dir(dir.join("1005.json")).unwrap();
    fs::write(dir.join("1006.json"), r#"{"status":"busy"}"#).unwrap();
    let scan = read_sessions_dir(dir.path());
    assert_eq!(scan.warnings, 0);
    assert_eq!(scan.entries.len(), 1);
    assert_eq!(scan.entries[0].pid, 1006);
}
