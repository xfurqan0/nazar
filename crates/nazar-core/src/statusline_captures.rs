//! The status-line capture reader. The port of `packages/core/src/statusline-captures.ts`.
//!
//! `nazar-statusline` — a nazar-tray binary, not ours — is installed as Claude Code's
//! `statusLine.command`. On every redraw it writes the whole status-line payload, inside a
//! four-field envelope, to `~/.nazar/statusline/<session_id>.json`. That payload is the only
//! source for three things the transcript does not carry: what the run has cost, how full
//! the context window is, and (on Pro and Max) the two rate-limit windows.
//!
//! Two rules shape this module, and both are tested rather than promised:
//!
//! 1. **Only the allow-listed keys leave the parser.** A capture is the whole payload, so it
//!    holds `cwd`, `transcript_path`, `scratchpad_dir`, the workspace directories and the
//!    repository name. None of them is read: [`parse_statusline_capture`] builds a new value
//!    from a closed list and the parsed document is dropped with it. The leak test feeds a
//!    capture whose every other string is a sentinel.
//! 2. **Nothing here writes.** A machine without the wrapper has no such directory, which
//!    reads as `configured: false` and draws nothing — never a `0`.
//!
//! `chain.json`, the wrapper's record of the status line it displaced, sits in the same
//! directory and is skipped by name, never opened.
//!
//! Two deliberate differences from the TypeScript: a capture file over
//! [`MAX_CAPTURE_FILE_BYTES`] is counted as unusable rather than read whole (real ones are a
//! few kilobytes), and the change fingerprint orders its rows by session id in UTF-16 code
//! unit order where the TypeScript used `localeCompare`; the fingerprint only decides
//! whether a pass is a change, so any fixed order gives the same answers.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::Value;

use crate::files::{self, FileText, Listing, Stat};
use crate::model::SessionContextWindow;
use crate::poll::{Pass, Refresh};
use crate::{date, js, json};

/// The envelope version this reader understands. A bump is breaking.
pub const CAPTURE_SCHEMA_VERSION: f64 = 1.0;

/// Longest string the parser will carry out of a capture, in UTF-16 code units. The cut is
/// a plain `slice`, not marked.
pub const MAX_CAPTURE_STRING: usize = 200;

/// Largest capture file this reader opens.
pub const MAX_CAPTURE_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Files in the capture directory that are not captures. Skipped by name, never opened.
pub const NOT_A_CAPTURE: [&str; 1] = ["chain.json"];

/// How full the context window is, as the status line reports it: the model's own type,
/// because the join copies it onto the session as it is.
pub type CaptureContextWindow = SessionContextWindow;

/// One `rate_limits` window. An absent percentage means unknown, never zero.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CaptureRateWindow {
    /// `used_percentage`.
    pub percent: Option<f64>,
    /// Epoch **milliseconds**; the payload writes Unix seconds.
    pub resets_at: Option<f64>,
}

/// The rate-limit windows a payload can carry. `spend_limit` is documented but was never
/// observed, so it is read defensively and never depended on.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CaptureRateLimits {
    /// The five-hour window.
    pub five_hour: Option<CaptureRateWindow>,
    /// The weekly window.
    pub seven_day: Option<CaptureRateWindow>,
    /// The spend limit. Captured, never drawn.
    pub spend_limit: Option<CaptureRateWindow>,
}

/// One capture, reduced to the fields Nazar reads. Nothing else survives.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StatuslineCapture {
    /// The envelope's `sessionId`, which is also the file name.
    pub session_id: String,
    /// `wrapper`, e.g. `nazar-statusline/0.1.0`.
    pub wrapper: Option<String>,
    /// The envelope's `updatedAt`, parsed. Absent when it was not a time stamp.
    pub captured_at: Option<f64>,
    /// `mtimeMs` of the capture file.
    pub file_at: Option<f64>,
    /// `model.display_name`.
    pub model: Option<String>,
    /// `model.id`.
    pub model_id: Option<String>,
    /// `effort.level`. Live, unlike the transcript's last written line.
    pub effort: Option<String>,
    /// `cost.total_cost_usd`.
    pub cost_usd: Option<f64>,
    /// `context_window`.
    pub context_window: Option<CaptureContextWindow>,
    /// `rate_limits`.
    pub rate_limits: Option<CaptureRateLimits>,
}

/// One pass over the capture directory.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CaptureScan {
    /// False when the directory does not exist: the wrapper is not installed.
    pub configured: bool,
    /// The captures, keyed by session id, in the order they were first read (a `Map`'s
    /// order). A session with no capture is simply absent.
    captures: Vec<StatuslineCapture>,
    /// Files that looked like captures and could not be used.
    pub warnings: u64,
    /// The freshest `captured_at` (or `file_at`) seen in this pass.
    pub newest_at: Option<f64>,
}

impl CaptureScan {
    /// A scan holding these captures, a later one with the same session id replacing the
    /// earlier in its place, as `Map.set` does. For the join's tests.
    #[must_use]
    pub fn with_captures(configured: bool, list: Vec<StatuslineCapture>) -> Self {
        let mut scan = CaptureScan {
            configured,
            ..CaptureScan::default()
        };
        for capture in list {
            scan.insert(capture);
        }
        scan
    }

    fn insert(&mut self, capture: StatuslineCapture) {
        match self
            .captures
            .iter_mut()
            .find(|held| held.session_id == capture.session_id)
        {
            Some(held) => *held = capture,
            None => self.captures.push(capture),
        }
    }

    /// The capture for one session.
    #[must_use]
    pub fn get(&self, session_id: &str) -> Option<&StatuslineCapture> {
        self.captures
            .iter()
            .find(|capture| capture.session_id == session_id)
    }

    /// Whether one session has a capture.
    #[must_use]
    pub fn contains(&self, session_id: &str) -> bool {
        self.get(session_id).is_some()
    }

    /// Every capture, in the order first read.
    pub fn iter(&self) -> impl Iterator<Item = &StatuslineCapture> {
        self.captures.iter()
    }

    /// How many captures.
    #[must_use]
    pub fn len(&self) -> usize {
        self.captures.len()
    }

    /// Whether there are none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.captures.is_empty()
    }
}

/// A short, capped string. Every kept string goes through it.
fn read_string(value: Option<&Value>) -> Option<String> {
    let text = json::non_empty_str(value?)?;
    Some(js::head16(text, MAX_CAPTURE_STRING))
}

/// A finite, non-negative number. `0` is a measurement.
fn read_number(value: Option<&Value>) -> Option<f64> {
    json::finite_number(value?).filter(|number| *number >= 0.0)
}

/// A reset time: Unix seconds, or milliseconds past 10^12 ([`date::resets_at_ms`]).
#[must_use]
pub fn read_resets_at(value: &Value) -> Option<f64> {
    date::resets_at_ms(value)
}

fn read_rate_window(value: Option<&Value>) -> Option<CaptureRateWindow> {
    let record = json::as_record(value?)?;
    let percent = read_number(record.get("used_percentage"));
    let resets_at = record.get("resets_at").and_then(read_resets_at);
    if percent.is_none() && resets_at.is_none() {
        return None;
    }
    Some(CaptureRateWindow { percent, resets_at })
}

fn read_rate_limits(value: Option<&Value>) -> Option<CaptureRateLimits> {
    let record = json::as_record(value?)?;
    let limits = CaptureRateLimits {
        five_hour: read_rate_window(record.get("five_hour")),
        seven_day: read_rate_window(record.get("seven_day")),
        spend_limit: read_rate_window(record.get("spend_limit")),
    };
    (limits.five_hour.is_some() || limits.seven_day.is_some() || limits.spend_limit.is_some())
        .then_some(limits)
}

fn read_context_window(value: Option<&Value>) -> Option<CaptureContextWindow> {
    let record = json::as_record(value?)?;
    // `total_input_tokens` is what `used_percentage` is computed from; `current_usage` is
    // the last request's counters and a different question, so it is not read.
    let window = CaptureContextWindow {
        used: read_number(record.get("total_input_tokens")),
        size: read_number(record.get("context_window_size")),
        percent: read_number(record.get("used_percentage")),
    };
    (window.used.is_some() || window.size.is_some() || window.percent.is_some()).then_some(window)
}

/// Parse one capture file.
///
/// `None` for anything that is not a version-1 envelope with a usable session id: a
/// half-written file, a document from a newer wrapper, or a file that is not a capture.
#[must_use]
pub fn parse_statusline_capture(raw: &str, file_at: Option<f64>) -> Option<StatuslineCapture> {
    let parsed = json::parse_lossy(raw).ok()?;
    let envelope = json::as_record(&parsed)?;
    if envelope.get("schemaVersion").and_then(Value::as_f64) != Some(CAPTURE_SCHEMA_VERSION) {
        return None;
    }
    let session_id = read_string(envelope.get("sessionId"))?;

    let mut capture = StatuslineCapture {
        session_id,
        wrapper: read_string(envelope.get("wrapper")),
        captured_at: envelope
            .get("updatedAt")
            .and_then(|value| date::parse_value_capped(value, MAX_CAPTURE_STRING)),
        file_at: file_at.filter(|at| at.is_finite()),
        ..StatuslineCapture::default()
    };

    // Everything below reaches into the payload, and this is the whole of what it takes
    // out of it. `cwd`, `transcript_path`, `scratchpad_dir`, `workspace`, `session_name`
    // and `prompt_id` are all in there and none of them is read.
    if let Some(payload) = envelope.get("payload").and_then(json::as_record) {
        if let Some(model) = payload.get("model").and_then(json::as_record) {
            capture.model = read_string(model.get("display_name"));
            capture.model_id = read_string(model.get("id"));
        }
        if let Some(effort) = payload.get("effort").and_then(json::as_record) {
            capture.effort = read_string(effort.get("level"));
        }
        if let Some(cost) = payload.get("cost").and_then(json::as_record) {
            capture.cost_usd = read_number(cost.get("total_cost_usd"));
        }
        capture.context_window = read_context_window(payload.get("context_window"));
        capture.rate_limits = read_rate_limits(payload.get("rate_limits"));
    }
    Some(capture)
}

/// When a capture was taken: the envelope's stamp, else the file's mtime.
#[must_use]
pub fn capture_age_source(capture: &StatuslineCapture) -> Option<f64> {
    capture.captured_at.or(capture.file_at)
}

/// The newest capture in a scan, by [`capture_age_source`]. Ties go to the first read. A
/// capture with no age at all is never the newest.
#[must_use]
pub fn newest_capture(scan: &CaptureScan) -> Option<&StatuslineCapture> {
    let mut best = None;
    let mut best_at = f64::NEG_INFINITY;
    for capture in scan.iter() {
        let at = capture_age_source(capture).unwrap_or(f64::NEG_INFINITY);
        if at > best_at {
            best = Some(capture);
            best_at = at;
        }
    }
    best
}

/// A directory's names in the order Node's `readdir` gives them: libuv sorts them
/// byte-wise on Unix, and Windows lists them in the filesystem's own order, which
/// `read_dir` reproduces.
pub(crate) fn node_readdir_order(names: &mut [String]) {
    if cfg!(unix) {
        names.sort();
    }
}

/// One pass over `~/.nazar/statusline`. Opens no file it cannot name.
#[must_use]
pub fn read_captures_dir(dir: &Path) -> CaptureScan {
    let entries = match files::list_dir(dir) {
        Listing::Missing => return CaptureScan::default(),
        Listing::Failed(_) => {
            return CaptureScan {
                warnings: 1,
                ..CaptureScan::default()
            };
        }
        Listing::Entries(entries) => entries,
    };
    let mut names: Vec<String> = entries.into_iter().map(|entry| entry.name).collect();
    node_readdir_order(&mut names);

    let mut scan = CaptureScan {
        configured: true,
        ..CaptureScan::default()
    };
    for name in names {
        if !name.ends_with(".json") || NOT_A_CAPTURE.contains(&name.as_str()) {
            continue;
        }
        let file = dir.join(&name);
        // Written and removed between the listing and the stat, or not a file: skipped,
        // and not a warning.
        let file_at = match files::stat(&file) {
            Stat::Found(info) if info.is_file => info.mtime_ms,
            _ => continue,
        };
        let raw = match files::read_text(&file, MAX_CAPTURE_FILE_BYTES) {
            FileText::Text(raw) => raw,
            FileText::TooLarge => {
                scan.warnings += 1;
                continue;
            }
            FileText::Missing | FileText::Failed(_) => continue,
        };
        let Some(capture) = parse_statusline_capture(&raw, file_at) else {
            scan.warnings += 1;
            continue;
        };
        if let Some(at) = capture_age_source(&capture) {
            if scan.newest_at.is_none_or(|newest| at > newest) {
                scan.newest_at = Some(at);
            }
        }
        scan.insert(capture);
    }
    scan
}

/* ------------------------------------------------------------------ *
 * The watcher
 * ------------------------------------------------------------------ */

/// The latest scan, shared between the reader's thread and the join.
pub type SharedCaptureScan = Arc<Mutex<CaptureScan>>;

/// One capture's drawn values, in the TypeScript fingerprint's order: session id,
/// `captured_at`, model, effort, then cost, the context window's three numbers and the
/// three rate windows' percentage and reset.
type CaptureRow = (
    String,
    Option<f64>,
    Option<String>,
    Option<String>,
    [Option<f64>; 10],
);

/// Everything a consumer draws, and nothing that moves on its own: `fingerprintOf`.
///
/// `captured_at` is deliberately in it: the age of a reading is shown on the strip, so a
/// capture rewritten with identical numbers is still a change worth publishing.
fn fingerprint_of(scan: &CaptureScan) -> (bool, Vec<CaptureRow>) {
    let window =
        |w: Option<CaptureRateWindow>| (w.and_then(|w| w.percent), w.and_then(|w| w.resets_at));
    let mut rows: Vec<CaptureRow> = scan
        .iter()
        .map(|capture| {
            let context = capture.context_window.unwrap_or_default();
            let limits = capture.rate_limits.unwrap_or_default();
            let (five_p, five_r) = window(limits.five_hour);
            let (seven_p, seven_r) = window(limits.seven_day);
            let (spend_p, spend_r) = window(limits.spend_limit);
            (
                capture.session_id.clone(),
                capture.captured_at,
                capture.model.clone(),
                capture.effort.clone(),
                [
                    capture.cost_usd,
                    context.used,
                    context.size,
                    context.percent,
                    five_p,
                    five_r,
                    seven_p,
                    seven_r,
                    spend_p,
                    spend_r,
                ],
            )
        })
        .collect();
    rows.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
    (scan.configured, rows)
}

/// `~/.nazar/statusline`, refreshed on the poll floor with a watch on top.
///
/// The status line is rewritten every few seconds while a session is open, so this is the
/// busiest of Nazar's sources; the fingerprint is what keeps that from turning into a
/// frame per redraw when nothing the canvas draws has moved. A [`Refresh`] reader.
#[derive(Debug)]
pub struct StatuslineCaptures {
    dir: PathBuf,
    shared: SharedCaptureScan,
    print: Option<(bool, Vec<CaptureRow>)>,
    subscribers: Vec<Sender<CaptureScan>>,
}

impl StatuslineCaptures {
    /// A reader for `dir` ([`crate::paths::statusline_captures_dir`] on a real machine).
    #[must_use]
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        StatuslineCaptures {
            dir: dir.into(),
            shared: Arc::new(Mutex::new(CaptureScan::default())),
            print: None,
            subscribers: Vec::new(),
        }
    }

    /// The directory it reads.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The last pass. Cheap; never touches the disk.
    #[must_use]
    pub fn snapshot(&self) -> CaptureScan {
        self.shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The last pass, shared: hold this and hand the reader to a poller.
    #[must_use]
    pub fn shared(&self) -> SharedCaptureScan {
        Arc::clone(&self.shared)
    }

    /// A channel that receives every scan that changed what is drawn. The first pass is
    /// always one.
    pub fn subscribe(&mut self) -> Receiver<CaptureScan> {
        let (tx, rx) = mpsc::channel();
        self.subscribers.push(tx);
        rx
    }

    /// One pass. True when it was a change.
    pub fn refresh_now(&mut self) -> bool {
        let next = read_captures_dir(&self.dir);
        let print = fingerprint_of(&next);
        *self.shared.lock().unwrap_or_else(PoisonError::into_inner) = next.clone();
        if self.print.as_ref() == Some(&print) {
            return false;
        }
        self.print = Some(print);
        self.subscribers.retain(|tx| tx.send(next.clone()).is_ok());
        true
    }
}

impl Refresh for StatuslineCaptures {
    fn refresh(&mut self, pass: &mut Pass) {
        pass.watch(self.dir.clone());
        self.refresh_now();
    }
}

#[cfg(test)]
mod tests {
    //! `packages/core/test/statusline-captures.test.ts`, under the same names: the parser
    //! and the fixture directory. The tests that write a directory of their own, and the
    //! watcher's, are in `tests/statusline_captures.rs`.

    use super::*;
    use serde_json::json;

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/statusline-captures")
    }

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(fixtures().join(name)).expect("a fixture")
    }

    fn parse(value: &Value) -> Option<StatuslineCapture> {
        parse_statusline_capture(&value.to_string(), None)
    }

    #[test]
    fn the_fixture_capture_parses_into_exactly_the_fields_nazar_reads() {
        let capture = parse_statusline_capture(
            &fixture("00000000-0000-4000-8000-000000000001.json"),
            Some(1_788_756_000_000.0),
        )
        .unwrap();
        assert_eq!(capture.session_id, "00000000-0000-4000-8000-000000000001");
        assert_eq!(capture.wrapper.as_deref(), Some("nazar-statusline/0.1.0"));
        assert_eq!(capture.captured_at, date::parse("2026-09-07T07:57:12Z"));
        assert_eq!(capture.model.as_deref(), Some("Fable 5.1"));
        assert_eq!(capture.model_id.as_deref(), Some("claude-fable-5-1"));
        assert_eq!(capture.effort.as_deref(), Some("high"));
        assert_eq!(capture.cost_usd, Some(9.600_500_75));
        assert_eq!(
            capture.context_window,
            Some(CaptureContextWindow {
                used: Some(159_283.0),
                size: Some(1_000_000.0),
                percent: Some(16.0)
            })
        );
        assert_eq!(
            capture.rate_limits,
            Some(CaptureRateLimits {
                seven_day: Some(CaptureRateWindow {
                    percent: Some(31.0),
                    resets_at: Some(1_789_178_400.0 * 1000.0)
                }),
                ..CaptureRateLimits::default()
            })
        );
        // The whole key set: a closed struct, every field filled here.
        assert_eq!(capture.file_at, Some(1_788_756_000_000.0));
    }

    #[test]
    fn a_capture_with_almost_nothing_in_it_is_still_a_capture() {
        let capture =
            parse(&json!({ "schemaVersion": 1, "sessionId": "sess-a", "payload": {} })).unwrap();
        assert_eq!(capture.session_id, "sess-a");
        assert_eq!(capture.cost_usd, None);
        assert_eq!(capture.context_window, None);
        assert_eq!(capture.rate_limits, None);
        assert_eq!(capture.effort, None);
    }

    #[test]
    fn the_third_fixture_is_the_missing_fields_case_end_to_end() {
        let capture =
            parse_statusline_capture(&fixture("00000000-0000-4000-8000-000000000003.json"), None)
                .unwrap();
        assert_eq!(capture.model.as_deref(), Some("Haiku 5"));
        assert_eq!(capture.cost_usd, None, "no cost block in this payload");
        assert_eq!(capture.context_window, None);
        assert_eq!(capture.rate_limits, None);
    }

    #[test]
    fn a_wrong_schema_version_is_refused_rather_than_read_hopefully() {
        for version in [json!(0), json!(2), json!("1"), Value::Null] {
            let raw = json!({ "version": version, "sessionId": "sess-a", "payload": {}, "schemaVersion": version });
            assert_eq!(parse(&raw), None, "schemaVersion {version}");
        }
        // `undefined` in the TypeScript is a missing key here.
        assert_eq!(
            parse(&json!({ "sessionId": "sess-a", "payload": {} })),
            None
        );
    }

    #[test]
    fn a_half_written_or_malformed_file_is_skipped_never_thrown_on() {
        for raw in ["", "{", "null", "[]", "\"text\"", r#"{"schemaVersion":1}"#] {
            assert_eq!(parse_statusline_capture(raw, None), None, "{raw}");
        }
    }

    #[test]
    fn a_capture_with_no_session_id_cannot_be_keyed_so_it_is_not_one() {
        assert_eq!(parse(&json!({ "schemaVersion": 1, "payload": {} })), None);
        assert_eq!(
            parse(&json!({ "schemaVersion": 1, "sessionId": "", "payload": {} })),
            None
        );
    }

    #[test]
    fn resets_at_is_read_as_seconds_and_as_milliseconds_past_the_switch_point() {
        assert_eq!(
            read_resets_at(&json!(1_789_178_400)),
            Some(1_789_178_400_000.0)
        );
        assert_eq!(
            read_resets_at(&json!(1_789_178_400_000_u64)),
            Some(1_789_178_400_000.0)
        );
        assert_eq!(read_resets_at(&json!(0)), None, "zero is not a reset time");
        assert_eq!(read_resets_at(&json!(-1)), None);
        assert_eq!(read_resets_at(&json!("soon")), None);
    }

    #[test]
    fn a_rate_limit_window_with_neither_number_is_not_a_window() {
        let capture = parse(&json!({
            "schemaVersion": 1, "sessionId": "sess-a",
            "payload": { "rate_limits": { "five_hour": {}, "seven_day": { "used_percentage": 4 } } },
        }))
        .unwrap();
        assert_eq!(
            capture.rate_limits,
            Some(CaptureRateLimits {
                seven_day: Some(CaptureRateWindow {
                    percent: Some(4.0),
                    resets_at: None
                }),
                ..CaptureRateLimits::default()
            })
        );
    }

    #[test]
    fn nothing_but_the_allow_listed_values_leaves_the_parser() {
        const SENTINEL: &str = "NAZAR-CAPTURE-SENTINEL";
        let s = |what: &str| format!("{SENTINEL}-{what}");
        let poisoned = json!({
            "schemaVersion": 1,
            "updatedAt": "2026-09-07T07:57:12Z",
            "wrapper": "nazar-statusline/0.1.0",
            "sessionId": "sess-a",
            "payload": {
                "session_id": "sess-a",
                "transcript_path": s("transcript"),
                "cwd": s("cwd"),
                "scratchpad_dir": s("scratchpad"),
                "prompt_id": s("prompt"),
                "session_name": s("name"),
                "workspace": {
                    "current_dir": s("current"),
                    "project_dir": s("project"),
                    "added_dirs": [s("added")],
                    "git_worktree": s("worktree"),
                    "repo": { "host": s("host"), "owner": s("owner"), "name": s("repo") },
                },
                "output_style": { "name": s("style") },
                "agent": { "name": s("agent") },
                "pr": { "title": s("pr") },
                "vim": { "mode": s("vim") },
                "version": s("version"),
                "model": { "id": "claude-fable-5-1", "display_name": "Fable 5.1" },
                "effort": { "level": "high" },
                "cost": { "total_cost_usd": 1.5, "breakdown": s("breakdown") },
                "context_window": { "total_input_tokens": 10, "context_window_size": 100, "used_percentage": 10 },
                "rate_limits": { "five_hour": { "used_percentage": 4, "resets_at": 1_789_178_400 } },
            },
        });
        let capture = parse_statusline_capture(&poisoned.to_string(), Some(1.0)).unwrap();
        // Every string the capture holds, and its debug rendering, which names every field.
        let dump = format!("{capture:?}");
        assert!(
            !dump.contains(SENTINEL),
            "a payload field escaped the parser: {dump}"
        );
        for key in [
            "cwd",
            "transcript_path",
            "scratchpad_dir",
            "workspace",
            "session_name",
        ] {
            assert!(!dump.contains(key), "{key} reached the capture");
        }
    }

    #[test]
    fn an_absurdly_long_string_is_cut_rather_than_carried() {
        let capture = parse(&json!({
            "schemaVersion": 1, "sessionId": "sess-a",
            "payload": { "model": { "display_name": "x".repeat(5000) } },
        }))
        .unwrap();
        assert_eq!(js::len16(capture.model.as_deref().unwrap()), 200);
    }

    #[test]
    fn a_missing_directory_is_not_configured_not_an_error() {
        let scan = read_captures_dir(&std::env::temp_dir().join("nazar-no-such-dir-2f8a"));
        assert!(!scan.configured);
        assert_eq!(scan.len(), 0);
        assert_eq!(scan.warnings, 0);
    }

    #[test]
    fn the_fixture_directory_reads_as_three_captures_and_chain_json_is_not_one() {
        let scan = read_captures_dir(&fixtures());
        assert!(scan.configured);
        assert_eq!(scan.len(), 3);
        assert_eq!(
            scan.warnings, 0,
            "chain.json is skipped by name, not counted as broken"
        );
        for id in 1..=3 {
            assert!(scan.contains(&format!("00000000-0000-4000-8000-00000000000{id}")));
        }
    }

    #[test]
    fn the_newest_capture_is_the_one_the_quota_strip_would_use() {
        let scan = read_captures_dir(&fixtures());
        let newest = newest_capture(&scan).unwrap();
        assert_eq!(newest.session_id, "00000000-0000-4000-8000-000000000002");
        assert_eq!(
            capture_age_source(newest),
            date::parse("2026-09-07T07:57:44Z")
        );
    }

    // Beyond the TypeScript suite.

    #[test]
    fn a_capture_with_no_age_is_never_the_newest_and_a_duplicate_keeps_its_place() {
        let first = StatuslineCapture {
            session_id: "a".into(),
            ..StatuslineCapture::default()
        };
        let scan = CaptureScan::with_captures(true, vec![first.clone()]);
        assert_eq!(newest_capture(&scan), None);
        let later = StatuslineCapture {
            session_id: "a".into(),
            cost_usd: Some(2.0),
            ..StatuslineCapture::default()
        };
        let other = StatuslineCapture {
            session_id: "b".into(),
            ..StatuslineCapture::default()
        };
        let scan = CaptureScan::with_captures(true, vec![first, other, later]);
        let ids: Vec<(&str, Option<f64>)> = scan
            .iter()
            .map(|c| (c.session_id.as_str(), c.cost_usd))
            .collect();
        assert_eq!(ids, [("a", Some(2.0)), ("b", None)]);
    }

    #[test]
    fn negative_numbers_are_dropped_and_a_cut_stamp_loses_its_zone() {
        let long_stamp = format!("2026-09-07T07:57:12.{}Z", "1".repeat(300));
        let capture = parse(&json!({
            "schemaVersion": 1.0, "sessionId": "s", "updatedAt": long_stamp,
            "payload": { "cost": { "total_cost_usd": -1 }, "context_window": { "used_percentage": -0.5 } },
        }))
        .unwrap();
        assert_eq!(capture.captured_at, None);
        assert_eq!(capture.cost_usd, None);
        assert_eq!(capture.context_window, None);
    }
}
