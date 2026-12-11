//! The metadata-only transcript extractor: **the privacy boundary**. The port of
//! `packages/core/src/transcript-extract.ts`.
//!
//! A transcript line carries the prompt, the model's reasoning, tool inputs, tool results,
//! file contents, the working directory and the git branch. Nazar draws *how much* and *how
//! long*, never *what*, so this does not filter a parsed line: it builds a new
//! [`TranscriptEvent`] from a closed list of fields and lets everything else fall on the
//! floor with the parsed value, which is dropped before the function returns. The list
//! (`docs/pinned-internal-formats.md`):
//!
//! `type` · `timestamp` · `uuid` · `parentUuid` · `sessionId` · `agentId` · `isSidechain` ·
//! `requestId` · `apiBlockIndex` · `effort` · `message.id` · `message.model` ·
//! `message.role` · `message.usage.{input_tokens, output_tokens,
//! cache_creation_input_tokens, cache_read_input_tokens}` · the `name` of `tool_use`
//! content blocks · `toolUseResult.{agentId, resolvedModel, status, isAsync}` and its
//! duration numbers.
//!
//! Every string read is an id, a model name, a timestamp or a tool name, so a string longer
//! than [`MAX_EXTRACTED_STRING`] UTF-16 units is not what it claims to be and is dropped
//! whole, never cut.
//!
//! The one prose field is [`TranscriptEvent::task_text`], read by [`crate::task_text`] from a
//! `user` line **only when [`ExtractOptions::task_text`] is set**. With the switch off the
//! code path is not entered, so the text is never in the process.

use serde_json::{Map, Value};

use crate::js;
use crate::json::{self, finite_number};
use crate::task_text::{ExtractOptions, extract_task_text};

pub use crate::agent_done::LastLineType as ReadLineType;

/// Longest string the extractor carries out of a line, in UTF-16 code units.
pub const MAX_EXTRACTED_STRING: usize = 200;

/// `toolUseResult.status` values that mean "the tool returned before the agent did". A
/// bridge carrying one is a launch record and never ends an agent.
pub const LAUNCH_STATUSES: [&str; 1] = ["async_launched"];

/// The four usage counters, renamed to Nazar's node model. At least one is present.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ExtractedUsage {
    /// `input_tokens`.
    pub input: Option<f64>,
    /// `output_tokens`.
    pub output: Option<f64>,
    /// `cache_read_input_tokens`.
    pub cache_read: Option<f64>,
    /// `cache_creation_input_tokens`.
    pub cache_write: Option<f64>,
}

/// What a parent line says about a subagent it launched. Never the `prompt`, the
/// `description`, `stdout`, `stderr` or `content` the same object carries.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ExtractedToolUseResult {
    /// The subagent's id: names `subagents/agent-<id>.jsonl`.
    pub agent_id: Option<String>,
    /// The full model id (`claude-opus-5[1m]`).
    pub resolved_model: Option<String>,
    /// `totalDurationMs`, else `durationMs`, else `durationSeconds` times 1000.
    pub duration_ms: Option<f64>,
    /// `async_launched` is the only value observed. An enum, never free text.
    pub status: Option<String>,
    /// `isAsync`: the tool returned at launch, so this result is not an ending.
    pub is_async: Option<bool>,
}

/// One transcript line, reduced to what Nazar is allowed to know.
#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptEvent {
    /// `assistant` or `user`; nothing else is read.
    pub kind: ReadLineType,
    /// `timestamp`, as written.
    pub timestamp: Option<String>,
    /// `uuid`.
    pub uuid: Option<String>,
    /// `parentUuid`.
    pub parent_uuid: Option<String>,
    /// `sessionId`.
    pub session_id: Option<String>,
    /// `agentId`: on every line of a subagent transcript.
    pub agent_id: Option<String>,
    /// `isSidechain`.
    pub is_sidechain: Option<bool>,
    /// `requestId`.
    pub request_id: Option<String>,
    /// `apiBlockIndex`.
    pub api_block_index: Option<f64>,
    /// `effort`.
    pub effort: Option<String>,
    /// `message.id`.
    pub message_id: Option<String>,
    /// `message.model`.
    pub model: Option<String>,
    /// `message.role`.
    pub role: Option<String>,
    /// `message.usage`, the four counters.
    pub usage: Option<ExtractedUsage>,
    /// Names of the `tool_use` blocks on this line, in order. Never empty when present.
    pub tool_names: Option<Vec<String>>,
    /// The parent-to-subagent bridge.
    pub tool_use_result: Option<ExtractedToolUseResult>,
    /// The human turn's own words, cleaned and capped by [`crate::task_text`]. Present only
    /// when the caller asked for task text, and only on a `user` line that carried something
    /// a person typed.
    pub task_text: Option<String>,
}

impl TranscriptEvent {
    fn new(kind: ReadLineType) -> Self {
        TranscriptEvent {
            kind,
            timestamp: None,
            uuid: None,
            parent_uuid: None,
            session_id: None,
            agent_id: None,
            is_sidechain: None,
            request_id: None,
            api_block_index: None,
            effort: None,
            message_id: None,
            model: None,
            role: None,
            usage: None,
            tool_names: None,
            tool_use_result: None,
            task_text: None,
        }
    }
}

/// A short string, or nothing. Length-capped so no body can ride out here.
fn read_short_string(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    let length = js::len16(text);
    (length > 0 && length <= MAX_EXTRACTED_STRING).then(|| text.to_owned())
}

fn read_number(value: Option<&Value>) -> Option<f64> {
    value.and_then(finite_number)
}

fn read_boolean(value: Option<&Value>) -> Option<bool> {
    value?.as_bool()
}

fn read_line_type(value: Option<&Value>) -> Option<ReadLineType> {
    match value?.as_str()? {
        "assistant" => Some(ReadLineType::Assistant),
        "user" => Some(ReadLineType::User),
        _ => None,
    }
}

/// The four counters and nothing else, though `usage` carries eleven keys.
fn read_usage(value: Option<&Value>) -> Option<ExtractedUsage> {
    let record = value?.as_object()?;
    let usage = ExtractedUsage {
        input: read_number(record.get("input_tokens")),
        output: read_number(record.get("output_tokens")),
        cache_write: read_number(record.get("cache_creation_input_tokens")),
        cache_read: read_number(record.get("cache_read_input_tokens")),
    };
    (usage.input.is_some()
        || usage.output.is_some()
        || usage.cache_write.is_some()
        || usage.cache_read.is_some())
    .then_some(usage)
}

/// `tool_use` block names, in order. No id, no input, nothing else.
fn read_tool_names(content: Option<&Value>) -> Option<Vec<String>> {
    let blocks = content?.as_array()?;
    let names: Vec<String> = blocks
        .iter()
        .filter_map(Value::as_object)
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("tool_use"))
        .filter_map(|block| read_short_string(block.get("name")))
        .collect();
    (!names.is_empty()).then_some(names)
}

/// The parent-to-subagent bridge, and nothing near it.
fn read_tool_use_result(value: Option<&Value>) -> Option<ExtractedToolUseResult> {
    let record = value?.as_object()?;
    let agent_id = read_short_string(record.get("agentId"));
    let resolved_model = read_short_string(record.get("resolvedModel"));
    let duration = read_number(record.get("totalDurationMs"))
        .or_else(|| read_number(record.get("durationMs")))
        .or_else(|| read_number(record.get("durationSeconds")).map(|seconds| seconds * 1000.0));
    let status = read_short_string(record.get("status"));
    let is_async = read_boolean(record.get("isAsync"));
    if agent_id.is_none() && resolved_model.is_none() && duration.is_none() {
        return None;
    }
    Some(ExtractedToolUseResult {
        agent_id,
        resolved_model,
        duration_ms: duration,
        status,
        is_async,
    })
}

/// Did this `toolUseResult` mean the subagent *ended*? An asynchronous launch says so in two
/// ways and either is enough; anything else, including the older shape with neither key, is
/// a real result.
#[must_use]
pub fn is_completion_result(result: &ExtractedToolUseResult) -> bool {
    if result.is_async == Some(true) {
        return false;
    }
    !result
        .status
        .as_deref()
        .is_some_and(|status| LAUNCH_STATUSES.contains(&status))
}

/// Parse one JSONL line into a [`TranscriptEvent`], or `None` when the line is not JSON, not
/// an object, or not a type that is read.
#[must_use]
pub fn extract_transcript_line(raw: &str, options: ExtractOptions) -> Option<TranscriptEvent> {
    if raw.is_empty() {
        return None;
    }
    let parsed = json::parse_lossy(raw).ok()?;
    extract_transcript_record(&parsed, options)
}

/// The same, for a value that has already been parsed.
#[must_use]
pub fn extract_transcript_record(
    parsed: &Value,
    options: ExtractOptions,
) -> Option<TranscriptEvent> {
    let record: &Map<String, Value> = parsed.as_object()?;
    let kind = read_line_type(record.get("type"))?;
    let mut event = TranscriptEvent::new(kind);

    event.timestamp = read_short_string(record.get("timestamp"));
    event.uuid = read_short_string(record.get("uuid"));
    event.parent_uuid = read_short_string(record.get("parentUuid"));
    event.session_id = read_short_string(record.get("sessionId"));
    event.agent_id = read_short_string(record.get("agentId"));
    event.is_sidechain = read_boolean(record.get("isSidechain"));
    event.request_id = read_short_string(record.get("requestId"));
    event.api_block_index = read_number(record.get("apiBlockIndex"));
    event.effort = read_short_string(record.get("effort"));

    if let Some(message) = record.get("message").and_then(Value::as_object) {
        event.message_id = read_short_string(message.get("id"));
        event.model = read_short_string(message.get("model"));
        event.role = read_short_string(message.get("role"));
        event.usage = read_usage(message.get("usage"));
        event.tool_names = read_tool_names(message.get("content"));
    }

    event.tool_use_result = read_tool_use_result(record.get("toolUseResult"));

    // The whole opt-in is this one guarded call, and it is the last thing done on purpose:
    // with the switch off the reader below never runs. `user` only: an assistant line's
    // text is the model's answer, which is not a task at any setting.
    if options.task_text && kind == ReadLineType::User {
        event.task_text = extract_task_text(record.get("message").unwrap_or(&Value::Null));
    }

    Some(event)
}

#[cfg(test)]
mod tests {
    //! The pure tests of `packages/core/test/transcript-extract.test.ts` and the extractor
    //! half of `task-text.test.ts`, under the same names. The fixture-driven ones and the
    //! sentinel gate are in `tests/transcript.rs`.

    use super::*;
    use serde_json::json;

    const OFF: ExtractOptions = ExtractOptions { task_text: false };
    const ON: ExtractOptions = ExtractOptions { task_text: true };

    fn line(value: &Value) -> String {
        value.to_string()
    }

    #[test]
    fn line_types_other_than_assistant_and_user_are_skipped_whole() {
        for kind in [
            "attachment",
            "summary",
            "system",
            "file-history-snapshot",
            "ai-title",
        ] {
            let raw = line(
                &json!({ "type": kind, "uuid": "u", "message": { "id": "msg_1", "usage": { "output_tokens": 9 } } }),
            );
            assert_eq!(
                extract_transcript_line(&raw, OFF),
                None,
                "{kind} must not be read"
            );
        }
    }

    #[test]
    fn malformed_input_never_throws() {
        for raw in [
            "",
            "{",
            "null",
            "[]",
            "\"a string\"",
            "{\"type\":\"assistant\"",
            "{\"type\":42}",
        ] {
            assert_eq!(extract_transcript_line(raw, OFF), None, "{raw}");
        }
        assert_eq!(
            extract_transcript_line("{\"type\":\"assistant\"}", OFF).map(|event| event.kind),
            Some(ReadLineType::Assistant)
        );
    }

    #[test]
    fn a_string_longer_than_the_cap_is_not_an_id_and_is_dropped() {
        let long = "x".repeat(MAX_EXTRACTED_STRING + 1);
        let event = extract_transcript_line(
            &line(&json!({ "type": "assistant", "uuid": long, "sessionId": long, "message": { "model": long, "id": "msg_1" } })),
            OFF,
        )
        .unwrap();
        assert_eq!(event.uuid, None);
        assert_eq!(event.session_id, None);
        assert_eq!(event.model, None);
        assert_eq!(event.message_id.as_deref(), Some("msg_1"));
        // The cap is in UTF-16 units: 100 astral characters are exactly at it.
        let astral = "\u{1F4CA}".repeat(100);
        let at_cap =
            extract_transcript_line(&line(&json!({ "type": "user", "uuid": astral })), OFF)
                .unwrap();
        assert_eq!(at_cap.uuid.as_deref(), Some(astral.as_str()));
    }

    #[test]
    fn an_asynchronous_launch_is_not_a_completion_and_the_older_shape_is() {
        let synchronous = extract_transcript_line(
            &line(&json!({
                "type": "user",
                "toolUseResult": { "agentId": "a0000000000000009", "resolvedModel": "claude-opus-5[1m]", "totalDurationMs": 91_000 },
            })),
            OFF,
        )
        .and_then(|event| event.tool_use_result)
        .unwrap();
        assert_eq!(
            synchronous,
            ExtractedToolUseResult {
                agent_id: Some("a0000000000000009".into()),
                resolved_model: Some("claude-opus-5[1m]".into()),
                duration_ms: Some(91_000.0),
                ..ExtractedToolUseResult::default()
            }
        );
        assert!(is_completion_result(&synchronous));

        let with = |status: Option<&str>, is_async: Option<bool>| ExtractedToolUseResult {
            agent_id: Some("a1".into()),
            status: status.map(str::to_owned),
            is_async,
            ..ExtractedToolUseResult::default()
        };
        assert!(is_completion_result(&with(Some("completed"), None)));
        assert!(!is_completion_result(&with(Some("async_launched"), None)));
        assert!(!is_completion_result(&with(None, Some(true))));
        assert_eq!(LAUNCH_STATUSES, ["async_launched"]);
    }

    #[test]
    fn durations_fall_back_in_order_and_seconds_become_milliseconds() {
        let result = |value: Value| {
            extract_transcript_record(&json!({ "type": "user", "toolUseResult": value }), OFF)
                .and_then(|event| event.tool_use_result)
        };
        assert_eq!(
            result(json!({ "durationMs": 5, "durationSeconds": 9 })).and_then(|r| r.duration_ms),
            Some(5.0)
        );
        assert_eq!(
            result(json!({ "durationSeconds": 1.5 })).and_then(|r| r.duration_ms),
            Some(1500.0)
        );
        // A status alone is not a bridge.
        assert_eq!(
            result(json!({ "status": "async_launched", "isAsync": true })),
            None
        );
    }

    // `task-text.test.ts`, the extractor half.

    fn user_line(text: &str) -> String {
        line(&json!({
            "type": "user",
            "uuid": "u1",
            "timestamp": "2026-09-09T03:50:00.000Z",
            "message": { "role": "user", "content": [{ "type": "text", "text": text }] },
        }))
    }

    #[test]
    fn nothing_is_read_out_of_a_line_unless_the_caller_asked_for_it() {
        let raw = user_line("rebuild the index and tell me what changed");
        for options in [ExtractOptions::default(), OFF] {
            let event = extract_transcript_line(&raw, options).expect("still read for metadata");
            assert_eq!(event.kind, ReadLineType::User);
            // Absent, not empty.
            assert_eq!(event.task_text, None);
            assert!(!format!("{event:?}").contains("rebuild the index"));
        }
        assert_eq!(
            extract_transcript_line(&raw, ON)
                .and_then(|event| event.task_text)
                .as_deref(),
            Some("rebuild the index and tell me what changed")
        );
    }

    #[test]
    fn an_assistant_line_never_yields_a_task_however_it_is_asked() {
        let raw = line(&json!({
            "type": "assistant",
            "message": { "role": "assistant", "model": "claude-opus-5", "content": [{ "type": "text", "text": "Here is what I found in the index." }] },
        }));
        let event = extract_transcript_line(&raw, ON).unwrap();
        assert_eq!(event.task_text, None);
        assert!(!format!("{event:?}").contains("Here is what I found"));
    }

    #[test]
    fn a_tool_result_is_not_a_human_turn() {
        // The record half of the TypeScript test; the `extractTaskText` half is in
        // `task_text`.
        let message = json!({
            "role": "user",
            "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": "export const answer = 42;" }],
        });
        let event = extract_transcript_record(&json!({ "type": "user", "message": message }), ON);
        assert!(!format!("{event:?}").contains("answer = 42"));
    }
}
