//! The reader for `~/.claude/sessions/<pid>.json`, the registry Claude Code keeps of its live
//! sessions. The port of `packages/core/src/session-file.ts`.
//!
//! Nineteen keys were observed under Claude Code 2.1.263; the ten listed in
//! `docs/pinned-internal-formats.md` are read, by name, and the rest fall on the floor with
//! the parse. Two rules the tests pin:
//!
//! - **Only a file named `<digits>.json` is opened.** The directory also holds
//!   `<pid>.<hash>.key` files ([`crate::paths::CLAUDE_SESSION_KEY_FILE`]), which are
//!   credential material; the name gate is the only thing standing between them and a read.
//! - **Nothing here fails.** A malformed file is skipped and counted; a missing field is
//!   `None`, or [`SessionStatus::Unknown`] for the status.
//!
//! One deliberate narrowing: a process id is a `u32` here ([`liveness::pid_from_number`]).
//! The TypeScript took any finite number from the file's `pid` field and any safe integer from
//! its name; a file whose `pid` is a number that cannot be a process id (`1.5`, `-3`, `0`,
//! `5e9`), or whose name spells a pid past `u32::MAX`, is counted as unusable here instead of
//! becoming a session that no liveness probe could ever answer for.

use std::path::Path;

use serde_json::Value;

use crate::files::{self, FileText, Listing};
use crate::json::{self, finite_number, non_empty_str};
use crate::liveness;
use crate::model::{SessionStatus, to_session_status};

/// A session file, parsed down to the fields Nazar depends on.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionFileEntry {
    /// The process id: the file's own `pid` field, else the one its name encodes.
    pub pid: u32,
    /// Identity of the bytes this entry was parsed from ([`content_identity`]): the same
    /// content always gives the same token, any edit gives a different one. The registry
    /// remembers a "this pid is dead" verdict against it (N-WP20).
    pub identity: String,
    /// `sessionId`.
    pub session_id: Option<String>,
    /// `cwd`.
    pub cwd: Option<String>,
    /// `startedAt`.
    pub started_at: Option<f64>,
    /// `kind`.
    pub kind: Option<String>,
    /// `name`.
    pub name: Option<String>,
    /// `status`, or unknown.
    pub status: SessionStatus,
    /// `updatedAt`.
    pub updated_at: Option<f64>,
    /// `statusUpdatedAt`.
    pub status_updated_at: Option<f64>,
    /// `version`.
    pub version: Option<String>,
}

/// One pass over the sessions directory.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SessionFileScan {
    /// The usable session files, in directory order.
    pub entries: Vec<SessionFileEntry>,
    /// Files that looked like session files but could not be used, plus one for a directory
    /// that exists and could not be listed.
    pub warnings: u64,
    /// The directory itself is missing, which is not an error.
    pub missing_directory: bool,
}

/// `^(\d+)\.json$`: the digits, or `None`.
fn session_file_digits(name: &str) -> Option<&str> {
    let digits = name.strip_suffix(".json")?;
    (!digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())).then_some(digits)
}

/// `<digits>.json` and nothing else: `<pid>.<hash>.key` must never match.
#[must_use]
pub fn is_session_file_name(name: &str) -> bool {
    session_file_digits(name).is_some()
}

/// The number a session file name encodes when it is a safe integer above zero, as the
/// TypeScript's `pidFromSessionFileName` accepted it (`Number("0001")` is 1). Not yet
/// narrowed to a process id: the file's own `pid` field may still replace it.
fn number_from_session_file_name(name: &str) -> Option<f64> {
    let digits = session_file_digits(name)?;
    let value: f64 = digits.parse().ok()?;
    (crate::js::is_safe_integer(value) && value > 0.0).then_some(value)
}

/// The pid a session file name encodes, or `None` when it is not one.
#[must_use]
pub fn pid_from_session_file_name(name: &str) -> Option<u32> {
    number_from_session_file_name(name).and_then(liveness::pid_from_number)
}

/// A cheap content identity for one session file: its length and a 32-bit FNV-1a hash of
/// its **UTF-16 code units**, as `charCodeAt` saw the decoded text, the hash in base 36.
/// Not a security digest; it answers "are these the bytes I looked at last time".
#[must_use]
pub fn content_identity(raw: &str) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    let mut length = 0usize;
    for unit in raw.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(0x0100_0193);
        length += 1;
    }
    format!("{length}:{}", base36(hash))
}

fn base36(mut value: u32) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if value == 0 {
        return "0".to_owned();
    }
    let mut out = Vec::new();
    while value > 0 {
        out.push(DIGITS[(value % 36) as usize]);
        value /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

fn read_string(record: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    record.get(key).and_then(non_empty_str).map(str::to_owned)
}

fn read_number(record: &serde_json::Map<String, Value>, key: &str) -> Option<f64> {
    record.get(key).and_then(finite_number)
}

/// Parse one session file. `file_name` supplies the pid, because the file name is the
/// entry's identity; the `pid` field wins when it is present. `None` for anything
/// unusable, which the caller counts.
#[must_use]
pub fn parse_session_file(file_name: &str, raw: &str) -> Option<SessionFileEntry> {
    let name_pid = number_from_session_file_name(file_name)?;
    let parsed = json::parse_lossy(raw).ok()?;
    let record = parsed.as_object()?;
    // The TypeScript's pid, then the narrowing to one a process can have.
    let pid = liveness::pid_from_number(read_number(record, "pid").unwrap_or(name_pid))?;
    Some(SessionFileEntry {
        pid,
        identity: content_identity(raw),
        session_id: read_string(record, "sessionId"),
        cwd: read_string(record, "cwd"),
        started_at: read_number(record, "startedAt"),
        kind: read_string(record, "kind"),
        name: read_string(record, "name"),
        status: to_session_status(record.get("status").unwrap_or(&Value::Null)),
        updated_at: read_number(record, "updatedAt"),
        status_updated_at: read_number(record, "statusUpdatedAt"),
        version: read_string(record, "version"),
    })
}

/// Read every session file in a directory. A missing directory is the normal state of a
/// machine with no session open and is reported, not counted.
#[must_use]
pub fn read_sessions_dir(dir: &Path) -> SessionFileScan {
    let names = match files::list_dir(dir) {
        Listing::Entries(entries) => entries,
        Listing::Missing => {
            return SessionFileScan {
                missing_directory: true,
                ..SessionFileScan::default()
            };
        }
        Listing::Failed(_) => {
            return SessionFileScan {
                warnings: 1,
                ..SessionFileScan::default()
            };
        }
    };

    let mut scan = SessionFileScan::default();
    for entry in names {
        if !is_session_file_name(&entry.name) {
            continue;
        }
        // A session that ended between the listing and the read, or a directory that
        // happens to be named like a file, is not a warning: the TypeScript's `catch` took
        // every read failure the same way.
        let FileText::Text(raw) = files::read_text(&dir.join(&entry.name), u64::MAX) else {
            continue;
        };
        match parse_session_file(&entry.name, &raw) {
            Some(parsed) => scan.entries.push(parsed),
            None => scan.warnings += 1,
        }
    }
    scan
}

#[cfg(test)]
mod tests {
    //! The pure tests of `packages/core/test/session-file.test.ts`, under the same names. The
    //! ones that read a directory are in `tests/session_file.rs`.

    use super::*;

    #[test]
    fn the_file_name_gate_accepts_only_digits_json() {
        for name in ["1.json", "1001.json", "15592.json"] {
            assert!(
                is_session_file_name(name),
                "{name} should be a session file"
            );
        }
        let key = format!("1001.{}.key", "0".repeat(64));
        for name in [
            key.as_str(),
            "1001.key",
            "1001.json.bak",
            "1001.JSON",
            "session.json",
            ".json",
            "",
            "1001",
            "a1001.json",
            "1001 .json",
        ] {
            assert!(
                !is_session_file_name(name),
                "{name} should not be a session file"
            );
        }
        // `\d` is ASCII in JavaScript: an Arabic-Indic digit is not a pid.
        assert!(!is_session_file_name("\u{661}\u{662}.json"));
    }

    #[test]
    fn unknown_fields_are_ignored_and_missing_fields_never_throw() {
        let entry = parse_session_file(
            "1001.json",
            r#"{"someFieldClaudeCodeAddsLater":{"nested":true},"status":"busy"}"#,
        )
        .expect("an entry");
        assert_eq!(entry.pid, 1001);
        assert_eq!(entry.status, SessionStatus::Busy);
        assert_eq!(entry.session_id, None);
        assert_eq!(entry.cwd, None);
        assert_eq!(entry.started_at, None);
    }

    #[test]
    fn a_missing_or_unrecognised_status_reads_as_unknown_never_as_running() {
        let status = |raw: &str| parse_session_file("1001.json", raw).map(|entry| entry.status);
        assert_eq!(status("{}"), Some(SessionStatus::Unknown));
        assert_eq!(
            status(r#"{"status":"transcending"}"#),
            Some(SessionStatus::Unknown)
        );
        assert_eq!(status(r#"{"status":7}"#), Some(SessionStatus::Unknown));
    }

    #[test]
    fn a_file_whose_name_is_not_a_pid_is_refused_outright() {
        assert_eq!(parse_session_file("1001.key", r#"{"pid":1001}"#), None);
        assert_eq!(pid_from_session_file_name("1001.json"), Some(1001));
        assert_eq!(pid_from_session_file_name("0.json"), None);
        assert_eq!(pid_from_session_file_name("nope.json"), None);
    }

    // Beyond the TypeScript suite.

    #[test]
    fn the_identity_is_length_and_fnv_over_utf16_units_in_base_36() {
        // Pinned against `contentIdentity` in the built TypeScript.
        assert_eq!(content_identity(""), "0:ztntfp");
        assert_eq!(content_identity("a"), "1:1r9wi7g");
        // An astral character is two units, as `raw.length` counted it.
        assert_eq!(content_identity("\u{1F4CA}"), "2:1fryfa");
        assert_ne!(content_identity("{\"a\":1}"), content_identity("{\"a\":2}"));
    }

    #[test]
    fn a_pid_that_cannot_be_a_process_is_unusable_not_a_session() {
        for raw in [
            r#"{"pid":1.5}"#,
            r#"{"pid":-3}"#,
            r#"{"pid":0}"#,
            r#"{"pid":5e9}"#,
        ] {
            assert_eq!(parse_session_file("1001.json", raw), None, "{raw}");
        }
        // A pid that is not a number at all is not "the field"; the name's pid stands.
        assert_eq!(
            parse_session_file("1001.json", r#"{"pid":"7"}"#).map(|entry| entry.pid),
            Some(1001)
        );
        assert_eq!(
            parse_session_file("1001.json", r#"{"pid":2002}"#).map(|entry| entry.pid),
            Some(2002)
        );
        assert_eq!(pid_from_session_file_name("99999999999.json"), None);
        // A name past `u32::MAX` is still a session file name; the file's own pid decides
        // (found by the differential check).
        assert_eq!(
            parse_session_file("99999999999.json", r#"{"pid":1001}"#).map(|entry| entry.pid),
            Some(1001)
        );
        assert_eq!(parse_session_file("99999999999.json", "{}"), None);
    }

    #[test]
    fn a_byte_order_mark_is_not_json_and_a_lone_surrogate_costs_a_character() {
        assert_eq!(parse_session_file("1001.json", "\u{FEFF}{}"), None);
        let entry = parse_session_file("1001.json", r#"{"name":"ab\ud83d"}"#).unwrap();
        assert_eq!(entry.name.as_deref(), Some("ab\u{FFFD}"));
    }
}
