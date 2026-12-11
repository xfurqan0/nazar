//! The `~/.nazar/limits.json` reader. The port of `packages/core/src/limits-file.ts`.
//!
//! nazar-tray writes this file and nothing else reads it here. The contract is frozen at
//! `schemaVersion: 1` and lives in that repository (`docs/limits-contract.md`);
//! `fixtures/limits.sample.json` is the vendored copy of its sample, which is what the
//! tests parse.
//!
//! Four rules of that contract, because getting any of them wrong turns a monitor into a
//! liar:
//!
//! 1. **`percent` is optional and unknown is not zero.** A window that could not be read
//!    carries `state: "error"` and no percentage; it reaches the canvas with `percent`
//!    absent and is drawn grey, never as `0 %`.
//! 2. **Window keys are open-ended.** `five_hour`, `seven_day`, `seven_day_<model>`,
//!    `primary`, `secondary`, and whatever a later writer adds. The reader iterates the
//!    object, in the order `Object.entries` gives ([`js_entries`]), and hard-codes no set.
//! 3. **`state` and `source` are plain strings.** An unrecognised value is carried through
//!    as written, so an older Nazar next to a newer tray loses nothing.
//! 4. **`binding` is recomputed** ([`binding_window`]): the contract says a consumer that
//!    disagrees with the file should trust its own arithmetic.
//!
//! The window and provider types are the model's [`QuotaWindow`] and [`QuotaProvider`]:
//! the TypeScript declared `QuotaWindow = LimitsWindow`, so one type serves both.
//!
//! Two deliberate differences from the TypeScript, neither reachable by a file nazar-tray
//! writes: a file over [`MAX_LIMITS_FILE_BYTES`] is refused as `too large` rather than
//! read whole, and an I/O error is named by its Node code where one maps
//! ([`node_error_code`]) and `unreadable` otherwise.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Map, Value};

use crate::files::{self, FileText, Stat};
use crate::model::{QuotaProvider, QuotaWindow};
use crate::poll::{Pass, Refresh};
use crate::{date, js, json};

/// The contract version this reader understands. A bump is breaking.
pub const LIMITS_SCHEMA_VERSION: f64 = 1.0;

/// Longest string carried out of the document, in UTF-16 code units. The cut is a plain
/// `slice`, not marked.
pub const MAX_LIMITS_STRING: usize = 200;

/// Largest file this reader opens. nazar-tray's documents are around a kilobyte.
pub const MAX_LIMITS_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// One quota window as the file spells it: the model's own type.
pub type LimitsWindow = QuotaWindow;

/// One provider block as the file spells it: the model's own type.
pub type LimitsProvider = QuotaProvider;

/// The whole document, parsed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LimitsDocument {
    /// Always [`LIMITS_SCHEMA_VERSION`]: any other version is refused.
    pub schema_version: f64,
    /// Epoch ms: when the tray last wrote the file, which is when it changed.
    pub updated_at: Option<f64>,
    /// The providers, in the document's order.
    pub providers: Vec<LimitsProvider>,
}

/// One pass over the file. Absent is the normal case, not an error.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LimitsScan {
    /// False when the file does not exist: nazar-tray is not installed.
    pub configured: bool,
    /// The document, when it parsed.
    pub document: Option<LimitsDocument>,
    /// Why the file could not be used, when it exists and could not be.
    pub error: Option<String>,
    /// `mtimeMs` of the file.
    pub file_at: Option<f64>,
}

/// A non-empty string, cut to [`MAX_LIMITS_STRING`] units.
fn read_string(value: Option<&Value>) -> Option<String> {
    let text = json::non_empty_str(value?)?;
    Some(js::head16(text, MAX_LIMITS_STRING))
}

fn read_number(value: Option<&Value>) -> Option<f64> {
    json::finite_number(value?)
}

/// `readStamp()`: an RFC 3339 stamp as epoch ms, cut to 200 units first.
#[must_use]
pub fn read_stamp(value: &Value) -> Option<f64> {
    date::parse_value_capped(value, MAX_LIMITS_STRING)
}

fn stamp(value: Option<&Value>) -> Option<f64> {
    read_stamp(value?)
}

/// A percentage as written. Values outside 0-100 are dropped, not clamped.
fn read_percent(value: Option<&Value>) -> Option<f64> {
    read_number(value).filter(|percent| (0.0..=100.0).contains(percent))
}

/// Whether `key` is an array index (`"0"` to `"4294967294"`, no leading zero), which
/// `Object.entries` lists first, in numeric order.
fn array_index(key: &str) -> Option<u32> {
    if key.is_empty() || key.len() > 10 || !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if key.len() > 1 && key.starts_with('0') {
        return None;
    }
    let value: u64 = key.parse().ok()?;
    u32::try_from(value).ok().filter(|index| *index != u32::MAX)
}

/// `Object.entries(record)` in JavaScript's order: array-index keys ascending, then every
/// other key in the order the document wrote it (a duplicate key keeps its first place and
/// its last value, which `serde_json`'s `preserve_order` map already does).
#[must_use]
pub fn js_entries(record: &Map<String, Value>) -> Vec<(&str, &Value)> {
    let mut indexed: Vec<(u32, &str, &Value)> = Vec::new();
    let mut named: Vec<(&str, &Value)> = Vec::new();
    for (key, value) in record {
        match array_index(key) {
            Some(index) => indexed.push((index, key.as_str(), value)),
            None => named.push((key.as_str(), value)),
        }
    }
    indexed.sort_by_key(|entry| entry.0);
    indexed
        .into_iter()
        .map(|(_, key, value)| (key, value))
        .chain(named)
        .collect()
}

fn parse_window(key: &str, value: &Value) -> Option<LimitsWindow> {
    let record = json::as_record(value)?;
    // `state` is required by the contract precisely because there is no safe default.
    let state = read_string(record.get("state"))?;
    Some(LimitsWindow {
        key: key.to_owned(),
        percent: read_percent(record.get("percent")),
        resets_at: stamp(record.get("resetsAt")),
        window_minutes: read_number(record.get("windowMinutes")).filter(|minutes| *minutes > 0.0),
        state,
        error: read_string(record.get("error")),
        model: read_string(record.get("model")),
        detailed: (record.get("detailed") == Some(&Value::Bool(true))).then_some(true),
    })
}

/// JavaScript's `a < b` on two strings: UTF-16 code unit order.
fn less16(a: &str, b: &str) -> bool {
    a.encode_utf16().lt(b.encode_utf16())
}

/// The window with the highest percentage.
///
/// Ties go to the shorter `window_minutes`, then to the smaller key. A window with **no**
/// percentage never binds — "I could not read it" is not a constraint — so a provider whose
/// windows are all unknown has none.
#[must_use]
pub fn binding_window(windows: &[LimitsWindow]) -> Option<String> {
    let mut best: Option<&LimitsWindow> = None;
    for window in windows {
        let Some(percent) = window.percent else {
            continue;
        };
        let Some(current) = best else {
            best = Some(window);
            continue;
        };
        let theirs_percent = current.percent.unwrap_or(-1.0);
        if percent > theirs_percent {
            best = Some(window);
            continue;
        }
        if percent < theirs_percent {
            continue;
        }
        let mine = window.window_minutes.unwrap_or(f64::INFINITY);
        let theirs = current.window_minutes.unwrap_or(f64::INFINITY);
        if mine < theirs || (mine == theirs && less16(&window.key, &current.key)) {
            best = Some(window);
        }
    }
    best.map(|window| window.key.clone())
}

fn parse_provider(name: &str, value: &Value) -> Option<LimitsProvider> {
    let record = json::as_record(value)?;
    let configured = record.get("configured")?.as_bool()?;

    let mut windows = Vec::new();
    if let Some(source) = record.get("windows").and_then(json::as_record) {
        // The key set is open-ended by contract: iterate, never hard-code.
        for (key, raw) in js_entries(source) {
            if let Some(window) = parse_window(key, raw) {
                windows.push(window);
            }
        }
    }

    // Recomputed rather than trusted.
    let binding = binding_window(&windows).or_else(|| read_string(record.get("binding")));
    Some(LimitsProvider {
        name: name.to_owned(),
        configured,
        plan: read_string(record.get("plan")),
        source: read_string(record.get("source")),
        source_at: stamp(record.get("sourceAt")),
        binding,
        windows,
    })
}

/// Parse the document, or say why it could not be used.
///
/// A version other than 1 is refused by name rather than parsed hopefully: the contract
/// says a bump is a breaking change.
///
/// # Errors
///
/// The reason, in the TypeScript's words: `not valid JSON`, `the top level is not an
/// object`, `no schemaVersion`, `schemaVersion <n>, and this build reads 1`, `no providers
/// object`.
pub fn parse_limits_document(raw: &str) -> Result<LimitsDocument, String> {
    let parsed = json::parse_lossy(raw).map_err(|_| "not valid JSON".to_owned())?;
    let record = json::as_record(&parsed).ok_or("the top level is not an object")?;

    let schema_version = read_number(record.get("schemaVersion")).ok_or("no schemaVersion")?;
    if schema_version != LIMITS_SCHEMA_VERSION {
        return Err(format!(
            "schemaVersion {}, and this build reads {}",
            js::number_to_string(schema_version),
            js::number_to_string(LIMITS_SCHEMA_VERSION)
        ));
    }

    let source = record
        .get("providers")
        .and_then(json::as_record)
        .ok_or("no providers object")?;
    let providers = js_entries(source)
        .into_iter()
        .filter_map(|(name, value)| parse_provider(name, value))
        .collect();

    Ok(LimitsDocument {
        schema_version,
        updated_at: stamp(record.get("updatedAt")),
        providers,
    })
}

/// The code Node would have put on an I/O error, where one maps; `unreadable` otherwise.
#[must_use]
pub fn node_error_code(error: &std::io::Error) -> String {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::PermissionDenied => "EACCES",
        ErrorKind::NotFound => "ENOENT",
        ErrorKind::NotADirectory => "ENOTDIR",
        ErrorKind::IsADirectory => "EISDIR",
        ErrorKind::ResourceBusy => "EBUSY",
        ErrorKind::Interrupted => "EINTR",
        ErrorKind::InvalidInput => "EINVAL",
        _ => "unreadable",
    }
    .to_owned()
}

/// One read of `~/.nazar/limits.json`. Nothing here fails: every outcome is a scan.
#[must_use]
pub fn read_limits_file(file: &Path) -> LimitsScan {
    let not_configured = LimitsScan::default();
    let file_at = match files::stat(file) {
        Stat::Missing => return not_configured,
        Stat::Failed(error) => {
            return LimitsScan {
                error: Some(node_error_code(&error)),
                ..not_configured
            };
        }
        Stat::Found(info) if !info.is_file => return not_configured,
        Stat::Found(info) => info.mtime_ms,
    };

    let raw = match files::read_text(file, MAX_LIMITS_FILE_BYTES) {
        FileText::Missing => return not_configured,
        FileText::Failed(error) => {
            return LimitsScan {
                configured: true,
                error: Some(node_error_code(&error)),
                file_at,
                ..not_configured
            };
        }
        FileText::TooLarge => {
            return LimitsScan {
                configured: true,
                error: Some("too large".to_owned()),
                file_at,
                ..not_configured
            };
        }
        FileText::Text(raw) => raw,
    };

    match parse_limits_document(&raw) {
        Ok(document) => LimitsScan {
            configured: true,
            document: Some(document),
            file_at,
            error: None,
        },
        Err(error) => LimitsScan {
            configured: true,
            error: Some(error),
            file_at,
            document: None,
        },
    }
}

/* ------------------------------------------------------------------ *
 * The watcher
 * ------------------------------------------------------------------ */

/// The latest scan, shared between the reader's thread and whoever reads it (the join).
pub type SharedLimitsScan = Arc<Mutex<LimitsScan>>;

/// What decides whether a pass is a change: `[configured, error, document]`, as the
/// TypeScript fingerprinted it. `file_at` is deliberately not in it.
type LimitsPrint = (bool, Option<String>, Option<LimitsDocument>);

/// `~/.nazar/limits.json`, refreshed on the poll floor with a watch on top.
///
/// The tray writes the file **only when its content changes**, atomically, by rename,
/// which is the case a watch on a file handles worst; the poll is the floor here and not a
/// fallback. A [`Refresh`] reader: run it with [`crate::poll::Poller`].
#[derive(Debug)]
pub struct LimitsWatcher {
    file: PathBuf,
    shared: SharedLimitsScan,
    print: Option<LimitsPrint>,
    subscribers: Vec<Sender<LimitsScan>>,
}

impl LimitsWatcher {
    /// A watcher for `file` ([`crate::paths::nazar_limits_path`] on a real machine).
    #[must_use]
    pub fn new(file: impl Into<PathBuf>) -> Self {
        LimitsWatcher {
            file: file.into(),
            shared: Arc::new(Mutex::new(LimitsScan::default())),
            print: None,
            subscribers: Vec::new(),
        }
    }

    /// The file it reads.
    #[must_use]
    pub fn file(&self) -> &Path {
        &self.file
    }

    /// The last pass. Cheap; never touches the disk.
    #[must_use]
    pub fn snapshot(&self) -> LimitsScan {
        self.shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The last pass, shared: hold this and hand the watcher to a poller.
    #[must_use]
    pub fn shared(&self) -> SharedLimitsScan {
        Arc::clone(&self.shared)
    }

    /// A channel that receives every scan that changed what is drawn. The first pass is
    /// always one: nothing was known before it.
    pub fn subscribe(&mut self) -> Receiver<LimitsScan> {
        let (tx, rx) = mpsc::channel();
        self.subscribers.push(tx);
        rx
    }

    /// One pass. True when it was a change.
    pub fn refresh_now(&mut self) -> bool {
        let next = read_limits_file(&self.file);
        let print = (next.configured, next.error.clone(), next.document.clone());
        *self.shared.lock().unwrap_or_else(PoisonError::into_inner) = next.clone();
        if self.print.as_ref() == Some(&print) {
            return false;
        }
        self.print = Some(print);
        self.subscribers.retain(|tx| tx.send(next.clone()).is_ok());
        true
    }
}

impl Refresh for LimitsWatcher {
    fn refresh(&mut self, pass: &mut Pass) {
        // The file is absent whenever nazar-tray is not installed; the poll notices the
        // moment it appears.
        pass.watch(self.file.clone());
        self.refresh_now();
    }
}

#[cfg(test)]
mod tests {
    //! `packages/core/test/limits-file.test.ts`, under the same names: the tests that need
    //! no file of their own. The four that write one are in `tests/limits_file.rs`.

    use super::*;
    use serde_json::json;

    fn sample() -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/limits.sample.json");
        std::fs::read_to_string(path).expect("the vendored sample")
    }

    fn at(text: &str) -> Option<f64> {
        date::parse(text)
    }

    fn parse(value: &Value) -> LimitsDocument {
        parse_limits_document(&value.to_string()).expect("a document")
    }

    fn window(key: &str, percent: Option<f64>, minutes: Option<f64>) -> LimitsWindow {
        LimitsWindow {
            key: key.to_owned(),
            state: "ok".to_owned(),
            percent,
            window_minutes: minutes,
            ..LimitsWindow::default()
        }
    }

    #[test]
    fn nazar_trays_own_sample_parses_into_both_providers_and_every_window() {
        let document = parse_limits_document(&sample()).expect("the vendored sample must parse");
        assert_eq!(document.schema_version, 1.0);
        assert_eq!(document.updated_at, at("2026-09-06T21:12:34Z"));
        let names: Vec<&str> = document.providers.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["claude", "codex"]);

        let claude = &document.providers[0];
        assert!(claude.configured);
        assert_eq!(claude.plan.as_deref(), Some("max_20x"));
        assert_eq!(claude.source.as_deref(), Some("endpoint"));
        assert_eq!(claude.source_at, at("2026-09-06T21:12:30Z"));
        let keys: Vec<&str> = claude.windows.iter().map(|w| w.key.as_str()).collect();
        assert_eq!(keys, ["five_hour", "seven_day", "seven_day_fable"]);

        let scoped = claude
            .windows
            .iter()
            .find(|w| w.key == "seven_day_fable")
            .unwrap();
        assert_eq!(scoped.percent, Some(23.0));
        assert_eq!(scoped.model.as_deref(), Some("Fable"));
        assert_eq!(scoped.detailed, Some(true));
        assert_eq!(scoped.window_minutes, Some(10_080.0));
        assert_eq!(scoped.resets_at, at("2026-09-12T02:00:00Z"));
        assert_eq!(claude.binding.as_deref(), Some("seven_day_fable"));

        let codex = &document.providers[1];
        assert_eq!(codex.plan.as_deref(), Some("plus"));
        assert_eq!(codex.binding.as_deref(), Some("secondary"));
        assert_eq!(codex.windows.len(), 2);
    }

    #[test]
    fn a_window_with_no_percentage_stays_unknown_and_never_becomes_zero() {
        let document = parse(&json!({
            "schemaVersion": 1,
            "providers": { "claude": { "configured": true, "windows": {
                "seven_day": { "windowMinutes": 10_080, "state": "error",
                               "error": "the usage endpoint did not answer" },
            } } },
        }));
        let window = &document.providers[0].windows[0];
        assert_eq!(
            window.percent, None,
            "unknown must not be rendered as a number"
        );
        assert_eq!(window.state, "error");
        assert_eq!(
            window.error.as_deref(),
            Some("the usage endpoint did not answer")
        );
        assert_eq!(document.providers[0].binding, None);
    }

    #[test]
    fn an_unrecognised_window_key_and_an_unrecognised_state_both_survive() {
        let document = parse(&json!({
            "schemaVersion": 1,
            "providers": { "claude": { "configured": true, "source": "something-new", "windows": {
                "thirty_day": { "percent": 5, "windowMinutes": 43_200, "state": "degraded" },
            } } },
        }));
        let provider = &document.providers[0];
        assert_eq!(provider.source.as_deref(), Some("something-new"));
        assert_eq!(provider.windows[0].key, "thirty_day");
        assert_eq!(provider.windows[0].state, "degraded");
    }

    #[test]
    fn a_window_with_no_state_is_not_a_window_there_is_no_safe_default() {
        let document = parse(&json!({
            "schemaVersion": 1,
            "providers": { "claude": { "configured": true, "windows": { "five_hour": { "percent": 10 } } } },
        }));
        assert!(document.providers[0].windows.is_empty());
    }

    #[test]
    fn a_provider_with_no_configured_flag_is_not_a_provider() {
        let document =
            parse(&json!({ "schemaVersion": 1, "providers": { "claude": { "windows": {} } } }));
        assert!(document.providers.is_empty());
    }

    #[test]
    fn a_version_bump_is_refused_by_name_rather_than_parsed_hopefully() {
        let error = parse_limits_document(r#"{"schemaVersion":2,"providers":{}}"#).unwrap_err();
        assert!(error.contains("schemaVersion 2"), "{error}");
    }

    #[test]
    fn a_malformed_document_says_why_and_never_throws() {
        for (raw, needle) in [
            ("", "JSON"),
            ("{ half", "JSON"),
            ("[]", "top level"),
            (r#"{"providers":{}}"#, "schemaVersion"),
            (r#"{"schemaVersion":1}"#, "providers"),
        ] {
            let error = parse_limits_document(raw).unwrap_err();
            assert!(error.contains(needle), "{raw}: {error}");
        }
    }

    #[test]
    fn binding_highest_percent_ties_to_the_shorter_window_then_the_smaller_key() {
        assert_eq!(
            binding_window(&[
                window("a", Some(10.0), Some(300.0)),
                window("b", Some(40.0), Some(10_080.0)),
            ])
            .as_deref(),
            Some("b")
        );
        assert_eq!(
            binding_window(&[
                window("weekly", Some(40.0), Some(10_080.0)),
                window("five", Some(40.0), Some(300.0)),
            ])
            .as_deref(),
            Some("five"),
            "a tie goes to the window that resets sooner"
        );
        assert_eq!(
            binding_window(&[
                window("b", Some(40.0), Some(300.0)),
                window("a", Some(40.0), Some(300.0)),
            ])
            .as_deref(),
            Some("a")
        );
        let unread = LimitsWindow {
            key: "a".into(),
            state: "error".into(),
            ..LimitsWindow::default()
        };
        assert_eq!(
            binding_window(&[unread]),
            None,
            "a window nobody could read is not a constraint"
        );
    }

    #[test]
    fn a_missing_file_is_not_configured_not_an_error() {
        let scan = read_limits_file(&std::env::temp_dir().join("nazar-no-such-limits-9c1.json"));
        assert!(!scan.configured);
        assert_eq!(scan.document, None);
        assert_eq!(scan.error, None);
    }

    // Beyond the TypeScript suite.

    #[test]
    fn keys_come_out_in_javascripts_order() {
        let document = parse_limits_document(
            r#"{"schemaVersion":1,"providers":{"b":{"configured":true},"10":{"configured":true},
                "a":{"configured":false},"2":{"configured":true},"01":{"configured":true},
                "b":{"configured":false}}}"#,
        )
        .unwrap();
        let names: Vec<(&str, bool)> = document
            .providers
            .iter()
            .map(|p| (p.name.as_str(), p.configured))
            .collect();
        // Array indices first, ascending; then the rest as written; a duplicate keeps its
        // first place and its last value.
        assert_eq!(
            names,
            [
                ("2", true),
                ("10", true),
                ("b", false),
                ("a", false),
                ("01", true)
            ]
        );
        assert_eq!(array_index("4294967294"), Some(4_294_967_294));
        assert_eq!(array_index("4294967295"), None);
        assert_eq!(array_index("-1"), None);
    }

    #[test]
    fn strings_are_cut_at_two_hundred_units_and_percentages_are_never_clamped() {
        let long = "x".repeat(500);
        let document = parse(&json!({
            "schemaVersion": 1.0,
            "providers": { "p": { "configured": true, "plan": long, "binding": "kept", "windows": {
                "w": { "state": "ok", "percent": 100.5, "windowMinutes": 0, "detailed": false },
                "v": { "state": "ok", "percent": -0.5, "resetsAt": "2026-09-12T02:00:00" },
            } } },
        }));
        let provider = &document.providers[0];
        assert_eq!(js::len16(provider.plan.as_deref().unwrap()), 200);
        assert_eq!(
            provider.binding.as_deref(),
            Some("kept"),
            "no window binds, so the file's own is kept"
        );
        assert!(provider.windows.iter().all(|w| w.percent.is_none()
            && w.window_minutes.is_none()
            && w.detailed.is_none()
            && w.resets_at.is_none()));
        assert_eq!(
            parse_limits_document(r#"{"schemaVersion":1.5,"providers":{}}"#).unwrap_err(),
            "schemaVersion 1.5, and this build reads 1"
        );
    }
}
