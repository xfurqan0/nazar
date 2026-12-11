//! The half of `packages/core/test/statusline-captures.test.ts` that writes a directory of
//! its own, and the watcher's, under the same names. Every file lives in a
//! [`support::TempDir`]; nothing here touches the real `~/.nazar`.

mod support;

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use nazar_core::poll::{
    Cause, Driver, ManualClock, PollOptions, Poller, SystemClock, WatchCallback, WatchFactory,
    WatchHandle,
};
use nazar_core::statusline_captures::{StatuslineCaptures, capture_age_source, read_captures_dir};
use support::TempDir;

fn write(dir: &TempDir, name: &str, body: &str) {
    std::fs::write(dir.join(name), body).unwrap();
}

#[test]
fn a_broken_capture_is_counted_and_the_rest_still_read() {
    let dir = TempDir::new("captures");
    write(
        &dir,
        "good.json",
        r#"{"schemaVersion":1,"sessionId":"a","payload":{}}"#,
    );
    write(&dir, "broken.json", "{ half written");
    write(&dir, "notes.txt", "ignored by extension");
    let scan = read_captures_dir(dir.path());
    assert!(scan.configured);
    assert_eq!(scan.len(), 1);
    assert_eq!(scan.warnings, 1);
}

#[test]
fn a_capture_with_no_updated_at_still_has_an_age_from_the_file() {
    let dir = TempDir::new("captures");
    write(
        &dir,
        "a.json",
        r#"{"schemaVersion":1,"sessionId":"a","payload":{}}"#,
    );
    let scan = read_captures_dir(dir.path());
    let capture = scan.get("a").unwrap();
    assert_eq!(capture.captured_at, None);
    assert!(capture.file_at.unwrap_or(0.0) > 0.0);
    assert_eq!(capture_age_source(capture), capture.file_at);
}

fn clock() -> Arc<ManualClock> {
    Arc::new(ManualClock::new(1_788_756_000_000.0))
}

#[test]
fn the_watcher_publishes_once_for_a_change_and_stays_quiet_otherwise() {
    let dir = TempDir::new("captures");
    let mut reader = StatuslineCaptures::new(dir.path());
    let changes = reader.subscribe();
    let seen = || -> Vec<usize> { changes.try_iter().map(|scan| scan.len()).collect() };

    let mut driver = Driver::start(reader, clock(), &PollOptions::default());
    assert!(driver.reader().snapshot().configured);
    assert_eq!(
        seen(),
        [0],
        "the first pass is a change: nothing was known before it"
    );

    driver.advance(Duration::from_secs(2));
    assert!(
        seen().is_empty(),
        "an unchanged directory publishes nothing"
    );

    write(
        &dir,
        "a.json",
        r#"{"schemaVersion":1,"sessionId":"a","updatedAt":"2026-09-07T07:57:12Z","payload":{"cost":{"total_cost_usd":1}}}"#,
    );
    driver.advance(Duration::from_secs(2));
    assert_eq!(seen(), [1]);
    assert_eq!(
        driver.reader().snapshot().get("a").and_then(|c| c.cost_usd),
        Some(1.0)
    );
}

/// A watch factory that refuses every target, as a filesystem without watches would.
struct NoWatches;

impl WatchFactory for NoWatches {
    fn watch(&self, _target: &Path, _on_event: WatchCallback) -> io::Result<Box<dyn WatchHandle>> {
        Err(io::Error::other("no watches on this filesystem"))
    }
}

#[test]
fn the_poll_is_the_floor_a_watch_that_cannot_be_established_is_not_an_error() {
    let dir = TempDir::new("captures");
    let reader = StatuslineCaptures::new(dir.path());
    let shared = reader.shared();
    let poller = Poller::start(
        "captures-test",
        reader,
        Arc::new(SystemClock),
        PollOptions {
            timers: vec![Duration::from_secs(10)],
            watch: Some(Arc::new(NoWatches)),
            ..PollOptions::default()
        },
    )
    .unwrap();
    let reader = poller.stop().expect("the reader comes back");
    assert!(
        reader.snapshot().configured,
        "the poll read the directory anyway"
    );
    assert!(shared.lock().unwrap().configured);
}

#[test]
fn a_watch_event_drives_a_refresh_through_the_debounce() {
    let dir = TempDir::new("captures");
    let mut driver = Driver::start(
        StatuslineCaptures::new(dir.path()),
        clock(),
        &PollOptions::default(),
    );
    assert_eq!(
        driver.watched(),
        [dir.path().to_path_buf()],
        "the directory is what is watched"
    );
    write(
        &dir,
        "a.json",
        r#"{"schemaVersion":1,"sessionId":"a","payload":{}}"#,
    );
    // Three events in a burst: one pass, after the debounce.
    for _ in 0..3 {
        driver.watch_event();
    }
    assert!(driver.advance(Duration::from_millis(99)).is_empty());
    assert_eq!(driver.reader().snapshot().len(), 0);
    assert_eq!(driver.advance(Duration::from_millis(1)), [Cause::Watch]);
    assert_eq!(driver.reader().snapshot().len(), 1);
}
