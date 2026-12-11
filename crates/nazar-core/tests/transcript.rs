//! The fixture-driven tests of `packages/core/test/transcript-extract.test.ts` and
//! `packages/core/test/transcript-stats.test.ts`, under the same names, and the sentinel
//! gate: a transcript line whose every free-text field holds a sentinel goes through the
//! extractor, the accumulator and the tree builder, and the sentinel survives nowhere.
//!
//! "Nowhere" is checked against the `Debug` rendering of every value, which prints every
//! string the value holds; the TypeScript checked `JSON.stringify`, which did the same.

mod support;

use std::collections::HashMap;

use nazar_core::agent_tree::{AgentActivity, BuildAgentTreeOptions, build_agent_tree};
use nazar_core::date;
use nazar_core::subagent_meta::parse_agent_meta;
use nazar_core::task_text::ExtractOptions;
use nazar_core::transcript_extract::{
    ExtractedToolUseResult, ExtractedUsage, ReadLineType, TranscriptEvent, extract_transcript_line,
    is_completion_result,
};
use nazar_core::transcript_stats::{AgentBridge, TokenTotals, TranscriptStats, add_totals};
use serde_json::{Value, json};
use support::fixtures_dir;

const SENTINEL: &str = "LEAK-SENTINEL-7f3a";
const OFF: ExtractOptions = ExtractOptions { task_text: false };

fn fixture_lines(name: &str) -> Vec<String> {
    std::fs::read_to_string(fixtures_dir().join(name))
        .unwrap()
        .split('\n')
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

fn stats_for(name: &str) -> TranscriptStats {
    let mut stats = TranscriptStats::new();
    for line in fixture_lines(name) {
        if let Some(event) = extract_transcript_line(&line, OFF) {
            stats.add(&event);
        }
    }
    stats
}

fn totals(input: f64, output: f64, cache_read: f64, cache_write: f64) -> TokenTotals {
    TokenTotals {
        input,
        output,
        cache_read,
        cache_write,
    }
}

/* ---- transcript-extract.test.ts ---------------------------------------- */

#[test]
fn an_assistant_line_yields_exactly_the_pinned_field_set() {
    let line = &fixture_lines("subagents/agent-a0000000000000006.jsonl")[1];
    let event = extract_transcript_line(line, OFF).unwrap();
    assert_eq!(event.kind, ReadLineType::Assistant);
    assert_eq!(event.agent_id.as_deref(), Some("a0000000000000006"));
    assert_eq!(event.is_sidechain, Some(true));
    assert_eq!(
        event.session_id.as_deref(),
        Some("00000000-0000-4000-8000-000000000005")
    );
    assert_eq!(event.model.as_deref(), Some("claude-opus-5"));
    assert_eq!(event.role.as_deref(), Some("assistant"));
    assert_eq!(event.effort.as_deref(), Some("xhigh"));
    assert_eq!(event.api_block_index, Some(0.0));
    assert!(event.message_id.as_deref().unwrap().starts_with("msg_"));
    assert!(event.request_id.as_deref().unwrap().starts_with("req_"));
    assert_eq!(
        event.usage,
        Some(ExtractedUsage {
            input: Some(2.0),
            output: Some(1.0),
            cache_read: Some(24241.0),
            cache_write: Some(12275.0),
        })
    );

    // The field set is closed: exactly these are present, every other field is absent.
    let TranscriptEvent {
        kind: _,
        timestamp,
        uuid,
        parent_uuid,
        session_id,
        agent_id,
        is_sidechain,
        request_id,
        api_block_index,
        effort,
        message_id,
        model,
        role,
        usage,
        tool_names,
        tool_use_result,
        task_text,
    } = event;
    for (name, present) in [
        ("timestamp", timestamp.is_some()),
        ("uuid", uuid.is_some()),
        ("parentUuid", parent_uuid.is_some()),
        ("sessionId", session_id.is_some()),
        ("agentId", agent_id.is_some()),
        ("isSidechain", is_sidechain.is_some()),
        ("requestId", request_id.is_some()),
        ("apiBlockIndex", api_block_index.is_some()),
        ("effort", effort.is_some()),
        ("messageId", message_id.is_some()),
        ("model", model.is_some()),
        ("role", role.is_some()),
        ("usage", usage.is_some()),
    ] {
        assert!(present, "{name} should be present");
    }
    assert!(tool_names.is_none() && tool_use_result.is_none() && task_text.is_none());
}

#[test]
fn tool_use_blocks_give_up_their_name_and_nothing_else() {
    let line = &fixture_lines("subagents/agent-a0000000000000006.jsonl")[2];
    let event = extract_transcript_line(line, OFF).unwrap();
    assert_eq!(event.tool_names, Some(vec!["ToolSearch".to_owned()]));
}

#[test]
fn a_parent_tool_result_yields_the_bridge_not_the_body() {
    let bridges: Vec<ExtractedToolUseResult> = fixture_lines("subagents/parent-slice.jsonl")
        .iter()
        .filter_map(|line| extract_transcript_line(line, OFF))
        .filter_map(|event| event.tool_use_result)
        .collect();
    assert_eq!(bridges.len(), 3);
    let launch = |agent: &str, model: &str| ExtractedToolUseResult {
        agent_id: Some(agent.into()),
        resolved_model: Some(model.into()),
        duration_ms: None,
        status: Some("async_launched".into()),
        is_async: Some(true),
    };
    assert_eq!(
        bridges[0],
        launch("a0000000000000005", "claude-haiku-4-5-20251001")
    );
    assert_eq!(bridges[1], launch("a0000000000000006", "claude-opus-5[1m]"));
}

#[test]
fn an_asynchronous_launch_is_not_a_completion_and_the_older_shape_is() {
    // The fixture half; the synthetic shapes are in `transcript_extract::tests`.
    for line in fixture_lines("subagents/parent-slice.jsonl") {
        if let Some(result) = extract_transcript_line(&line, OFF).and_then(|e| e.tool_use_result) {
            assert!(
                !is_completion_result(&result),
                "an async launch must not end an agent"
            );
        }
    }
}

/// Every free-text field a real transcript carries, filled with the sentinel. Tool names
/// are the one string allowed through, so this line keeps a real one.
fn poisoned_line(kind: &str) -> String {
    json!({
        "type": kind,
        "timestamp": "2026-09-07T00:00:00.000Z",
        "uuid": "00000000-0000-4000-8000-000000009001",
        "parentUuid": "00000000-0000-4000-8000-000000009000",
        "sessionId": "00000000-0000-4000-8000-000000000005",
        "agentId": "a0000000000000006",
        "isSidechain": true,
        "requestId": "req_000000000000000000009001",
        "apiBlockIndex": 0,
        "effort": "xhigh",
        "cwd": format!("C:/{SENTINEL}"),
        "gitBranch": SENTINEL,
        "userType": SENTINEL,
        "aiTitle": SENTINEL,
        "lastPrompt": SENTINEL,
        "slug": SENTINEL,
        "hookAdditionalContext": SENTINEL,
        "attachment": { "content": SENTINEL },
        "message": {
            "id": "msg_000000000000000000009001",
            "model": "claude-opus-5",
            "role": kind,
            "stop_reason": SENTINEL,
            "diagnostics": [SENTINEL],
            "content": [
                { "type": "thinking", "thinking": SENTINEL, "signature": SENTINEL },
                { "type": "text", "text": SENTINEL },
                { "type": "tool_use", "name": "Bash", "id": SENTINEL, "input": { "command": SENTINEL, "file_path": SENTINEL } },
                { "type": "tool_result", "content": SENTINEL, "is_error": false },
            ],
            "usage": { "input_tokens": 1, "output_tokens": 2, "cache_creation_input_tokens": 3, "cache_read_input_tokens": 4 },
        },
        "toolUseResult": {
            "agentId": "a0000000000000006",
            "resolvedModel": "claude-opus-5[1m]",
            "durationMs": 1234,
            "prompt": SENTINEL,
            "description": SENTINEL,
            "stdout": SENTINEL,
            "stderr": SENTINEL,
            "content": SENTINEL,
            "filePath": format!("C:/{SENTINEL}"),
            "oldString": SENTINEL,
            "newString": SENTINEL,
            "originalFile": SENTINEL,
            "structuredPatch": [{ "lines": [SENTINEL] }],
            "outputFile": format!("C:/{SENTINEL}"),
        },
    })
    .to_string()
}

#[test]
fn the_sentinel_survives_nowhere_events_token_state_or_tree() {
    let mut stats = TranscriptStats::new();
    let mut events = Vec::new();
    let mut lines = fixture_lines("transcript-slice.jsonl");
    lines.extend(fixture_lines("subagents/agent-a0000000000000006.jsonl"));
    lines.push(poisoned_line("assistant"));
    lines.push(poisoned_line("user"));
    for line in &lines {
        if let Some(event) = extract_transcript_line(line, OFF) {
            stats.add(&event);
            events.push(event);
        }
    }
    assert!(
        events.len() > 40,
        "the fixtures should have produced events to check"
    );
    for event in &events {
        assert!(
            !format!("{event:?}").contains(SENTINEL),
            "an event carried the sentinel"
        );
    }

    // A long `description` is dropped whole, not cut.
    let meta = parse_agent_meta(
        "agent-a0000000000000006.meta.json",
        &json!({
            "agentType": "general-purpose",
            "model": "opus",
            "spawnDepth": 1,
            "toolUseId": "toolu_000000000000000000000006",
            "description": format!("{SENTINEL} ").repeat(20),
        })
        .to_string(),
        None,
    )
    .unwrap();
    assert_eq!(
        meta.description, None,
        "an over-long description is dropped, not truncated"
    );

    let activity = HashMap::from([(
        meta.id.clone(),
        AgentActivity {
            tokens: stats.tokens().map(TokenTotals::to_session_tokens),
            effort: stats.effort().map(str::to_owned),
            current_tool: stats.current_tool().map(str::to_owned),
            tool_calls: Some(stats.tool_calls()),
            ..AgentActivity::default()
        },
    )]);
    let metas = [meta];
    let tree = build_agent_tree(&BuildAgentTreeOptions {
        session_id: "00000000-0000-4000-8000-000000000005",
        metas: &metas,
        activity: &activity,
        bridges: stats.agent_bridges(),
        now: 1_788_800_000_000.0,
        running_window_ms: None,
        quiet_ms: None,
        session_gone: false,
        omit_description: false,
    });

    let whole_state = format!(
        "{events:?} {:?} {:?} {:?} {:?} {:?} {} {} {} {:?} {:?} {:?} {:?}",
        stats.tokens(),
        stats.naive_tokens(),
        stats.model(),
        stats.effort(),
        stats.current_tool(),
        stats.tool_calls(),
        stats.unique_message_count(),
        stats.dedupe_fallbacks(),
        stats.agent_bridges(),
        tree.agents,
        tree.roots,
        metas,
    );
    assert!(
        !whole_state.contains(SENTINEL),
        "the sentinel reached the state"
    );
    // The one string allowed through is still there: the test proves a filter, not an
    // empty object.
    assert!(
        whole_state.contains("\"Bash\""),
        "tool names are read on purpose"
    );
    assert!(
        whole_state.contains("claude-opus-5[1m]"),
        "the resolved model survives"
    );
}

#[test]
fn a_short_description_is_kept_for_the_hover_card() {
    let meta = parse_agent_meta(
        "agent-a0000000000000006.meta.json",
        r#"{"agentType":"general-purpose","spawnDepth":1,"description":"task placeholder"}"#,
        None,
    );
    assert_eq!(
        meta.and_then(|m| m.description).as_deref(),
        Some("task placeholder")
    );
}

/* ---- transcript-stats.test.ts ------------------------------------------ */

#[test]
fn the_shipped_slice_11_assistant_lines_5_messages_4799_naive_against_1929_real() {
    let stats = stats_for("transcript-slice.jsonl");
    assert_eq!(stats.assistant_line_count(), 11);
    assert_eq!(stats.unique_message_count(), 5);
    assert_eq!(stats.dedupe_fallbacks(), 0);
    assert_eq!(
        stats.naive_tokens(),
        Some(totals(262.0, 4799.0, 601_297.0, 132_637.0))
    );
    assert_eq!(
        stats.tokens(),
        Some(totals(130.0, 1929.0, 288_511.0, 46129.0))
    );
    let ratio = stats.naive_tokens().unwrap().output / stats.tokens().unwrap().output;
    assert_eq!(
        format!("{ratio:.2}"),
        "2.49",
        "the inflation factor of the slice"
    );
}

#[test]
fn the_parent_slice_inflates_2_38x_and_the_subagent_slice_1_04x() {
    let parent = stats_for("subagents/parent-slice.jsonl");
    assert_eq!(parent.assistant_line_count(), 22);
    assert_eq!(parent.unique_message_count(), 10);
    assert_eq!(
        parent.tokens(),
        Some(totals(663.0, 17371.0, 1_100_486.0, 21031.0))
    );
    assert_eq!(
        parent.naive_tokens(),
        Some(totals(1429.0, 41411.0, 2_438_295.0, 47253.0))
    );

    let agent = stats_for("subagents/agent-a0000000000000006.jsonl");
    assert_eq!(agent.assistant_line_count(), 16);
    assert_eq!(agent.unique_message_count(), 6);
    assert_eq!(
        agent.tokens(),
        Some(totals(12.0, 1100.0, 224_527.0, 21591.0))
    );
    assert_eq!(
        agent.naive_tokens(),
        Some(totals(32.0, 1140.0, 606_580.0, 48088.0))
    );
}

#[test]
fn a_session_and_its_subagents_add_up_without_double_counting() {
    let parent = stats_for("subagents/parent-slice.jsonl");
    let agent = stats_for("subagents/agent-a0000000000000006.jsonl");
    assert_eq!(
        add_totals(&[parent.tokens(), agent.tokens()]),
        Some(totals(675.0, 18471.0, 1_325_013.0, 42622.0))
    );
    assert_eq!(
        add_totals(&[None, None]),
        None,
        "nothing seen shows nothing, not zero"
    );
}

#[test]
fn every_copy_of_a_key_carries_identical_usage_so_last_wins_is_safe() {
    let mut by_key: HashMap<String, ExtractedUsage> = HashMap::new();
    for line in fixture_lines("transcript-slice.jsonl") {
        let Some(event) = extract_transcript_line(&line, OFF) else {
            continue;
        };
        if event.kind != ReadLineType::Assistant {
            continue;
        }
        let Some(usage) = event.usage else { continue };
        let key = format!(
            "{} {}",
            event.message_id.as_deref().unwrap_or(""),
            event.request_id.as_deref().unwrap_or("")
        );
        match by_key.get(&key) {
            None => {
                by_key.insert(key, usage);
            }
            Some(seen) => assert_eq!(&usage, seen, "copies of one key disagree"),
        }
    }
    assert_eq!(by_key.len(), 5);
}

#[test]
fn model_effort_and_current_tool_are_the_last_ones_seen() {
    let stats = stats_for("subagents/parent-slice.jsonl");
    assert_eq!(stats.model(), Some("claude-fable-5-1"));
    assert_eq!(stats.effort(), Some("xhigh"));
    assert_eq!(stats.current_tool(), Some("Agent"));
    assert_eq!(stats.tool_calls(), 10);
    assert_eq!(stats.started_at(), date::parse("2026-09-03T22:21:22.453Z"));
    assert_eq!(
        stats.last_event_at(),
        date::parse("2026-09-03T23:12:22.298Z")
    );
    assert!(stats.started_at().is_some());
}

#[test]
fn reset_throws_the_whole_file_away_which_is_what_a_truncation_means() {
    let mut stats = stats_for("transcript-slice.jsonl");
    assert!(stats.tokens().is_some());
    stats.reset();
    assert_eq!(stats.tokens(), None);
    assert_eq!(stats.naive_tokens(), None);
    assert_eq!(stats.unique_message_count(), 0);
    assert_eq!(stats.current_tool(), None);
    assert_eq!(stats.model(), None);
}

#[test]
fn bridges_are_collected_from_user_lines_keyed_by_agent_id() {
    let stats = stats_for("subagents/parent-slice.jsonl");
    assert_eq!(stats.agent_bridges().len(), 3);
    let launch = |model: &str| AgentBridge {
        model_id: Some(model.into()),
        duration_ms: None,
        completed: false,
        status: Some("async_launched".into()),
    };
    assert_eq!(
        stats.agent_bridges()["a0000000000000005"],
        launch("claude-haiku-4-5-20251001")
    );
    assert_eq!(
        stats.agent_bridges()["a0000000000000006"],
        launch("claude-opus-5[1m]")
    );
}

#[test]
fn cache_reads_are_counted_once_per_request_not_once_per_line() {
    for name in ["transcript-slice.jsonl", "subagents/parent-slice.jsonl"] {
        let mut per_request: HashMap<String, f64> = HashMap::new();
        let mut lines = 0;
        for raw in fixture_lines(name) {
            let parsed: Value = serde_json::from_str(&raw).unwrap();
            if parsed["type"] != "assistant" {
                continue;
            }
            let (Some(id), Some(usage)) = (
                parsed["message"]["id"].as_str(),
                parsed["message"].get("usage"),
            ) else {
                continue;
            };
            lines += 1;
            per_request.insert(
                format!("{id} {}", parsed["requestId"].as_str().unwrap_or("")),
                usage["cache_read_input_tokens"].as_f64().unwrap_or(0.0),
            );
        }
        let stats = stats_for(name);
        let summed: f64 = per_request.values().sum();
        assert_eq!(
            per_request.len() as u64,
            stats.unique_message_count(),
            "{name}: requests"
        );
        assert_eq!(
            stats.tokens().unwrap().cache_read,
            summed,
            "{name}: one cache read per request"
        );
        assert!(
            lines > per_request.len(),
            "{name}: the fixture must repeat lines"
        );
        assert!(stats.naive_tokens().unwrap().cache_read > summed);
    }
}
