//! "Nazar writes nothing of yours": the gate over everything that reads the agents' stores.
//!
//! A static gate: it reads every source file under this crate's `src/` — unit tests
//! included, which is why a test that needs files lives under `tests/` — and the desktop
//! application's one other reader of them, `apps/desktop/src/titles.rs` (the jump's session
//! titles, up to its test module), and fails on any API that could create, modify, move or
//! delete a file. A runtime test would prove that
//! one code path did not write; this proves that none of them can.
//!
//! Comment lines are skipped, so a doc comment may name what it refuses to do.

mod support;

use regex::Regex;

/// Every way this crate could write to a filesystem, spelled as it would appear in source.
const WRITE_APIS: &[&str] = &[
    // std::fs and std::io
    r"\bFile::create(?:_new)?\b",
    r"\bFile::options\b",
    r"\bOpenOptions\b",
    r"\bfs::write\b",
    r"\bfs::copy\b",
    r"\bfs::rename\b",
    r"\bfs::hard_link\b",
    r"\bfs::soft_link\b",
    r"\bcreate_dir(?:_all)?\b",
    r"\bremove_file\b",
    r"\bremove_dir(?:_all)?\b",
    r"\bset_permissions\b",
    r"\bset_len\b",
    r"\bset_modified\b",
    r"\bset_times\b",
    r"\bsymlink(?:_file|_dir)?\b",
    r"\bwrite_all\b",
    r"\bio::Write\b",
    r"\bBufWriter\b",
    r"\.(?:write|append|create|create_new|truncate)\(\s*true\s*\)",
    // Win32
    r"\bCreateFile[AW]?\b",
    r"\bWriteFile(?:Ex)?\b",
    r"\bDeleteFile[AW]?\b",
    r"\bMoveFile(?:Ex)?[AW]?\b",
    r"\bCopyFile(?:Ex)?[AW]?\b",
    r"\bSetEndOfFile\b",
    r"\bCreateDirectory[AW]?\b",
    r"\bRemoveDirectory[AW]?\b",
    r"\bSetFileInformationByHandle\b",
    // libc
    r"\blibc::(?:open|openat|creat|write|pwrite|unlink|unlinkat|rename|renameat|truncate|ftruncate|mkdir|rmdir|link|symlink|chmod|fchmod)\b",
];

fn patterns() -> Vec<Regex> {
    WRITE_APIS.iter().map(|p| Regex::new(p).unwrap()).collect()
}

/// Every `(file, line number, line)` that names a write API.
fn violations(text: &str, patterns: &[Regex]) -> Vec<(usize, String)> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim_start().starts_with("//"))
        .filter(|(_, line)| patterns.iter().any(|p| p.is_match(line)))
        .map(|(index, line)| (index + 1, line.trim().to_owned()))
        .collect()
}

#[test]
fn there_are_sources_to_check() {
    let sources = support::rust_sources(&support::src_dir());
    assert!(
        sources.len() >= 10,
        "only {} sources found; the walk is wrong",
        sources.len()
    );
}

#[test]
fn no_source_names_a_filesystem_write_api() {
    let patterns = patterns();
    let mut found = Vec::new();
    for (path, text) in support::rust_sources(&support::src_dir()) {
        for (line, code) in violations(&text, &patterns) {
            found.push(format!("{}:{line}: {code}", path.display()));
        }
    }
    assert!(
        found.is_empty(),
        "this crate writes nothing, anywhere; these lines could:\n{}",
        found.join("\n")
    );
}

/// The desktop application's own reader of `~/.claude`: session files and the tail of a
/// transcript, for the jump's titles. Its unit tests write scratch files, so the gate reads
/// it up to its test module.
#[test]
fn the_shells_session_title_reader_names_no_write_api_either() {
    let file =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/desktop/src/titles.rs");
    let text = std::fs::read_to_string(&file).expect("apps/desktop/src/titles.rs");
    let shipped = text.split("\n#[cfg(test)]").next().unwrap_or_default();
    assert!(shipped.len() > 1000, "the split found no code");
    let found = violations(shipped, &patterns());
    assert!(found.is_empty(), "titles.rs could write: {found:?}");
}

#[test]
fn the_gate_catches_what_it_is_for() {
    // A gate that matches nothing passes forever. Each of these must be caught.
    let patterns = patterns();
    for line in [
        "std::fs::write(&path, b\"x\")?;",
        "let f = File::create(path)?;",
        "OpenOptions::new().append(true).open(p)",
        "fs::rename(a, b)",
        "std::fs::remove_file(p)",
        "file.set_len(0)",
        "use std::io::Write;",
        "unsafe { libc::unlink(p) }",
        "WriteFile(handle, buf, len, &mut n, null_mut())",
        "fs::create_dir_all(dir)",
    ] {
        assert_eq!(violations(line, &patterns).len(), 1, "not caught: {line}");
    }
    // And a comment, or a read, is not.
    for line in [
        "// fs::write is never called here",
        "let text = fs::read_to_string(p)?;",
        "write!(f, \"{x}\")",
        "File::open(path)",
    ] {
        assert!(
            violations(line, &patterns).is_empty(),
            "false alarm: {line}"
        );
    }
}
