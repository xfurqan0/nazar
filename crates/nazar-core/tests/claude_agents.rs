//! The four tests of `packages/core/test/claude-agents.test.ts` that run a program, under the
//! same names.
//!
//! Nothing here runs the real `claude`. The runner takes the program it spawns, so these
//! tests hand it the operating system's own "print this file" (`cmd /c type` on Windows,
//! `cat` elsewhere) over a fixture or a temporary file: the same code path, with output the
//! test controls.

mod support;

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use nazar_core::claude_agents::{AgentsRunnerOptions, CommandRunner};
use nazar_core::model::SessionStatus;
use support::{TempDir, fixtures_dir};

/// A runner whose program prints `file` to stdout.
fn echo_file(file: &Path) -> CommandRunner {
    let (command, mut args): (OsString, Vec<OsString>) = if cfg!(windows) {
        ("cmd".into(), vec!["/d".into(), "/c".into(), "type".into()])
    } else {
        ("cat".into(), Vec::new())
    };
    if cfg!(windows) {
        // `type` reads a `/` as the start of a switch, and the fixtures path is spelled
        // `…/../../fixtures`.
        args.push(file.to_string_lossy().replace('/', "\\").into());
    } else {
        args.push(file.as_os_str().to_owned());
    }
    CommandRunner::new(AgentsRunnerOptions {
        command,
        args,
        timeout: Duration::from_secs(5),
        ..AgentsRunnerOptions::default()
    })
}

/// A runner whose program prints `text`, by way of a file in `dir`.
fn echo_text(dir: &TempDir, text: &str) -> CommandRunner {
    let file = dir.join("stdout.txt");
    std::fs::write(&file, text).unwrap();
    echo_file(&file)
}

#[test]
fn an_injected_command_echoing_the_fixture_parses_into_entries() {
    let result = echo_file(&fixtures_dir().join("claude-agents.json")).run();
    assert!(result.ok, "{:?}", result.error);
    assert_eq!(result.error, None);
    assert!(
        result.duration_ms > 0.0,
        "the runner measures its own wall time"
    );
    assert_eq!(result.entries.len(), 4);

    let first = &result.entries[0];
    assert_eq!(first.pid, 1001);
    assert_eq!(first.cwd.as_deref(), Some("C:/proj/example"));
    assert_eq!(first.kind.as_deref(), Some("interactive"));
    assert_eq!(first.name.as_deref(), Some("session-a"));
    assert_eq!(first.status, SessionStatus::Busy);
    assert_eq!(
        first.session_id.as_deref(),
        Some("00000000-0000-4000-8000-000000000001")
    );
    assert_eq!(first.started_at, Some(1_788_697_701_170.0));
    assert_eq!(first.waiting_for, None);
}

#[test]
fn waiting_for_survives_the_round_trip() {
    let dir = TempDir::new("agents");
    let result = echo_text(
        &dir,
        r#"[{"pid":1001,"cwd":"C:/proj/example","kind":"interactive","startedAt":1788697701170,"sessionId":"00000000-0000-4000-8000-000000000001","name":"session-a","status":"waiting","waitingFor":"permission prompt"}]"#,
    )
    .run();
    assert!(result.ok);
    assert_eq!(result.entries[0].status, SessionStatus::Waiting);
    assert_eq!(
        result.entries[0].waiting_for.as_deref(),
        Some("permission prompt")
    );
}

#[test]
fn a_missing_command_fails_without_throwing() {
    let result = CommandRunner::new(AgentsRunnerOptions {
        command: "nazar-no-such-command-4676".into(),
        args: vec!["agents".into(), "--json".into()],
        timeout: Duration::from_secs(5),
        ..AgentsRunnerOptions::default()
    })
    .run();
    assert!(!result.ok);
    assert!(result.entries.is_empty());
    assert_eq!(result.error.as_deref(), Some("ENOENT"));
}

#[test]
fn output_that_is_not_json_or_not_an_array_fails_without_throwing() {
    let dir = TempDir::new("agents");
    let not_json = echo_text(&dir, "claude: command not found").run();
    assert!(!not_json.ok);
    assert_eq!(not_json.error.as_deref(), Some("output was not JSON"));

    let not_array = echo_text(&dir, r#"{"pid":1001}"#).run();
    assert!(!not_array.ok);
    assert_eq!(not_array.error.as_deref(), Some("output was not an array"));
}

// Beyond the TypeScript suite: the two limits Node enforced for the original.

#[test]
fn output_past_the_cap_is_a_failure_not_a_truncated_parse() {
    let dir = TempDir::new("agents");
    let mut runner_options = echo_text(&dir, &format!("[{}]", "0,".repeat(4000) + "0"))
        .options()
        .clone();
    runner_options.max_output_bytes = 1024;
    let result = CommandRunner::new(runner_options).run();
    assert!(!result.ok);
    assert_eq!(
        result.error.as_deref(),
        Some("ERR_CHILD_PROCESS_STDIO_MAXBUFFER")
    );
}

#[test]
fn a_program_that_outlives_the_budget_is_ended_and_reported() {
    // A program of this test's own that would run for a minute.
    let (command, args): (OsString, Vec<OsString>) = if cfg!(windows) {
        (
            "ping".into(),
            ["-n", "60", "127.0.0.1"].map(OsString::from).to_vec(),
        )
    } else {
        ("sleep".into(), vec!["60".into()])
    };
    let started = std::time::Instant::now();
    let result = CommandRunner::new(AgentsRunnerOptions {
        command,
        args,
        timeout: Duration::from_millis(300),
        ..AgentsRunnerOptions::default()
    })
    .run();
    assert!(!result.ok);
    assert_eq!(result.error.as_deref(), Some("ETIMEDOUT"));
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[test]
fn a_non_zero_exit_is_a_failure_even_with_json_on_stdout() {
    let (command, args): (OsString, Vec<OsString>) = if cfg!(windows) {
        (
            "cmd".into(),
            ["/d", "/c", "echo [] & exit 3"]
                .map(OsString::from)
                .to_vec(),
        )
    } else {
        (
            "sh".into(),
            ["-c", "echo []; exit 3"].map(OsString::from).to_vec(),
        )
    };
    let result = CommandRunner::new(AgentsRunnerOptions {
        command,
        args,
        ..AgentsRunnerOptions::default()
    })
    .run();
    assert!(!result.ok);
    assert_eq!(result.error.as_deref(), Some("3"));
}
