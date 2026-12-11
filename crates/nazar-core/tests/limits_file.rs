//! The half of `packages/core/test/limits-file.test.ts` that writes a file, under the same
//! names. Every file lives in a [`support::TempDir`].

mod support;

use std::sync::Arc;
use std::time::Duration;

use nazar_core::limits_file::{LimitsWatcher, read_limits_file};
use nazar_core::poll::{Cause, Driver, ManualClock, PollOptions};
use support::TempDir;

fn sample() -> String {
    std::fs::read_to_string(support::fixtures_dir().join("limits.sample.json")).unwrap()
}

#[test]
fn the_reader_recomputes_binding_rather_than_believing_the_file() {
    let dir = TempDir::new("limits");
    let file = dir.join("limits.json");
    std::fs::write(
        &file,
        serde_json::json!({
            "schemaVersion": 1,
            "providers": { "claude": {
                "configured": true,
                // Written by an older build, and wrong: 44 is the higher number.
                "binding": "five_hour",
                "windows": {
                    "five_hour": { "percent": 3, "windowMinutes": 300, "state": "ok" },
                    "seven_day": { "percent": 44, "windowMinutes": 10_080, "state": "ok" },
                },
            } },
        })
        .to_string(),
    )
    .unwrap();
    let scan = read_limits_file(&file);
    assert_eq!(
        scan.document.unwrap().providers[0].binding.as_deref(),
        Some("seven_day")
    );
}

#[test]
fn a_file_that_is_there_and_unusable_says_so_which_is_a_different_state() {
    let dir = TempDir::new("limits");
    let file = dir.join("limits.json");
    std::fs::write(&file, "{ not json").unwrap();
    let scan = read_limits_file(&file);
    assert!(scan.configured);
    assert_eq!(scan.document, None);
    assert!(scan.error.unwrap_or_default().contains("JSON"));
    assert!(scan.file_at.is_some());
}

#[test]
fn the_watcher_publishes_on_a_real_change_and_stays_quiet_otherwise() {
    let dir = TempDir::new("limits");
    let file = dir.join("limits.json");
    let mut watcher = LimitsWatcher::new(&file);
    let changes = watcher.subscribe();
    let seen = || -> Vec<&'static str> {
        changes
            .try_iter()
            .map(|scan| {
                if scan.document.is_some() {
                    "document"
                } else {
                    "none"
                }
            })
            .collect()
    };

    let mut driver = Driver::start(
        watcher,
        Arc::new(ManualClock::new(1_788_756_000_000.0)),
        &PollOptions::default(),
    );
    assert_eq!(seen(), ["none"]);
    assert_eq!(
        driver.watched(),
        std::slice::from_ref(&file),
        "the file is what is watched"
    );

    assert_eq!(driver.kick(), [Cause::Kick]);
    assert!(
        seen().is_empty(),
        "a file that is still absent is not a change"
    );

    std::fs::write(&file, sample()).unwrap();
    driver.advance(Duration::from_secs(2));
    assert_eq!(seen(), ["document"]);
    assert_eq!(
        driver
            .reader()
            .snapshot()
            .document
            .map(|d| d.providers.len()),
        Some(2)
    );

    driver.advance(Duration::from_secs(2));
    assert!(seen().is_empty(), "unchanged content publishes nothing");
}
