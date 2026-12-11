//! Deduplicated token totals and the last-seen fields the hover card shows, per transcript.
//! The port of `packages/core/src/transcript-stats.ts`.
//!
//! The trap this exists for: Claude Code writes **one transcript line per content block**,
//! and every copy carries the full `usage` object. Summing lines inflated a real session by
//! 2.08x and the shipped fixture slice by 2.49x. The key is `(message.id, requestId)`, joined
//! with a NUL exactly as the TypeScript joined it; all copies of one key carry identical
//! usage, so the last one wins. A line with no `requestId` is keyed on `message.id` alone and
//! counted ([`TranscriptStats::dedupe_fallbacks`]).
//!
//! One instance per file: a session's transcript and each subagent's are counted separately
//! and only added together at the top ([`add_totals`]), so a subagent's tokens are never
//! folded into its parent's.
//!
//! The arithmetic is the TypeScript's, step for step (subtract the previous copy, then add
//! the new one), so a total is the same `f64` the canvas was sent before.

use std::collections::HashMap;

use crate::date;
use crate::model::SessionTokens;
use crate::transcript_extract::{
    ExtractedUsage, ReadLineType, TranscriptEvent, is_completion_result,
};

/// Token totals, always four numbers once anything at all has been counted.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TokenTotals {
    /// `in`.
    pub input: f64,
    /// `out`.
    pub output: f64,
    /// `cacheRead`.
    pub cache_read: f64,
    /// `cacheWrite`.
    pub cache_write: f64,
}

impl TokenTotals {
    /// The same four numbers as the model's optional counters, all present.
    #[must_use]
    pub fn to_session_tokens(self) -> SessionTokens {
        SessionTokens {
            input: Some(self.input),
            output: Some(self.output),
            cache_read: Some(self.cache_read),
            cache_write: Some(self.cache_write),
        }
    }

    fn plus(self, usage: &ExtractedUsage) -> Self {
        TokenTotals {
            input: self.input + usage.input.unwrap_or(0.0),
            output: self.output + usage.output.unwrap_or(0.0),
            cache_read: self.cache_read + usage.cache_read.unwrap_or(0.0),
            cache_write: self.cache_write + usage.cache_write.unwrap_or(0.0),
        }
    }

    fn minus(self, usage: &ExtractedUsage) -> Self {
        TokenTotals {
            input: self.input - usage.input.unwrap_or(0.0),
            output: self.output - usage.output.unwrap_or(0.0),
            cache_read: self.cache_read - usage.cache_read.unwrap_or(0.0),
            cache_write: self.cache_write - usage.cache_write.unwrap_or(0.0),
        }
    }
}

/// What a parent line told us about one subagent it launched.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AgentBridge {
    /// Full model id, `claude-opus-5[1m]` style.
    pub model_id: Option<String>,
    /// Wall time the tool call reported, when it reported one.
    pub duration_ms: Option<f64>,
    /// The tool result was an *ending* rather than a launch. On Claude Code 2.1.263 the
    /// `Agent` tool returns at launch, so most bridges are launch records: they supply the
    /// model id and say nothing about whether the agent finished.
    pub completed: bool,
    /// `async_launched`, or absent on the synchronous shape.
    pub status: Option<String>,
}

/// `message.id` and `requestId`, or `message.id` alone when there is no request id.
fn dedupe_key(event: &TranscriptEvent) -> Option<String> {
    let message_id = event.message_id.as_deref()?;
    Some(format!(
        "{message_id}\u{0}{}",
        event.request_id.as_deref().unwrap_or("")
    ))
}

/// One transcript's accumulator. See the module documentation.
#[derive(Debug, Clone, Default)]
pub struct TranscriptStats {
    usage_by_key: HashMap<String, ExtractedUsage>,
    running: TokenTotals,
    naive: TokenTotals,
    lines: u64,
    assistant_lines: u64,
    fallbacks: u64,
    tool_call_count: u64,
    last_model: Option<String>,
    last_effort: Option<String>,
    current_tool: Option<String>,
    last_type: Option<ReadLineType>,
    last_assistant_had_tool_use: bool,
    first_timestamp_ms: Option<f64>,
    last_timestamp_ms: Option<f64>,
    first_task: Option<String>,
    last_task: Option<String>,
    bridges: HashMap<String, AgentBridge>,
}

impl TranscriptStats {
    /// An empty accumulator.
    #[must_use]
    pub fn new() -> Self {
        TranscriptStats::default()
    }

    /// Every event handed to [`add`](Self::add).
    #[must_use]
    pub fn line_count(&self) -> u64 {
        self.lines
    }

    /// Assistant lines seen, duplicates included.
    #[must_use]
    pub fn assistant_line_count(&self) -> u64 {
        self.assistant_lines
    }

    /// Distinct dedupe keys: the real message count.
    #[must_use]
    pub fn unique_message_count(&self) -> u64 {
        self.usage_by_key.len() as u64
    }

    /// Lines keyed on `message.id` alone because they carried no `requestId`.
    #[must_use]
    pub fn dedupe_fallbacks(&self) -> u64 {
        self.fallbacks
    }

    /// Deduplicated totals, or `None` when no usage has been seen at all.
    #[must_use]
    pub fn tokens(&self) -> Option<TokenTotals> {
        (!self.usage_by_key.is_empty()).then_some(self.running)
    }

    /// What a reader without the dedupe would have reported. Diagnostics only.
    #[must_use]
    pub fn naive_tokens(&self) -> Option<TokenTotals> {
        (self.assistant_lines > 0).then_some(self.naive)
    }

    /// Last `message.model` seen.
    #[must_use]
    pub fn model(&self) -> Option<&str> {
        self.last_model.as_deref()
    }

    /// Last `effort` seen.
    #[must_use]
    pub fn effort(&self) -> Option<&str> {
        self.last_effort.as_deref()
    }

    /// The last `tool_use` name on the latest assistant line; clears itself when the next
    /// assistant line carries no tool call.
    #[must_use]
    pub fn current_tool(&self) -> Option<&str> {
        self.current_tool.as_deref()
    }

    /// `tool_use` blocks seen. Blocks are not duplicated, lines are.
    #[must_use]
    pub fn tool_calls(&self) -> u64 {
        self.tool_call_count
    }

    /// Type of the last line read: the `quiet-turn` signal needs it.
    #[must_use]
    pub fn last_line_type(&self) -> Option<ReadLineType> {
        self.last_type
    }

    /// The transcript ends on an assistant line that opened a tool call nobody has answered.
    #[must_use]
    pub fn pending_tool_use(&self) -> bool {
        self.last_type == Some(ReadLineType::Assistant) && self.last_assistant_had_tool_use
    }

    /// Epoch ms of the earliest timestamped line.
    #[must_use]
    pub fn started_at(&self) -> Option<f64> {
        self.first_timestamp_ms
    }

    /// Epoch ms of the latest timestamped line.
    #[must_use]
    pub fn last_event_at(&self) -> Option<f64> {
        self.last_timestamp_ms
    }

    /// `toolUseResult` bridges seen in this transcript, by subagent id.
    #[must_use]
    pub fn agent_bridges(&self) -> &HashMap<String, AgentBridge> {
        &self.bridges
    }

    /// The **first** human turn: a subagent's brief. Absent unless task text was read.
    #[must_use]
    pub fn first_task(&self) -> Option<&str> {
        self.first_task.as_deref()
    }

    /// The **last** human turn: what a session was asked most recently. Absent unless task
    /// text was read.
    #[must_use]
    pub fn last_task(&self) -> Option<&str> {
        self.last_task.as_deref()
    }

    /// Fold one event in. Order matters only for the last-seen fields.
    pub fn add(&mut self, event: &TranscriptEvent) {
        self.lines += 1;
        self.last_type = Some(event.kind);

        if let Some(ms) = event.timestamp.as_deref().and_then(date::parse) {
            if self.first_timestamp_ms.is_none_or(|first| ms < first) {
                self.first_timestamp_ms = Some(ms);
            }
            if self.last_timestamp_ms.is_none_or(|last| ms > last) {
                self.last_timestamp_ms = Some(ms);
            }
        }

        if let Some(result) = &event.tool_use_result {
            if let Some(agent_id) = &result.agent_id {
                let entry = AgentBridge {
                    model_id: result.resolved_model.clone(),
                    duration_ms: result.duration_ms,
                    completed: is_completion_result(result),
                    status: result.status.clone(),
                };
                // A launch is written once and an ending once, so an ending is never
                // overwritten by a stale launch arriving after it: the launch's fields are
                // laid over the ending and `completed` stays true.
                let merged = match self.bridges.get(agent_id) {
                    Some(previous) if previous.completed && !entry.completed => AgentBridge {
                        model_id: entry.model_id.or_else(|| previous.model_id.clone()),
                        duration_ms: entry.duration_ms.or(previous.duration_ms),
                        completed: true,
                        status: entry.status.or_else(|| previous.status.clone()),
                    },
                    _ => entry,
                };
                self.bridges.insert(agent_id.clone(), merged);
            }
        }

        if let Some(task) = &event.task_text {
            if self.first_task.is_none() {
                self.first_task = Some(task.clone());
            }
            self.last_task = Some(task.clone());
        }

        if event.kind != ReadLineType::Assistant {
            return;
        }
        self.assistant_lines += 1;

        if let Some(model) = &event.model {
            self.last_model = Some(model.clone());
        }
        if let Some(effort) = &event.effort {
            self.last_effort = Some(effort.clone());
        }

        let names = event.tool_names.as_ref();
        self.current_tool = names.and_then(|names| names.last().cloned());
        self.last_assistant_had_tool_use = names.is_some();
        if let Some(names) = names {
            self.tool_call_count += names.len() as u64;
        }

        let Some(usage) = &event.usage else {
            return;
        };
        self.naive = self.naive.plus(usage);

        let Some(key) = dedupe_key(event) else {
            return;
        };
        if event.request_id.is_none() {
            self.fallbacks += 1;
        }
        if let Some(previous) = self.usage_by_key.get(&key) {
            self.running = self.running.minus(previous);
        }
        self.usage_by_key.insert(key, *usage);
        self.running = self.running.plus(usage);
    }

    /// Throw everything away: what a file truncated under the tailer means.
    pub fn reset(&mut self) {
        *self = TranscriptStats::default();
    }
}

/// Sum already-deduplicated totals, in order. `None` when every one is `None`: nothing seen
/// shows nothing, not zero.
#[must_use]
pub fn add_totals(totals: &[Option<TokenTotals>]) -> Option<TokenTotals> {
    let mut seen = false;
    let mut sum = TokenTotals::default();
    for one in totals.iter().flatten() {
        seen = true;
        sum.input += one.input;
        sum.output += one.output;
        sum.cache_read += one.cache_read;
        sum.cache_write += one.cache_write;
    }
    seen.then_some(sum)
}

#[cfg(test)]
mod tests {
    //! The inline tests of `packages/core/test/transcript-stats.test.ts` and the accumulator
    //! half of `task-text.test.ts`, under the same names. The fixture-driven ones are in
    //! `tests/transcript.rs`.

    use super::*;
    use crate::task_text::ExtractOptions;
    use crate::transcript_extract::extract_transcript_line;
    use serde_json::{Value, json};

    fn add(stats: &mut TranscriptStats, line: &Value, options: ExtractOptions) {
        if let Some(event) = extract_transcript_line(&line.to_string(), options) {
            stats.add(&event);
        }
    }

    #[test]
    fn a_line_without_a_request_id_falls_back_to_message_id_and_is_counted() {
        let mut stats = TranscriptStats::new();
        let line = |extra: Value| {
            let mut base = json!({
                "type": "assistant",
                "timestamp": "2026-09-07T00:00:00.000Z",
                "message": {
                    "id": "msg_000000000000000000000001",
                    "model": "claude-opus-5",
                    "role": "assistant",
                    "usage": { "input_tokens": 1, "output_tokens": 10, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0 },
                },
            });
            if let (Some(base), Some(extra)) = (base.as_object_mut(), extra.as_object()) {
                base.extend(extra.clone());
            }
            base
        };
        add(&mut stats, &line(json!({})), ExtractOptions::default());
        add(&mut stats, &line(json!({})), ExtractOptions::default());
        assert_eq!(
            stats.dedupe_fallbacks(),
            2,
            "both lines took the fallback path"
        );
        assert_eq!(stats.unique_message_count(), 1);
        assert_eq!(stats.tokens().unwrap().output, 10.0);

        add(
            &mut stats,
            &line(json!({ "requestId": "req_000000000000000000000001" })),
            ExtractOptions::default(),
        );
        assert_eq!(stats.unique_message_count(), 2);
        assert_eq!(stats.tokens().unwrap().output, 20.0);
        assert_eq!(stats.dedupe_fallbacks(), 2);
    }

    #[test]
    fn the_current_tool_clears_when_the_latest_assistant_line_is_not_a_tool_call() {
        let mut stats = TranscriptStats::new();
        let assistant = |content: Value, id: &str| {
            json!({
                "type": "assistant",
                "message": { "id": id, "role": "assistant", "content": content, "usage": { "output_tokens": 1 } },
                "requestId": "req_000000000000000000000001",
            })
        };
        add(
            &mut stats,
            &assistant(json!([{ "type": "tool_use", "name": "Bash" }]), "msg_1"),
            ExtractOptions::default(),
        );
        assert_eq!(stats.current_tool(), Some("Bash"));
        add(
            &mut stats,
            &assistant(json!([{ "type": "text", "text": "[redacted]" }]), "msg_2"),
            ExtractOptions::default(),
        );
        assert_eq!(stats.current_tool(), None);
        assert_eq!(stats.tool_calls(), 1);
    }

    #[test]
    fn a_real_ending_is_never_overwritten_by_a_launch_record_arriving_after_it() {
        let mut stats = TranscriptStats::new();
        for result in [
            json!({ "agentId": "a1", "resolvedModel": "claude-opus-5[1m]", "totalDurationMs": 5000 }),
            json!({ "agentId": "a1", "resolvedModel": "claude-opus-5[1m]", "isAsync": true, "status": "async_launched" }),
        ] {
            add(
                &mut stats,
                &json!({ "type": "user", "toolUseResult": result }),
                ExtractOptions::default(),
            );
        }
        let bridge = &stats.agent_bridges()["a1"];
        assert!(bridge.completed);
        // `{ ...previous, ...entry, completed: true }`: the ending's duration survives, the
        // launch's status is laid over it.
        assert_eq!(bridge.duration_ms, Some(5000.0));
        assert_eq!(bridge.status.as_deref(), Some("async_launched"));
    }

    #[test]
    fn add_totals_of_nothing_is_nothing() {
        assert_eq!(add_totals(&[None, None]), None);
        assert_eq!(add_totals(&[]), None);
    }

    // `task-text.test.ts`, the accumulator half.

    fn user_line(text: &str) -> Value {
        json!({
            "type": "user",
            "uuid": "u1",
            "timestamp": "2026-09-09T03:50:00.000Z",
            "message": { "role": "user", "content": [{ "type": "text", "text": text }] },
        })
    }

    const ON: ExtractOptions = ExtractOptions { task_text: true };

    #[test]
    fn a_session_shows_its_last_human_turn_and_a_subagent_its_first() {
        let mut stats = TranscriptStats::new();
        for line in [
            user_line("the brief: map the readers"),
            json!({ "type": "assistant", "message": { "role": "assistant", "content": [] } }),
            json!({ "type": "user", "message": { "role": "user", "content": [{ "type": "tool_result", "content": "lots of output" }] } }),
            user_line("now also check the desktop shell"),
        ] {
            add(&mut stats, &line, ON);
        }
        assert_eq!(stats.first_task(), Some("the brief: map the readers"));
        assert_eq!(stats.last_task(), Some("now also check the desktop shell"));
        assert!(!format!("{stats:?}").contains("lots of output"));
    }

    #[test]
    fn with_the_switch_off_the_reader_holds_no_task_at_either_end() {
        let mut stats = TranscriptStats::new();
        for line in [user_line("first thing"), user_line("second thing")] {
            add(&mut stats, &line, ExtractOptions::default());
        }
        assert_eq!(stats.first_task(), None);
        assert_eq!(stats.last_task(), None);
        assert!(!format!("{stats:?}").contains("thing"));
    }

    #[test]
    fn a_truncated_file_resets_both_ends_with_everything_else() {
        let mut stats = TranscriptStats::new();
        add(&mut stats, &user_line("something"), ON);
        assert_eq!(stats.first_task(), Some("something"));
        stats.reset();
        assert_eq!(stats.first_task(), None);
        assert_eq!(stats.last_task(), None);
    }
}
