//! The `notify` accelerator against real files in a temporary directory.

#![cfg(feature = "watch")]

mod support;

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use nazar_core::poll::{WatchEvent, WatchFactory};
use nazar_core::watch::NotifyWatches;
use support::TempDir;

#[test]
fn a_directory_and_a_file_hear_a_write_and_a_missing_target_is_the_polls() {
    let dir = TempDir::new("watch");
    let file = dir.join("one.jsonl");
    std::fs::write(&file, "a\n").unwrap();
    let watches = NotifyWatches::new();

    let (tx, rx) = mpsc::channel();
    let to_dir = tx.clone();
    let on_dir = watches
        .watch(
            dir.path(),
            Arc::new(move |event| {
                let _ = to_dir.send(("dir", event));
            }),
        )
        .expect("a directory that exists is watched");
    let on_file = watches
        .watch(
            &file,
            Arc::new(move |event| {
                let _ = tx.send(("file", event));
            }),
        )
        .expect("a file that exists is watched");
    assert_eq!(watches.target_count(), 2);

    std::fs::write(&file, "a\nb\n").unwrap();
    let mut heard = Vec::new();
    while let Ok(event) = rx.recv_timeout(Duration::from_secs(2)) {
        heard.push(event);
        if heard.iter().any(|e| e.0 == "dir") && heard.iter().any(|e| e.0 == "file") {
            break;
        }
    }
    assert!(heard.contains(&("dir", WatchEvent::Changed)), "{heard:?}");
    assert!(heard.contains(&("file", WatchEvent::Changed)), "{heard:?}");

    let missing = watches.watch(&dir.join("not-yet"), Arc::new(|_| {}));
    assert!(missing.is_err(), "a target that is not there is the poll's");

    drop(on_file);
    drop(on_dir);
    assert_eq!(
        watches.target_count(),
        0,
        "the last handle lets a target go"
    );
}

#[test]
fn reading_a_file_is_not_a_change() {
    let dir = TempDir::new("watch-read");
    let file = dir.join("read.jsonl");
    std::fs::write(&file, "a\n").unwrap();
    let watches = NotifyWatches::new();
    let (tx, rx) = mpsc::channel();
    let _held = watches
        .watch(
            &file,
            Arc::new(move |event| {
                let _ = tx.send(event);
            }),
        )
        .unwrap();
    // Let any event from the write above drain first.
    while rx.recv_timeout(Duration::from_millis(300)).is_ok() {}
    for _ in 0..5 {
        let _ = std::fs::read_to_string(&file).unwrap();
    }
    assert!(
        rx.recv_timeout(Duration::from_millis(500)).is_err(),
        "a reader's own reads must not wake it"
    );
}
