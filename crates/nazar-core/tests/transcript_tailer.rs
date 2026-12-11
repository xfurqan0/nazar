//! `packages/core/test/transcript-tailer.test.ts`, test for test under the same names, plus
//! the edges the port owes beyond it: the head-signature fallback, capped reads and
//! `from_end`.
//!
//! Every test writes into its own temporary directory. The real transcript store is never
//! opened here, and nothing under `~/.claude` is written.

mod support;

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use nazar_core::transcript_tailer::{TailerOptions, TranscriptTailer};
use support::TempDir;

fn append(path: &Path, bytes: &[u8]) {
    let mut file = OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .unwrap();
    file.write_all(bytes).unwrap();
}

fn tailer(path: &Path) -> TranscriptTailer {
    TranscriptTailer::new(path, TailerOptions::default())
}

#[test]
fn a_missing_file_is_not_an_error_and_does_not_consume_the_offset() {
    let dir = TempDir::new("tailer");
    let mut tailer = tailer(&dir.join("absent.jsonl"));
    let first = tailer.read();
    assert!(first.lines.is_empty());
    assert!(first.missing);
    assert_eq!(first.bytes_read, 0);
    assert_eq!(tailer.position(), 0);
}

#[test]
fn appended_bytes_are_read_once_and_only_once() {
    let dir = TempDir::new("tailer");
    let file = dir.join("session.jsonl");
    let first = "{\"n\":1}\n{\"n\":2}\n";
    fs::write(&file, first).unwrap();

    let mut tailer = tailer(&file);
    let one = tailer.read();
    assert_eq!(one.lines, ["{\"n\":1}", "{\"n\":2}"]);
    assert_eq!(one.bytes_read, first.len() as u64);

    let idle = tailer.read();
    assert!(idle.lines.is_empty());
    assert_eq!(idle.bytes_read, 0);

    let second = "{\"n\":3}\n";
    append(&file, second.as_bytes());
    let two = tailer.read();
    assert_eq!(two.lines, ["{\"n\":3}"]);
    assert_eq!(
        two.bytes_read,
        second.len() as u64,
        "only the appended bytes"
    );

    assert_eq!(tailer.bytes_read(), (first.len() + second.len()) as u64);
    assert_eq!(tailer.position(), (first.len() + second.len()) as u64);
}

#[test]
fn a_partial_trailing_line_is_buffered_until_its_newline_arrives() {
    let dir = TempDir::new("tailer");
    let file = dir.join("partial.jsonl");
    fs::write(&file, "{\"n\":1}\n{\"half\":").unwrap();
    let mut tailer = tailer(&file);
    assert_eq!(
        tailer.read().lines,
        ["{\"n\":1}"],
        "the half line is held back, not emitted broken"
    );
    append(&file, b"true}\n");
    let two = tailer.read();
    assert_eq!(two.lines, ["{\"half\":true}"]);
    assert_eq!(two.bytes_read, 6, "the buffered half is not re-read");
}

#[test]
fn a_multi_byte_character_split_across_two_reads_survives() {
    let dir = TempDir::new("tailer");
    let file = dir.join("utf8.jsonl");
    // "ö" is 0xc3 0xb6: the lead byte first, the rest after a read.
    fs::write(&file, [b"{\"s\":\"".as_slice(), &[0xc3]].concat()).unwrap();
    let mut tailer = tailer(&file);
    assert!(tailer.read().lines.is_empty());
    append(&file, &[[0xb6].as_slice(), b"\"}\n"].concat());
    let two = tailer.read();
    assert_eq!(two.lines, ["{\"s\":\"ö\"}"]);
    let parsed: serde_json::Value = serde_json::from_str(&two.lines[0]).unwrap();
    assert_eq!(parsed["s"], "ö");
}

#[test]
fn crlf_line_endings_are_stripped_and_blank_lines_are_dropped() {
    let dir = TempDir::new("tailer");
    let file = dir.join("crlf.jsonl");
    fs::write(&file, "{\"n\":1}\r\n\r\n{\"n\":2}\r\n").unwrap();
    assert_eq!(tailer(&file).read().lines, ["{\"n\":1}", "{\"n\":2}"]);
}

#[test]
fn a_utf_8_bom_is_stripped_once_at_offset_zero_only() {
    let dir = TempDir::new("tailer");
    let file = dir.join("bom.jsonl");
    fs::write(
        &file,
        [[0xef, 0xbb, 0xbf].as_slice(), b"{\"n\":1}\n"].concat(),
    )
    .unwrap();
    let mut tailer = tailer(&file);
    let one = tailer.read();
    assert_eq!(one.lines, ["{\"n\":1}"]);
    assert!(serde_json::from_str::<serde_json::Value>(&one.lines[0]).is_ok());

    // A byte sequence that looks like a BOM mid-file is content.
    append(&file, &[0xef, 0xbb, 0xbf, b'\n']);
    let two = tailer.read();
    assert_eq!(two.lines, ["\u{feff}"]);
}

#[test]
fn truncation_restarts_the_offset_and_says_so() {
    let dir = TempDir::new("tailer");
    let file = dir.join("rotate.jsonl");
    fs::write(&file, "{\"n\":1}\n{\"n\":2}\n{\"n\":3}\n").unwrap();
    let mut tailer = tailer(&file);
    assert_eq!(tailer.read().lines.len(), 3);

    fs::write(&file, "").unwrap();
    fs::write(&file, "{\"n\":9}\n").unwrap();
    let after = tailer.read();
    assert!(
        after.restarted,
        "a shorter file is not the file we had an offset into"
    );
    assert_eq!(after.lines, ["{\"n\":9}"]);
    assert_eq!(tailer.restart_count(), 1);
}

#[test]
fn a_truncation_that_leaves_a_partial_line_does_not_glue_it_to_the_new_file() {
    let dir = TempDir::new("tailer");
    let file = dir.join("glue.jsonl");
    fs::write(&file, "{\"n\":1}\n{\"partial\"").unwrap();
    let mut tailer = tailer(&file);
    tailer.read();
    fs::write(&file, "{\"n\":2}\n").unwrap();
    let after = tailer.read();
    assert!(after.restarted);
    assert_eq!(after.lines, ["{\"n\":2}"]);
}

#[test]
fn a_file_that_grows_past_one_chunk_is_still_read_in_a_single_pass() {
    let dir = TempDir::new("tailer");
    let file = dir.join("big.jsonl");
    let body: String = (0..500).map(|i| format!("{{\"n\":{i}}}\n")).collect();
    fs::write(&file, &body).unwrap();
    let mut tailer = TranscriptTailer::new(
        &file,
        TailerOptions {
            chunk_bytes: 64,
            ..TailerOptions::default()
        },
    );
    let result = tailer.read();
    assert_eq!(result.lines.len(), 500);
    assert_eq!(result.bytes_read, body.len() as u64);
    assert_eq!(result.lines[499], "{\"n\":499}");
}

fn rename_and_replace(options: TailerOptions) {
    let dir = TempDir::new("tailer");
    let file = dir.join("rotate.jsonl");
    fs::write(&file, "{\"n\":1}\n").unwrap();
    let mut tailer = TranscriptTailer::new(&file, options);
    let before = tailer.read();
    assert_eq!(before.lines, ["{\"n\":1}"]);

    fs::rename(&file, dir.join("rotate.1.jsonl")).unwrap();
    fs::write(&file, "{\"n\":2}\n").unwrap();

    let after = tailer.read();
    assert_eq!(
        after.size, before.size,
        "the two files really are the same length"
    );
    assert!(
        after.restarted,
        "the caller is told to throw its derived state away"
    );
    assert_eq!(
        after.lines,
        ["{\"n\":2}"],
        "and the new content is actually read"
    );
    assert_eq!(tailer.restart_count(), 1);
}

#[test]
fn n_wp20_a_same_size_rename_and_replace_is_read_and_reported_as_a_restart() {
    rename_and_replace(TailerOptions::default());
}

fn appending(options: TailerOptions) {
    let dir = TempDir::new("tailer");
    let file = dir.join("grow.jsonl");
    fs::write(&file, "{\"n\":1}\n").unwrap();
    let mut tailer = TranscriptTailer::new(&file, options);
    tailer.read();
    let read_after_first = tailer.bytes_read();
    for n in 2..=6 {
        append(&file, format!("{{\"n\":{n}}}\n").as_bytes());
        let result = tailer.read();
        assert!(!result.restarted, "append {n} was called a restart");
        assert_eq!(result.lines, [format!("{{\"n\":{n}}}")]);
    }
    assert_eq!(tailer.restart_count(), 0);
    assert_eq!(
        tailer.bytes_read(),
        read_after_first + 5 * 8,
        "only the appended bytes were ever pulled off disk"
    );
}

#[test]
fn n_wp20_appending_is_never_mistaken_for_a_replacement() {
    appending(TailerOptions::default());
}

fn first_line(options: TailerOptions) {
    let dir = TempDir::new("tailer");
    let file = dir.join("fresh.jsonl");
    fs::write(&file, "").unwrap();
    let mut tailer = TranscriptTailer::new(&file, options);
    let empty = tailer.read();
    assert!(empty.lines.is_empty());
    assert!(!empty.restarted);
    append(&file, b"{\"n\":1}\n");
    let first = tailer.read();
    assert!(!first.restarted, "the first write is not a rotation");
    assert_eq!(first.lines, ["{\"n\":1}"]);
}

#[test]
fn n_wp20_an_empty_file_that_gains_its_first_line_is_not_a_restart() {
    first_line(TailerOptions::default());
}

// Beyond the TypeScript suite.

fn head_only() -> TailerOptions {
    TailerOptions {
        head_signature_only: true,
        ..TailerOptions::default()
    }
}

#[test]
fn the_head_signature_fallback_holds_the_same_three_rules() {
    rename_and_replace(head_only());
    appending(head_only());
    first_line(head_only());
}

#[test]
fn the_head_window_is_pinned_when_first_measured_and_never_widened() {
    // A file first seen at 8 bytes keeps an 8-byte window: growing past 512 bytes later
    // must not read as a different file.
    let dir = TempDir::new("tailer");
    let file = dir.join("pinned.jsonl");
    fs::write(&file, "{\"n\":1}\n").unwrap();
    let mut tailer = TranscriptTailer::new(&file, head_only());
    tailer.read();
    let long: String = (0..100).map(|i| format!("{{\"n\":{i}}}\n")).collect();
    append(&file, long.as_bytes());
    let result = tailer.read();
    assert!(!result.restarted);
    assert_eq!(result.lines.len(), 100);
}

#[test]
fn a_capped_read_returns_the_same_lines_over_several_calls() {
    let dir = TempDir::new("tailer");
    let file = dir.join("capped.jsonl");
    let body: String = (0..50).map(|i| format!("{{\"n\":{i}}}\n")).collect();
    fs::write(&file, &body).unwrap();
    let mut tailer = TranscriptTailer::new(
        &file,
        TailerOptions {
            max_bytes_per_read: Some(37),
            ..TailerOptions::default()
        },
    );
    let mut lines = Vec::new();
    loop {
        let result = tailer.read();
        assert!(result.bytes_read <= 37);
        lines.extend(result.lines);
        if result.bytes_read == 0 {
            break;
        }
    }
    let expected: Vec<String> = (0..50).map(|i| format!("{{\"n\":{i}}}")).collect();
    assert_eq!(lines, expected);
    assert_eq!(tailer.bytes_read(), body.len() as u64);
}

#[test]
fn from_end_skips_what_is_there_and_reads_what_follows() {
    let dir = TempDir::new("tailer");
    let file = dir.join("follow.jsonl");
    fs::write(&file, "{\"old\":1}\n").unwrap();
    let mut tailer = TranscriptTailer::new(
        &file,
        TailerOptions {
            from_end: true,
            ..TailerOptions::default()
        },
    );
    assert!(tailer.read().lines.is_empty());
    append(&file, b"{\"new\":1}\n");
    assert_eq!(tailer.read().lines, ["{\"new\":1}"]);
}

#[test]
fn a_file_that_appears_later_is_read_from_its_start() {
    let dir = TempDir::new("tailer");
    let file = dir.join("late.jsonl");
    let mut tailer = tailer(&file);
    assert!(tailer.read().missing);
    fs::write(&file, "{\"n\":1}\n").unwrap();
    let result = tailer.read();
    assert!(!result.missing && !result.restarted);
    assert_eq!(result.lines, ["{\"n\":1}"]);
    assert!(result.mtime_ms.is_some());
}

#[test]
fn reset_starts_over() {
    let dir = TempDir::new("tailer");
    let file = dir.join("reset.jsonl");
    fs::write(&file, "{\"n\":1}\n").unwrap();
    let mut tailer = tailer(&file);
    tailer.read();
    tailer.reset();
    assert_eq!(tailer.position(), 0);
    assert_eq!(tailer.read().lines, ["{\"n\":1}"]);
}
