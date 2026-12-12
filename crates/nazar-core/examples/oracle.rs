//! The Rust half of `scripts/core-differential.mjs`.
//!
//! Reads one JSON case per line on stdin and writes one `{"out": …}` line per case on
//! stdout, in order. The script feeds the same cases to the built TypeScript and compares
//! the two outputs exactly. Dev-only: built with `--features deserialize`, never shipped.

use std::io::{self, BufRead, BufWriter, Write};

use nazar_core::json::parse_lossy;
use nazar_core::model::{History, HistoryIdsResult, HistoryListPage, SessionEnded, StateSnapshot};
use nazar_core::project_slug::{self, Platform};
use nazar_core::redact::{self, RedactOptions};
use nazar_core::{date, js, task_text, wire};
use serde_json::{Value, json};

fn text<'a>(case: &'a Value, key: &str) -> &'a str {
    case.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn platform(case: &Value) -> Platform {
    if text(case, "platform") == "win32" {
        Platform::Windows
    } else {
        Platform::Posix
    }
}

fn options(case: &Value) -> wire::WireOptions {
    wire::WireOptions {
        task: case.get("task").and_then(Value::as_bool).unwrap_or(false),
        redact: RedactOptions {
            home: Some(text(case, "home").to_owned()),
            ..RedactOptions::default()
        },
    }
}

fn decode<T: serde::de::DeserializeOwned>(case: &Value, key: &str) -> Result<T, String> {
    serde_json::from_value(case.get(key).cloned().unwrap_or(Value::Null))
        .map_err(|error| format!("bad {key}: {error}"))
}

// Lane B: the other sources (`examples/oracle_b/mod.rs`).
#[path = "oracle_b/mod.rs"]
mod lane_b;

fn run(case: &Value) -> Result<Value, String> {
    if let Some(answer) = lane_b::run(case) {
        return answer;
    }
    Ok(match text(case, "op") {
        "slug" => {
            let cwd = text(case, "cwd");
            json!([
                project_slug::project_slug_for(cwd, platform(case)),
                project_slug::project_slug_is_truncated(cwd, platform(case)),
                project_slug::project_slug_hash(cwd),
            ])
        }
        "display" => json!(project_slug::project_display_for(
            text(case, "slug"),
            text(case, "home"),
            platform(case)
        )),
        "redact" => json!(redact::redact(
            text(case, "value"),
            &RedactOptions {
                home: Some(text(case, "home").to_owned()),
                head: case
                    .get("head")
                    .and_then(Value::as_u64)
                    .map(|head| head as usize),
                prose: case.get("prose").and_then(Value::as_bool).unwrap_or(false),
            }
        )),
        "secrets" => json!(redact::redact_secrets(
            text(case, "value"),
            case.get("prose").and_then(Value::as_bool).unwrap_or(false)
        )),
        "collapse" => {
            if case
                .get("anywhere")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                json!(redact::collapse_home_anywhere(
                    text(case, "value"),
                    text(case, "home")
                ))
            } else {
                json!(redact::collapse_home(
                    text(case, "value"),
                    text(case, "home")
                ))
            }
        }
        "date" => json!(date::parse(text(case, "text"))),
        "codex-stamp" => json!(date::parse_value(case.get("value").unwrap_or(&Value::Null))),
        "read-stamp" => json!(date::parse_value_capped(
            case.get("value").unwrap_or(&Value::Null),
            200
        )),
        "resets-at" => json!(date::resets_at_ms(
            case.get("value").unwrap_or(&Value::Null)
        )),
        "clean" => json!(task_text::clean_task_text(text(case, "raw"))),
        "strip" => json!(task_text::strip_harness_text(text(case, "raw"))),
        "extract" => json!(task_text::extract_task_text(
            case.get("message").unwrap_or(&Value::Null)
        )),
        "clip" => json!(wire::clip(text(case, "value"))),
        "number" => json!(js::json_number(
            case.get("value")
                .and_then(Value::as_f64)
                .unwrap_or(f64::NAN)
        )),
        "state" => json!(wire::to_json(&wire::to_wire_state(
            &decode::<StateSnapshot>(case, "snapshot")?,
            &options(case)
        ))),
        "ended" => json!(wire::to_json(&wire::to_wire_session_ended(
            &decode::<SessionEnded>(case, "ended")?,
            &options(case)
        ))),
        "history" => json!(wire::to_json(&wire::to_wire_history(
            &decode::<History>(case, "history")?,
            &options(case)
        ))),
        "page" => json!(wire::to_json(&wire::to_wire_history_page(
            &decode::<HistoryListPage>(case, "page")?,
            &options(case)
        ))),
        "ids" => json!(wire::to_json(&wire::to_wire_history_ids(&decode::<
            HistoryIdsResult,
        >(
            case, "ids"
        )?))),
        // Lane A: Claude live sessions and history (`oracle_parts/lane_a.rs`).
        op if lane_a::OPS.contains(&op) => lane_a::run(op, case)?,
        // The join (`oracle_parts/join.rs`).
        op if join::OPS.contains(&op) => join::run(op, case)?,
        other => return Err(format!("unknown op {other}")),
    })
}

// Lane A.
#[path = "oracle_parts/join.rs"]
mod join;
#[path = "oracle_parts/lane_a.rs"]
mod lane_a;

fn main() -> io::Result<()> {
    if std::env::args().any(|arg| arg == "--lane-b-live") {
        return lane_b::interactive();
    }
    let stdin = io::stdin();
    let mut out = BufWriter::new(io::stdout().lock());
    for line in stdin.lock().lines() {
        let line = line?;
        if line.is_empty() {
            continue;
        }
        let answer = match parse_lossy(&line) {
            Ok(case) => match run(&case) {
                Ok(value) => json!({ "out": value }),
                Err(error) => json!({ "error": error }),
            },
            Err(error) => json!({ "error": format!("bad case: {error}") }),
        };
        writeln!(out, "{answer}")?;
    }
    out.flush()
}
