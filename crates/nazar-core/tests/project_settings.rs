//! The half of `packages/core/test/project-settings.test.ts` that needs a project on disk,
//! under the same names. Every directory is a [`support::TempDir`]; nothing here reads the
//! machine it runs on. The doctor-only tests (the upward walk, the user-level settings file
//! and its install dating, the backslash heuristic) are not ported, because neither is that
//! code (`src/project_settings.rs`).

mod support;

use nazar_core::project_settings::{
    ProjectStatusLineProbe, WRAPPER_COMMAND, overrides_in, read_project_status_lines,
};
use serde_json::{Value, json};
use support::TempDir;

/// A temporary project directory with these settings files in `.claude/`.
fn project(files: &[(&str, Value)]) -> TempDir {
    let dir = TempDir::new("project");
    if !files.is_empty() {
        std::fs::create_dir_all(dir.join(".claude")).unwrap();
    }
    for (name, body) in files {
        let text = match body {
            Value::String(text) => text.clone(),
            other => serde_json::to_string_pretty(other).unwrap(),
        };
        std::fs::write(dir.path().join(".claude").join(name), text).unwrap();
    }
    dir
}

#[test]
fn a_project_that_overrides_the_status_line_is_found_and_named() {
    let dir = project(&[(
        "settings.json",
        json!({
            "statusLine": { "type": "command", "command": "powershell -File ./scripts/status.ps1" },
            "permissions": { "allow": ["Bash(git status)"] },
        }),
    )]);
    let found = read_project_status_lines(dir.path());
    assert_eq!(found.len(), 1);
    let one = &found[0];
    assert!(one.overrides);
    assert_eq!(
        one.command.as_deref(),
        Some("powershell -File ./scripts/status.ps1")
    );
    assert_eq!(one.file, dir.path().join(".claude").join("settings.json"));
    // The rest of the file never left the parser: three fields, by construction.
    assert!(!format!("{found:?}").contains("git status"));
}

#[test]
fn a_project_pointing_its_own_status_line_at_the_wrapper_is_not_an_override() {
    let dir = project(&[(
        "settings.json",
        json!({ "statusLine": { "type": "command", "command": WRAPPER_COMMAND } }),
    )]);
    let found = read_project_status_lines(dir.path());
    assert_eq!(found.len(), 1, "it is still read");
    assert!(!found[0].overrides);
    assert!(overrides_in(&found).is_empty());
}

#[test]
fn a_project_with_no_settings_at_all_says_nothing() {
    let dir = project(&[]);
    assert!(read_project_status_lines(dir.path()).is_empty());
}

#[test]
fn a_settings_file_with_no_status_line_key_says_nothing_either() {
    let dir = project(&[(
        "settings.json",
        json!({ "permissions": { "allow": [] }, "model": "opus" }),
    )]);
    assert!(read_project_status_lines(dir.path()).is_empty());
}

#[test]
fn settings_local_json_is_read_as_well_and_comes_second() {
    let dir = project(&[
        (
            "settings.json",
            json!({ "statusLine": { "command": WRAPPER_COMMAND } }),
        ),
        (
            "settings.local.json",
            json!({ "statusLine": { "command": "starship prompt" } }),
        ),
    ]);
    let found = read_project_status_lines(dir.path());
    assert_eq!(found.len(), 2);
    assert!(
        !found[0].overrides,
        "the committed file points at the wrapper"
    );
    assert!(found[1].overrides, "the local one, merged last, does not");
    let overriding = overrides_in(&found);
    assert_eq!(overriding.len(), 1);
    assert!(overriding[0].file.ends_with("settings.local.json"));
}

#[test]
fn a_half_written_settings_file_is_not_evidence_of_anything() {
    let dir = project(&[(
        "settings.json",
        Value::String(r#"{ "statusLine": { "comm"#.to_owned()),
    )]);
    assert!(read_project_status_lines(dir.path()).is_empty());
}

#[test]
fn a_directory_where_a_settings_file_should_be_is_simply_absent() {
    let dir = TempDir::new("project");
    std::fs::create_dir_all(dir.path().join(".claude").join("settings.json")).unwrap();
    assert!(read_project_status_lines(dir.path()).is_empty());
}

#[test]
fn a_real_project_reaches_the_probe_end_to_end() {
    let dir = project(&[(
        "settings.json",
        json!({ "statusLine": { "type": "command", "command": "my-prompt" } }),
    )]);
    let cwd = dir.path().to_string_lossy().into_owned();
    let probe = ProjectStatusLineProbe::default();
    probe.probe(&cwd);
    assert!(probe.overrides(Some(&cwd)));
    assert_eq!(
        probe
            .lookup(&cwd)
            .and_then(|lines| lines.first().and_then(|l| l.command.clone()))
            .as_deref(),
        Some("my-prompt")
    );
    probe.clear();
    assert_eq!(probe.lookup(&cwd), None);
}
