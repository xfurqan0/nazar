//! Read-only filesystem helpers, and the error convention every reader follows.
//!
//! **A missing directory is "not configured", never a warning.** A machine that has never
//! run Codex has no `~/.codex/sessions`; one without nazar-tray has no `~/.nazar`. That is
//! the normal state of most machines, and a reader that counted it as a problem would put a
//! warning on every fresh install. So every read here answers in three parts:
//!
//! - [`Listing::Missing`] / [`Stat::Missing`] / [`FileText::Missing`] — the path, or a
//!   directory on the way to it, does not exist (`ENOENT`, `ENOTDIR`). The reader reports
//!   `configured: false` or the equivalent, and nothing else.
//! - `Failed` — it exists and could not be read. That is a warning, counted by the reader.
//! - the value.
//!
//! A file that disappears between a listing and its read is skipped silently: it is the
//! `Missing` answer to the second call, and the reader treats it as such.
//!
//! Nothing in this module, or anywhere in this crate, opens a file for writing.
//! `tests/no_writes.rs` is the gate.

use std::fs;
use std::io::{self, Read};
use std::path::Path;

use crate::js;

/// Whether an I/O error means "not there" (`ENOENT`, `ENOTDIR`), as opposed to "there and
/// unreadable".
#[must_use]
pub fn is_missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// What kind of entry a listing found. Symbolic links are not followed, as with Node's
/// `withFileTypes` entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    /// A regular file.
    File,
    /// A directory.
    Dir,
    /// Anything else, a symbolic link included.
    Other,
}

/// One name in a directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The file name, lossily converted to UTF-8 as Node did.
    pub name: String,
    /// What it is.
    pub kind: EntryKind,
}

/// A directory listing, in the operating system's order. Sort it if order matters.
#[derive(Debug)]
pub enum Listing {
    /// The directory does not exist: not configured.
    Missing,
    /// It exists and could not be listed: a warning.
    Failed(io::Error),
    /// Its entries.
    Entries(Vec<Entry>),
}

/// List a directory.
#[must_use]
pub fn list_dir(path: &Path) -> Listing {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if is_missing(&error) => return Listing::Missing,
        Err(error) => return Listing::Failed(error),
    };
    let mut out = Vec::new();
    for entry in entries {
        // An entry that vanished mid-listing is skipped, like a file that vanished
        // between the listing and its read.
        let Ok(entry) = entry else { continue };
        let kind = match entry.file_type() {
            Ok(kind) if kind.is_file() => EntryKind::File,
            Ok(kind) if kind.is_dir() => EntryKind::Dir,
            _ => EntryKind::Other,
        };
        out.push(Entry {
            name: entry.file_name().to_string_lossy().into_owned(),
            kind,
        });
    }
    Listing::Entries(out)
}

/// What `stat` says about a path, symbolic links followed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FileStat {
    /// Size in bytes.
    pub size: u64,
    /// `mtimeMs`, fractional, as Node spells it ([`js::system_time_ms`]).
    pub mtime_ms: Option<f64>,
    /// A regular file.
    pub is_file: bool,
    /// A directory.
    pub is_dir: bool,
}

/// The answer to one `stat`.
#[derive(Debug)]
pub enum Stat {
    /// Not there.
    Missing,
    /// There, and unreadable.
    Failed(io::Error),
    /// Its metadata.
    Found(FileStat),
}

/// `stat` one path.
#[must_use]
pub fn stat(path: &Path) -> Stat {
    match fs::metadata(path) {
        Ok(meta) => Stat::Found(FileStat {
            size: meta.len(),
            mtime_ms: meta.modified().ok().map(js::system_time_ms),
            is_file: meta.is_file(),
            is_dir: meta.is_dir(),
        }),
        Err(error) if is_missing(&error) => Stat::Missing,
        Err(error) => Stat::Failed(error),
    }
}

/// The text of one file.
#[derive(Debug)]
pub enum FileText {
    /// Not there.
    Missing,
    /// There, and unreadable.
    Failed(io::Error),
    /// Longer than the cap the caller set; nothing past the cap was read.
    TooLarge,
    /// Its contents, decoded as UTF-8 with each invalid sequence replaced by U+FFFD, which
    /// is what Node's `readFile(path, 'utf8')` does. A byte-order mark is kept, as there.
    Text(String),
}

/// Read a whole file as text, refusing one longer than `max_bytes`.
#[must_use]
pub fn read_text(path: &Path, max_bytes: u64) -> FileText {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if is_missing(&error) => return FileText::Missing,
        Err(error) => return FileText::Failed(error),
    };
    let mut bytes = Vec::new();
    match file
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
    {
        Ok(_) if bytes.len() as u64 > max_bytes => FileText::TooLarge,
        Ok(_) => FileText::Text(String::from_utf8_lossy(&bytes).into_owned()),
        Err(error) if is_missing(&error) => FileText::Missing,
        Err(error) => FileText::Failed(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixtures() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
    }

    #[test]
    fn a_missing_directory_is_missing_not_failed() {
        let absent = fixtures().join("no-such-directory");
        assert!(matches!(list_dir(&absent), Listing::Missing));
        // A path *through* a file is ENOTDIR, which is missing too.
        let through_a_file = fixtures().join("limits.sample.json").join("x");
        assert!(matches!(list_dir(&through_a_file), Listing::Missing));
        assert!(matches!(stat(&through_a_file), Stat::Missing));
        assert!(matches!(read_text(&through_a_file, 10), FileText::Missing));
    }

    #[test]
    fn a_listing_names_files_and_directories() {
        let Listing::Entries(entries) = list_dir(&fixtures()) else {
            panic!("fixtures/ should list");
        };
        assert!(
            entries
                .iter()
                .any(|e| e.name == "sessions" && e.kind == EntryKind::Dir)
        );
        assert!(
            entries
                .iter()
                .any(|e| e.name == "limits.sample.json" && e.kind == EntryKind::File)
        );
    }

    #[test]
    fn a_read_is_capped() {
        let path = fixtures().join("limits.sample.json");
        let Stat::Found(info) = stat(&path) else {
            panic!("the sample should stat");
        };
        assert!(info.is_file && info.size > 10 && info.mtime_ms.is_some());
        assert!(matches!(read_text(&path, 10), FileText::TooLarge));
        let FileText::Text(text) = read_text(&path, info.size) else {
            panic!("the sample should read");
        };
        assert_eq!(text.len() as u64, info.size);
    }
}
