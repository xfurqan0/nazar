//! The project-level status line, and why it makes two fields disappear. The port of the
//! live half of `packages/core/src/project-settings.ts`.
//!
//! Cost and context window come from a capture `nazar-statusline` writes on every
//! status-line redraw, and that wrapper is installed at the **user** level. Claude Code
//! merges a project's own settings over the user's, so a repository that sets `statusLine`
//! for itself *replaces* the wrapper: every session started inside it writes no capture and
//! shows no cost and no context window. From the canvas that looks like a bug in Nazar; it
//! is a settings file three directories away, and the only way anyone finds it is if the
//! tool says so.
//!
//! So this is the narrowest reader in the crate:
//!
//! 1. **Two files, read-only, one key.** `<cwd>/.claude/settings.json` and
//!    `<cwd>/.claude/settings.local.json`. The parser builds a new value from
//!    `statusLine.command` alone; permissions, hooks, environment variables and model
//!    choices are never read, kept or logged.
//! 2. **Slow to accuse.** A session with no capture is asked about only after
//!    [`CAPTURE_GRACE_MS`]: one that started seconds ago may not have redrawn yet, and a
//!    wrong explanation is worse than none. The join decides that; this module answers.
//!
//! # What was left out
//!
//! The TypeScript file also served `nazar doctor`, which the desktop application does not
//! have. None of this is ported: `readUserStatusLine` and its install dating
//! (`installedAt`, the `settings.json.nazar-bak-*` listing, `CLAUDE_USER_SETTINGS`,
//! `WRAPPER_BACKUP_PREFIX`), `UserStatusLine`, the upward walk
//! (`readProjectStatusLinesUpward`, `UpwardOptions`, `MAX_SETTINGS_ANCESTORS`, `samePath`)
//! and the backslash heuristic (`hasUnquotedBackslash`). With them goes the only reader of
//! `~/.claude/settings.json`: this crate never opens the user-level settings file.
//!
//! One deliberate difference: a settings file over [`MAX_SETTINGS_FILE_BYTES`] is treated as
//! unreadable — "this project says nothing" — rather than read whole.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::Value;

use crate::files::{self, FileText};
use crate::poll::{SharedClock, SystemClock};
use crate::{js, json};

/// A project's own settings, merged by Claude Code over the user's.
pub const CLAUDE_PROJECT_SETTINGS: &str = "<cwd>/.claude/settings.json";

/// The same, not committed to the repository. Merged over the one above.
pub const CLAUDE_PROJECT_SETTINGS_LOCAL: &str = "<cwd>/.claude/settings.local.json";

/// File names, in merge order: the later one wins where both set a key.
pub const PROJECT_SETTINGS_FILES: [&str; 2] = ["settings.json", "settings.local.json"];

/// The wrapper's own binary. A project pointing at it is not an override.
pub const WRAPPER_COMMAND: &str = "nazar-statusline";

/// Longest command string carried out of a settings file, in UTF-16 code units.
pub const MAX_COMMAND_LENGTH: usize = 200;

/// Largest settings file this reader opens.
pub const MAX_SETTINGS_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// How long a session may be alive with no capture before the reason is worth looking
/// for: long past the first redraw of any session doing anything, short enough that the
/// hint appears while the user is still looking at the card.
pub const CAPTURE_GRACE_MS: f64 = 90_000.0;

/// How long a probe's answer is trusted: a settings file changes about as often as a
/// repository is cloned.
pub const DEFAULT_PROBE_TTL_MS: f64 = 5.0 * 60_000.0;

/// One project settings file that declares a status line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectStatusLine {
    /// The file that declared it.
    pub file: PathBuf,
    /// `statusLine.command`, capped. Absent when the key carried no command.
    pub command: Option<String>,
    /// True when this status line is **not** the wrapper, and therefore displaces it.
    pub overrides: bool,
}

/// The status line one settings file declares, if it declares one.
///
/// `statusLine` is observed as an object with `type` and `command`, and a bare string has
/// been accepted too; both are handled, and anything else that is merely *present* still
/// counts as an override, because what matters is that the project set the key at all.
/// Malformed JSON is no evidence of anything and answers `None`, as no key would.
#[must_use]
pub fn status_line_of(raw: &str, file: &Path) -> Option<ProjectStatusLine> {
    let parsed = json::parse_lossy(raw).ok()?;
    let declared = json::as_record(&parsed)?.get("statusLine")?;
    if declared.is_null() {
        return None;
    }
    let declared_command = match declared {
        Value::Object(record) => record.get("command"),
        Value::String(_) => Some(declared),
        _ => None,
    };
    let command = declared_command
        .and_then(json::non_empty_str)
        .map(|command| js::head16(command, MAX_COMMAND_LENGTH));
    // A key with no command displaces the user-level one as surely as one with a command.
    let overrides = command
        .as_deref()
        .is_none_or(|command| !command.contains(WRAPPER_COMMAND));
    Some(ProjectStatusLine {
        file: file.to_path_buf(),
        command,
        overrides,
    })
}

/// Read a project's two settings files. Neither existing is the normal case.
///
/// Both are read: `settings.local.json` is merged last and can introduce a `statusLine` the
/// committed file never had. Absent, unreadable, or a directory: all three mean "this
/// project says nothing about the status line".
#[must_use]
pub fn read_project_status_lines(cwd: &Path) -> Vec<ProjectStatusLine> {
    let mut found = Vec::new();
    for name in PROJECT_SETTINGS_FILES {
        let file = cwd.join(".claude").join(name);
        let FileText::Text(raw) = files::read_text(&file, MAX_SETTINGS_FILE_BYTES) else {
            continue;
        };
        if let Some(declared) = status_line_of(&raw, &file) {
            found.push(declared);
        }
    }
    found
}

/// The overriding declarations among a project's, in merge order.
#[must_use]
pub fn overrides_in(lines: &[ProjectStatusLine]) -> Vec<ProjectStatusLine> {
    lines
        .iter()
        .filter(|line| line.overrides)
        .cloned()
        .collect()
}

/// How the probe reads one working directory: [`read_project_status_lines`] unless a test
/// injects another. An `Err` is a failed read, which the probe caches as "says nothing".
pub type ProbeRead = Arc<dyn Fn(&str) -> Result<Vec<ProjectStatusLine>, String> + Send + Sync>;

/// How a probe is built.
#[derive(Clone)]
pub struct ProbeOptions {
    /// How long an answer is trusted before the directory is read again.
    pub ttl_ms: f64,
    /// The clock the TTL is measured on.
    pub clock: SharedClock,
    /// The reader; `None` is the real filesystem.
    pub read: Option<ProbeRead>,
}

impl Default for ProbeOptions {
    fn default() -> Self {
        ProbeOptions {
            ttl_ms: DEFAULT_PROBE_TTL_MS,
            clock: Arc::new(SystemClock),
            read: None,
        }
    }
}

impl std::fmt::Debug for ProbeOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeOptions")
            .field("ttl_ms", &self.ttl_ms)
            .field("read", &self.read.is_some())
            .finish_non_exhaustive()
    }
}

/// One directory, as the probe last saw it.
#[derive(Debug, Clone)]
struct Probed {
    at: f64,
    lines: Vec<ProjectStatusLine>,
}

/// A cache in front of [`read_project_status_lines`], keyed by working directory.
///
/// The join builds its snapshot synchronously and must not read a file inside it, so the
/// probe is split: [`lookup`](Self::lookup) and [`overrides`](Self::overrides) answer from
/// the cache without touching the disk, and [`probe`](Self::probe) reads. Every method takes
/// `&self`, so one probe can be shared (`Arc`) between the join and whatever thread it
/// probes on; two probes of one directory at once read it once. The TypeScript fired the
/// probe and forgot it, so a verdict appeared one publish after the grace period; a join
/// that probes on its own thread keeps that, one that probes inline answers a publish
/// earlier.
pub struct ProjectStatusLineProbe {
    cache: Mutex<HashMap<String, Probed>>,
    pending: Mutex<HashSet<String>>,
    ttl_ms: f64,
    clock: SharedClock,
    read: ProbeRead,
}

impl std::fmt::Debug for ProjectStatusLineProbe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectStatusLineProbe")
            .field("ttl_ms", &self.ttl_ms)
            .finish_non_exhaustive()
    }
}

impl Default for ProjectStatusLineProbe {
    fn default() -> Self {
        ProjectStatusLineProbe::new(ProbeOptions::default())
    }
}

impl ProjectStatusLineProbe {
    /// A probe with nothing cached.
    #[must_use]
    pub fn new(options: ProbeOptions) -> Self {
        ProjectStatusLineProbe {
            cache: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashSet::new()),
            ttl_ms: options.ttl_ms,
            clock: options.clock,
            read: options.read.unwrap_or_else(|| {
                Arc::new(|cwd: &str| Ok(read_project_status_lines(Path::new(cwd))))
            }),
        }
    }

    /// What is known about this directory right now, without reading anything.
    #[must_use]
    pub fn lookup(&self, cwd: &str) -> Option<Vec<ProjectStatusLine>> {
        self.cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(cwd)
            .map(|probed| probed.lines.clone())
    }

    /// True when this directory declares a status line that is not the wrapper. A
    /// directory nobody has read is unknown, and unknown draws nothing.
    #[must_use]
    pub fn overrides(&self, cwd: Option<&str>) -> bool {
        let Some(cwd) = cwd else { return false };
        self.cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(cwd)
            .is_some_and(|probed| probed.lines.iter().any(|line| line.overrides))
    }

    /// Read this directory unless a fresh answer is already held or a read of it is in
    /// flight. Never fails: a failed read is a directory that says nothing.
    pub fn probe(&self, cwd: &str) {
        let now = self.clock.now_ms();
        {
            let cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            if cache
                .get(cwd)
                .is_some_and(|held| now - held.at < self.ttl_ms)
            {
                return;
            }
        }
        if !self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(cwd.to_owned())
        {
            return;
        }
        let lines = (self.read)(cwd).unwrap_or_default();
        let at = self.clock.now_ms();
        self.cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(cwd.to_owned(), Probed { at, lines });
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(cwd);
    }

    /// Forget everything.
    pub fn clear(&self) {
        self.cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

#[cfg(test)]
mod tests {
    //! `packages/core/test/project-settings.test.ts`, under the same names: the parser as
    //! strings and the probe with an injected reader. The tests over real directories are
    //! in `tests/project_settings.rs`; the doctor-only tests are not ported (module docs).

    use super::*;
    use crate::poll::ManualClock;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn of(raw: &str) -> Option<ProjectStatusLine> {
        status_line_of(raw, Path::new("f"))
    }

    #[test]
    fn a_status_line_with_no_readable_command_still_displaces_the_user_level_one() {
        assert_eq!(
            of(r#"{"statusLine":{"type":"command"}}"#).map(|l| l.overrides),
            Some(true)
        );
        assert_eq!(of(r#"{"statusLine":{}}"#).map(|l| l.overrides), Some(true));
        assert_eq!(
            of(r#"{"statusLine":{"command":""}}"#).map(|l| l.overrides),
            Some(true)
        );
        assert_eq!(
            of(r#"{"statusLine":{"type":"command"}}"#).and_then(|l| l.command),
            None
        );
    }

    #[test]
    fn a_bare_string_status_line_is_read_the_same_way() {
        assert_eq!(
            of(r#"{"statusLine":"my-prompt"}"#).map(|l| l.overrides),
            Some(true)
        );
        assert_eq!(
            of(&format!(r#"{{"statusLine":"{WRAPPER_COMMAND} --json"}}"#)).map(|l| l.overrides),
            Some(false)
        );
    }

    #[test]
    fn an_absent_null_or_non_object_document_says_nothing() {
        for raw in ["{}", r#"{"statusLine":null}"#, "[]", "\"a string\"", ""] {
            assert_eq!(of(raw), None, "{raw}");
        }
    }

    #[test]
    fn a_wrapper_command_survives_being_wrapped_in_something_else() {
        for command in [
            WRAPPER_COMMAND.to_owned(),
            format!("{WRAPPER_COMMAND} --chain"),
            format!("sh -c \"{WRAPPER_COMMAND}\""),
            format!(r"C:\\Users\\me\\.nazar\\bin\\{WRAPPER_COMMAND}.exe"),
        ] {
            let raw = json!({ "statusLine": { "command": command } }).to_string();
            assert_eq!(of(&raw).map(|l| l.overrides), Some(false), "{command}");
        }
    }

    #[test]
    fn a_command_longer_than_the_cap_is_truncated_not_carried_whole() {
        let long = format!("x{}", "y".repeat(500));
        let read = of(&json!({ "statusLine": { "command": long } }).to_string()).unwrap();
        assert_eq!(
            js::len16(read.command.as_deref().unwrap()),
            MAX_COMMAND_LENGTH
        );
        assert!(read.overrides);
    }

    fn counting_probe(
        clock: Arc<ManualClock>,
        reads: Arc<AtomicUsize>,
        ttl_ms: f64,
    ) -> ProjectStatusLineProbe {
        ProjectStatusLineProbe::new(ProbeOptions {
            ttl_ms,
            clock,
            read: Some(Arc::new(move |cwd: &str| {
                reads.fetch_add(1, Ordering::SeqCst);
                Ok(if cwd == "/over" {
                    vec![ProjectStatusLine {
                        file: PathBuf::from("/over/.claude/settings.json"),
                        command: None,
                        overrides: true,
                    }]
                } else {
                    Vec::new()
                })
            })),
        })
    }

    #[test]
    fn the_probe_answers_nothing_until_it_has_read_then_answers_from_the_cache() {
        let clock = Arc::new(ManualClock::new(1_000.0));
        let reads = Arc::new(AtomicUsize::new(0));
        let probe = counting_probe(clock.clone(), reads.clone(), 10_000.0);

        assert_eq!(
            probe.lookup("/over"),
            None,
            "a directory nobody has read is unknown"
        );
        assert!(
            !probe.overrides(Some("/over")),
            "unknown draws nothing, never a guess"
        );

        probe.probe("/over");
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        assert!(probe.overrides(Some("/over")));

        probe.probe("/over");
        assert_eq!(
            reads.load(Ordering::SeqCst),
            1,
            "inside the TTL it does not read again"
        );

        clock.advance(10_001.0);
        probe.probe("/over");
        assert_eq!(reads.load(Ordering::SeqCst), 2, "past the TTL it does");
    }

    #[test]
    fn the_probe_never_rejects_and_a_failed_read_is_an_empty_answer() {
        let probe = ProjectStatusLineProbe::new(ProbeOptions {
            read: Some(Arc::new(|_: &str| Err("EACCES".to_owned()))),
            ..ProbeOptions::default()
        });
        probe.probe("/nope");
        assert_eq!(probe.lookup("/nope"), Some(Vec::new()));
        assert!(!probe.overrides(Some("/nope")));
    }

    #[test]
    fn the_probe_de_duplicates_concurrent_reads_of_one_directory() {
        use std::sync::mpsc;
        let reads = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let counter = reads.clone();
        let probe = Arc::new(ProjectStatusLineProbe::new(ProbeOptions {
            read: Some(Arc::new(move |_: &str| {
                counter.fetch_add(1, Ordering::SeqCst);
                let _ = entered_tx.send(());
                let _ = release_rx.lock().unwrap().recv();
                Ok(Vec::new())
            })),
            ..ProbeOptions::default()
        }));
        let first = {
            let probe = probe.clone();
            std::thread::spawn(move || probe.probe("/slow"))
        };
        entered_rx.recv().expect("the first read starts");
        // The first read is in flight: a second probe of the same directory returns.
        probe.probe("/slow");
        release_tx.send(()).unwrap();
        first.join().unwrap();
        assert_eq!(
            reads.load(Ordering::SeqCst),
            1,
            "a publish every two seconds must not stack reads on one directory"
        );
    }

    #[test]
    fn the_probe_answers_false_for_a_session_with_no_working_directory() {
        assert!(!ProjectStatusLineProbe::default().overrides(None));
    }

    #[test]
    fn the_grace_period_is_long_past_a_first_status_line_redraw() {
        assert_eq!(CAPTURE_GRACE_MS, 90_000.0);
    }
}
