//! Lane B's half of the oracle: the other sources (`codex_rollout`, `statusline_captures`,
//! `limits_file`, `quota`, `project_settings`).
//!
//! Two entry points. [`run`] answers the pure and single-pass ops in the batch the script
//! feeds `oracle`; every op here is named `b-…`. [`interactive`] is the `--lane-b-live`
//! mode: the script keeps one oracle running and drives readers across passes (a store
//! the script changes between them), one request and one flushed answer per line.
//!
//! Every value is written out by name, in the TypeScript's field names, and with object
//! keys sorted, so the script compares it with the TypeScript's own value canonicalised
//! the same way. Model values are also compared through `wire`, as the exact text the
//! canvas receives.

use std::collections::{BTreeMap, HashMap};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use nazar_core::codex_rollout::{
    CodexEvent, CodexScan, CodexSession, CodexSessions, CodexSessionsOptions, extract_codex_line,
};
use nazar_core::limits_file::{
    LimitsDocument, LimitsScan, LimitsWatcher, binding_window, parse_limits_document,
    read_limits_file,
};
use nazar_core::model::{Quota, QuotaProvider, QuotaWindow, SessionTokens, StateSnapshot};
use nazar_core::project_settings::{ProjectStatusLine, read_project_status_lines, status_line_of};
use nazar_core::quota::select_quota;
use nazar_core::redact::RedactOptions;
use nazar_core::statusline_captures::{
    CaptureRateWindow, CaptureScan, StatuslineCapture, StatuslineCaptures, newest_capture,
    parse_statusline_capture, read_captures_dir,
};
use nazar_core::task_text::ExtractOptions;
use nazar_core::transcript_tailer::{TailerOptions, TranscriptTailer};
use nazar_core::wire;
use serde_json::{Map, Value, json};

/* ---- canonical JSON ------------------------------------------------ */

/// Objects with their keys sorted, recursively, as the script's `canon` does.
fn canon(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<String, Value> =
                map.into_iter().map(|(k, v)| (k, canon(v))).collect();
            Value::Object(sorted.into_iter().collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(canon).collect()),
        other => other,
    }
}

/// An object from `(key, value)` pairs, the `None` ones left out as `undefined` is.
fn object(fields: Vec<(&str, Option<Value>)>) -> Value {
    let mut map = Map::new();
    for (key, value) in fields {
        if let Some(value) = value {
            map.insert(key.to_owned(), value);
        }
    }
    Value::Object(map)
}

fn num(value: Option<f64>) -> Option<Value> {
    value.map(|v| json!(v))
}

fn text(value: &Option<String>) -> Option<Value> {
    value.as_ref().map(|v| json!(v))
}

fn tokens(value: &SessionTokens) -> Value {
    object(vec![
        ("in", num(value.input)),
        ("out", num(value.output)),
        ("cacheRead", num(value.cache_read)),
        ("cacheWrite", num(value.cache_write)),
    ])
}

fn event(event: &CodexEvent) -> Value {
    object(vec![
        ("kind", Some(json!(event.kind.as_str()))),
        ("at", num(event.at)),
        ("threadId", text(&event.thread_id)),
        ("parentThreadId", text(&event.parent_thread_id)),
        ("cwd", text(&event.cwd)),
        ("model", text(&event.model)),
        ("effort", text(&event.effort)),
        ("version", text(&event.version)),
        ("origin", text(&event.origin)),
        ("turnId", text(&event.turn_id)),
        ("toolName", text(&event.tool_name)),
        ("tokens", event.tokens.as_ref().map(tokens)),
        ("taskText", text(&event.task_text)),
    ])
}

fn rate(window: &Option<CaptureRateWindow>) -> Option<Value> {
    window.as_ref().map(|w| {
        object(vec![
            ("percent", num(w.percent)),
            ("resetsAt", num(w.resets_at)),
        ])
    })
}

fn capture(capture: &StatuslineCapture) -> Value {
    object(vec![
        ("sessionId", Some(json!(capture.session_id))),
        ("wrapper", text(&capture.wrapper)),
        ("capturedAt", num(capture.captured_at)),
        ("fileAt", num(capture.file_at)),
        ("model", text(&capture.model)),
        ("modelId", text(&capture.model_id)),
        ("effort", text(&capture.effort)),
        ("costUsd", num(capture.cost_usd)),
        (
            "contextWindow",
            capture.context_window.as_ref().map(|w| {
                object(vec![
                    ("used", num(w.used)),
                    ("size", num(w.size)),
                    ("percent", num(w.percent)),
                ])
            }),
        ),
        (
            "rateLimits",
            capture.rate_limits.as_ref().map(|limits| {
                object(vec![
                    ("five_hour", rate(&limits.five_hour)),
                    ("seven_day", rate(&limits.seven_day)),
                    ("spend_limit", rate(&limits.spend_limit)),
                ])
            }),
        ),
    ])
}

fn capture_scan(scan: &CaptureScan) -> Value {
    object(vec![
        ("configured", Some(json!(scan.configured))),
        ("warnings", Some(json!(scan.warnings))),
        ("newestAt", num(scan.newest_at)),
        (
            "captures",
            Some(Value::Array(
                scan.iter()
                    .map(|c| json!([c.session_id, capture(c)]))
                    .collect(),
            )),
        ),
        ("newest", newest_capture(scan).map(|c| json!(c.session_id))),
    ])
}

fn window(window: &QuotaWindow) -> Value {
    object(vec![
        ("key", Some(json!(window.key))),
        ("percent", num(window.percent)),
        ("resetsAt", num(window.resets_at)),
        ("windowMinutes", num(window.window_minutes)),
        ("state", Some(json!(window.state))),
        ("error", text(&window.error)),
        ("model", text(&window.model)),
        ("detailed", window.detailed.map(|d| json!(d))),
    ])
}

fn provider(provider: &QuotaProvider) -> Value {
    object(vec![
        ("name", Some(json!(provider.name))),
        ("configured", Some(json!(provider.configured))),
        ("plan", text(&provider.plan)),
        ("source", text(&provider.source)),
        ("sourceAt", num(provider.source_at)),
        ("binding", text(&provider.binding)),
        (
            "windows",
            Some(Value::Array(provider.windows.iter().map(window).collect())),
        ),
    ])
}

fn document(document: &LimitsDocument) -> Value {
    object(vec![
        ("schemaVersion", Some(json!(document.schema_version))),
        ("updatedAt", num(document.updated_at)),
        (
            "providers",
            Some(Value::Array(
                document.providers.iter().map(provider).collect(),
            )),
        ),
    ])
}

fn limits_scan(scan: &LimitsScan) -> Value {
    object(vec![
        ("configured", Some(json!(scan.configured))),
        ("document", scan.document.as_ref().map(document)),
        ("error", text(&scan.error)),
        ("fileAt", num(scan.file_at)),
    ])
}

fn quota(quota: &Option<Quota>) -> Value {
    match quota {
        None => Value::Null,
        Some(quota) => json!({
            "raw": object(vec![
                ("source", Some(json!(match quota.source {
                    nazar_core::model::QuotaSource::LimitsJson => "limits.json",
                    nazar_core::model::QuotaSource::Statusline => "statusline",
                }))),
                ("updatedAt", num(quota.updated_at)),
                ("providers", Some(Value::Array(quota.providers.iter().map(provider).collect()))),
            ]),
            "wire": wire::to_json(&wire::to_wire_quota(quota)),
        }),
    }
}

fn status_line(line: &ProjectStatusLine) -> Value {
    object(vec![
        ("file", Some(json!(line.file.to_string_lossy()))),
        ("command", text(&line.command)),
        ("overrides", Some(json!(line.overrides))),
    ])
}

fn codex_session(session: &CodexSession) -> Value {
    let s = &session.session;
    object(vec![
        ("id", Some(json!(s.id))),
        ("provider", Some(json!(s.provider.as_str()))),
        ("pid", Some(json!(s.pid))),
        (
            "status",
            Some(json!(match s.status {
                nazar_core::model::SessionStatus::Busy => "busy",
                nazar_core::model::SessionStatus::Idle => "idle",
                nazar_core::model::SessionStatus::Waiting => "waiting",
                nazar_core::model::SessionStatus::Unknown => "unknown",
            })),
        ),
        ("agents", Some(json!([]))),
        (
            "state",
            Some(json!(match s.state {
                nazar_core::model::SessionState::Alive => "alive",
                nazar_core::model::SessionState::Unknown => "unknown",
            })),
        ),
        ("source", Some(json!("files"))),
        ("lastSeenAt", Some(json!(s.last_seen_at))),
        ("cwd", text(&s.cwd)),
        ("model", text(&s.model)),
        ("effort", text(&s.effort)),
        ("version", text(&s.version)),
        ("kind", text(&s.kind)),
        ("startedAt", num(s.started_at)),
        ("currentTool", text(&s.current_tool)),
        ("toolCalls", session.tool_calls.map(|n| json!(n))),
        ("tokens", s.tokens.as_ref().map(tokens)),
        ("task", text(&s.task)),
        ("lastWriteAt", num(s.last_write_at)),
        ("writeAgeMs", num(session.write_age_ms)),
    ])
}

fn codex_scan(scan: &CodexScan) -> Value {
    json!({
        "configured": scan.configured,
        "rollouts": scan.rollouts,
        "locks": scan.locks,
        "locksConfigured": scan.locks_configured,
        "sessions": scan.sessions,
        "warnings": scan.warnings,
        "compressed": scan.compressed,
    })
}

/// The Codex sessions as the canvas receives them, through `state.ts`'s view and `wire`.
fn codex_wire(sessions: &[CodexSession], now: f64, home: &str) -> String {
    let snapshot = StateSnapshot {
        generated_at: now,
        sessions: sessions.iter().map(CodexSession::to_view).collect(),
        command_available: false,
        warnings: 0,
        quota: None,
        empty: None,
    };
    wire::to_json(&wire::to_wire_state(
        &snapshot,
        &wire::WireOptions {
            task: true,
            redact: RedactOptions {
                home: Some(home.to_owned()),
                ..RedactOptions::default()
            },
        },
    ))
}

fn codex_pass(sessions: &[CodexSession], scan: &CodexScan, now: f64, home: &str) -> Value {
    json!({
        "scan": codex_scan(scan),
        "sessions": sessions.iter().map(codex_session).collect::<Vec<_>>(),
        "wire": codex_wire(sessions, now, home),
    })
}

/* ---- inputs --------------------------------------------------------- */

fn str_of<'a>(case: &'a Value, key: &str) -> &'a str {
    case.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn f64_of(case: &Value, key: &str) -> Option<f64> {
    case.get(key).and_then(Value::as_f64)
}

fn bool_of(case: &Value, key: &str) -> bool {
    case.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn path_of(case: &Value, key: &str) -> PathBuf {
    PathBuf::from(str_of(case, key))
}

fn windows_of(case: &Value) -> Result<Vec<QuotaWindow>, String> {
    serde_json::from_value(case.get("windows").cloned().unwrap_or(Value::Null))
        .map_err(|error| format!("bad windows: {error}"))
}

fn codex_options(case: &Value) -> CodexSessionsOptions {
    CodexSessionsOptions {
        days: case
            .get("days")
            .and_then(Value::as_u64)
            .map_or(nazar_core::codex_rollout::DEFAULT_CODEX_DAYS, |d| {
                d as usize
            }),
        silence_ms: f64_of(case, "silenceMs")
            .unwrap_or(nazar_core::codex_rollout::DEFAULT_CODEX_SILENCE_MS),
        task_text: bool_of(case, "task"),
        ..CodexSessionsOptions::new(path_of(case, "sessionsDir"), path_of(case, "locksDir"))
    }
}

/// The captures a `b-quota` case parses: `[raw, fileAt]` pairs, a later id replacing an
/// earlier one in its place.
fn captures_of(case: &Value) -> CaptureScan {
    let parsed = case
        .get("captures")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|pair| {
                    parse_statusline_capture(
                        pair.get(0).and_then(Value::as_str).unwrap_or_default(),
                        pair.get(1).and_then(Value::as_f64),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    CaptureScan::with_captures(bool_of(case, "capturesConfigured"), parsed)
}

fn limits_of(case: &Value) -> LimitsScan {
    let Some(raw) = case.get("limits").and_then(Value::as_str) else {
        return LimitsScan::default();
    };
    let file_at = f64_of(case, "fileAt");
    match parse_limits_document(raw) {
        Ok(document) => LimitsScan {
            configured: true,
            document: Some(document),
            error: None,
            file_at,
        },
        Err(error) => LimitsScan {
            configured: true,
            document: None,
            error: Some(error),
            file_at,
        },
    }
}

/// A lane-B batch op, or `None` when the op is not one.
pub fn run(case: &Value) -> Option<Result<Value, String>> {
    let op = str_of(case, "op");
    if !op.starts_with("b-") {
        return None;
    }
    let answer = match op {
        "b-codex-line" => Ok(extract_codex_line(
            str_of(case, "raw"),
            ExtractOptions {
                task_text: bool_of(case, "task"),
            },
        )
        .map_or(Value::Null, |e| event(&e))),
        "b-capture" => Ok(
            parse_statusline_capture(str_of(case, "raw"), f64_of(case, "fileAt"))
                .map_or(Value::Null, |c| capture(&c)),
        ),
        "b-limits" => Ok(match parse_limits_document(str_of(case, "raw")) {
            Ok(doc) => json!({ "document": document(&doc) }),
            Err(error) => json!({ "error": error }),
        }),
        "b-binding" => windows_of(case).map(|windows| json!(binding_window(&windows))),
        "b-quota" => Ok(quota(&select_quota(&limits_of(case), &captures_of(case)))),
        "b-status-line" => Ok(
            status_line_of(str_of(case, "raw"), Path::new(str_of(case, "file")))
                .map_or(Value::Null, |l| status_line(&l)),
        ),
        "b-project" => Ok(Value::Array(
            read_project_status_lines(&path_of(case, "cwd"))
                .iter()
                .map(status_line)
                .collect(),
        )),
        "b-captures-dir" => Ok(capture_scan(&read_captures_dir(&path_of(case, "dir")))),
        "b-limits-file" => Ok(limits_scan(&read_limits_file(&path_of(case, "file")))),
        "b-codex-file-events" => {
            // One rollout through the tailer and the parser, task text off: what the
            // real-data check compares, line by line.
            let mut tailer = TranscriptTailer::new(
                path_of(case, "file"),
                TailerOptions {
                    max_bytes_per_read: Some(nazar_core::codex_rollout::MAX_BYTES_PER_READ),
                    ..TailerOptions::default()
                },
            );
            let mut events = Vec::new();
            loop {
                let result = tailer.read();
                for line in &result.lines {
                    events.push(
                        extract_codex_line(line, ExtractOptions::default())
                            .map_or(Value::Null, |e| event(&e)),
                    );
                }
                if result.bytes_read == 0 {
                    break;
                }
            }
            Ok(Value::Array(events))
        }
        "b-codex-store" => {
            let now = f64_of(case, "now").unwrap_or(0.0);
            let mut codex = CodexSessions::new(codex_options(case));
            codex.refresh_at(now);
            Ok(codex_pass(
                &codex.snapshot(),
                &codex.scan(),
                now,
                str_of(case, "home"),
            ))
        }
        other => Err(format!("unknown op {other}")),
    };
    Some(answer.map(canon))
}

/* ---- the live mode -------------------------------------------------- */

#[derive(Default)]
struct Live {
    codex: HashMap<String, CodexSessions>,
    captures: HashMap<String, StatuslineCaptures>,
    limits: HashMap<String, LimitsWatcher>,
}

impl Live {
    fn handle(&mut self, case: &Value) -> Result<Value, String> {
        let id = str_of(case, "id").to_owned();
        Ok(match str_of(case, "op") {
            "codex-open" => {
                self.codex
                    .insert(id, CodexSessions::new(codex_options(case)));
                Value::Null
            }
            "codex-pass" => {
                let codex = self.codex.get_mut(&id).ok_or("no such reader")?;
                let now = f64_of(case, "now").unwrap_or(0.0);
                let changed = codex.refresh_at(now);
                let mut out =
                    codex_pass(&codex.snapshot(), &codex.scan(), now, str_of(case, "home"));
                out["changed"] = json!(changed);
                out
            }
            "captures-open" => {
                self.captures
                    .insert(id, StatuslineCaptures::new(path_of(case, "dir")));
                Value::Null
            }
            "captures-pass" => {
                let reader = self.captures.get_mut(&id).ok_or("no such reader")?;
                let changed = reader.refresh_now();
                json!({ "changed": changed, "scan": capture_scan(&reader.snapshot()) })
            }
            "limits-open" => {
                self.limits
                    .insert(id, LimitsWatcher::new(path_of(case, "file")));
                Value::Null
            }
            "limits-pass" => {
                let reader = self.limits.get_mut(&id).ok_or("no such reader")?;
                let changed = reader.refresh_now();
                json!({ "changed": changed, "scan": limits_scan(&reader.snapshot()) })
            }
            "b-live-batch" => {
                let inner = case.get("case").cloned().unwrap_or(Value::Null);
                run(&inner).unwrap_or_else(|| Err("not a lane-B op".to_owned()))?
            }
            "close" => {
                self.codex.remove(&id);
                self.captures.remove(&id);
                self.limits.remove(&id);
                Value::Null
            }
            other => return Err(format!("unknown live op {other}")),
        })
    }
}

/// One request per line in, one flushed answer per line out, readers kept between them.
pub fn interactive() -> io::Result<()> {
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    let mut live = Live::default();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.is_empty() {
            continue;
        }
        let answer = match nazar_core::json::parse_lossy(&line) {
            Ok(case) => match live.handle(&case) {
                Ok(value) => json!({ "out": canon(value) }),
                Err(error) => json!({ "error": error }),
            },
            Err(error) => json!({ "error": format!("bad case: {error}") }),
        };
        writeln!(stdout, "{answer}")?;
        stdout.flush()?;
    }
    Ok(())
}
