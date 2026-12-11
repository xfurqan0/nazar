//! Lane A's half of the oracle: session files, the agents output, the extractor, the stats,
//! the agent tree, a whole session tree and the history scanner, each answered in the shape
//! `scripts/core-differential-lane-a.mjs` builds from the TypeScript.
//!
//! Two shapes come back. A plain JSON value (`session-file`, `agents-output`,
//! `extract-line`, `stats`), which the script compares with keys sorted; and
//! `{"wire": <text>, "meta": <value>}` (`agent-tree`, `session-tree`, `history-open`), where the
//! text is the exact JSON `wire` produces for the canvas and is compared byte for byte.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;

use nazar_core::agent_done::LastLineType;
use nazar_core::agent_tree::{AgentActivity, BuildAgentTreeOptions, build_agent_tree};
use nazar_core::claude_agents::parse_agents_output;
use nazar_core::history::{HistoryListOptions, HistoryScanner, HistoryScannerOptions};
use nazar_core::model::{Agent, AgentNode, SessionStatus, SessionTokens};
use nazar_core::poll::ManualClock;
use nazar_core::session_file::parse_session_file;
use nazar_core::session_tree::{SessionTreeOptions, SessionTreeWatcher};
use nazar_core::subagent_meta::AgentMeta;
use nazar_core::task_text::ExtractOptions;
use nazar_core::transcript_extract::{TranscriptEvent, extract_transcript_line};
use nazar_core::transcript_stats::{AgentBridge, TokenTotals, TranscriptStats};
use nazar_core::wire;
use serde_json::{Map, Value, json};

/// The ops this file answers.
pub const OPS: [&str; 7] = [
    "session-file",
    "agents-output",
    "extract-line",
    "stats",
    "agent-tree",
    "session-tree",
    "history-open",
];

fn text<'a>(case: &'a Value, key: &str) -> &'a str {
    case.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn flag(case: &Value, key: &str) -> bool {
    case.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn number(case: &Value, key: &str) -> Option<f64> {
    case.get(key).and_then(Value::as_f64)
}

/// A number as `JSON.stringify` would leave it once parsed back: non-finite is `null`.
fn num(value: f64) -> Value {
    serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
}

/// An object from the present fields only, as the TypeScript's objects were built.
struct Obj(Map<String, Value>);

impl Obj {
    fn new() -> Self {
        Obj(Map::new())
    }
    fn put(mut self, key: &str, value: Value) -> Self {
        self.0.insert(key.to_owned(), value);
        self
    }
    fn str(self, key: &str, value: Option<&str>) -> Self {
        match value {
            Some(value) => self.put(key, value.into()),
            None => self,
        }
    }
    fn num(self, key: &str, value: Option<f64>) -> Self {
        match value {
            Some(value) => self.put(key, num(value)),
            None => self,
        }
    }
    fn some(self, key: &str, value: Option<Value>) -> Self {
        match value {
            Some(value) => self.put(key, value),
            None => self,
        }
    }
    fn bool(self, key: &str, value: Option<bool>) -> Self {
        match value {
            Some(value) => self.put(key, value.into()),
            None => self,
        }
    }
    fn done(self) -> Value {
        Value::Object(self.0)
    }
}

fn status(status: SessionStatus) -> &'static str {
    match status {
        SessionStatus::Busy => "busy",
        SessionStatus::Idle => "idle",
        SessionStatus::Waiting => "waiting",
        SessionStatus::Unknown => "unknown",
    }
}

fn line_type(kind: LastLineType) -> &'static str {
    match kind {
        LastLineType::Assistant => "assistant",
        LastLineType::User => "user",
    }
}

fn totals(tokens: Option<TokenTotals>) -> Value {
    tokens.map_or(Value::Null, |t| {
        json!({ "in": num(t.input), "out": num(t.output), "cacheRead": num(t.cache_read), "cacheWrite": num(t.cache_write) })
    })
}

fn options(case: &Value) -> wire::WireOptions {
    wire::WireOptions {
        task: flag(case, "task"),
        redact: nazar_core::redact::RedactOptions {
            home: Some(text(case, "home").to_owned()),
            ..nazar_core::redact::RedactOptions::default()
        },
    }
}

/// `{"agents": [...], "roots": [...], "toolUseIds": [...]}` as one exact text, the wire
/// form of a tree plus the one field the wire drops.
fn tree_wire(agents: &[Agent], roots: &[AgentNode], options: &wire::WireOptions) -> String {
    let agents_text: Vec<String> = agents
        .iter()
        .map(|agent| wire::to_json(&wire::to_wire_agent(agent, options)))
        .collect();
    let roots_text: Vec<String> = roots
        .iter()
        .map(|node| wire::to_json(&wire::to_wire_node(node, options)))
        .collect();
    let tool_use_ids: Vec<Value> = agents
        .iter()
        .map(|agent| agent.tool_use_id.clone().map_or(Value::Null, Value::from))
        .collect();
    format!(
        "{{\"agents\":[{}],\"roots\":[{}],\"toolUseIds\":{}}}",
        agents_text.join(","),
        roots_text.join(","),
        Value::Array(tool_use_ids)
    )
}

fn session_file(case: &Value) -> Value {
    let Some(entry) = parse_session_file(text(case, "name"), text(case, "raw")) else {
        return Value::Null;
    };
    Obj::new()
        .put("pid", entry.pid.into())
        .put("identity", entry.identity.into())
        .str("sessionId", entry.session_id.as_deref())
        .str("cwd", entry.cwd.as_deref())
        .num("startedAt", entry.started_at)
        .str("kind", entry.kind.as_deref())
        .str("name", entry.name.as_deref())
        .put("status", status(entry.status).into())
        .num("updatedAt", entry.updated_at)
        .num("statusUpdatedAt", entry.status_updated_at)
        .str("version", entry.version.as_deref())
        .done()
}

fn agents_output(case: &Value) -> Value {
    let parsed = parse_agents_output(text(case, "raw"));
    let entries: Vec<Value> = parsed
        .entries
        .iter()
        .map(|entry| {
            Obj::new()
                .put("pid", entry.pid.into())
                .str("cwd", entry.cwd.as_deref())
                .str("kind", entry.kind.as_deref())
                .str("name", entry.name.as_deref())
                .put("status", status(entry.status).into())
                .str("waitingFor", entry.waiting_for.as_deref())
                .str("sessionId", entry.session_id.as_deref())
                .num("startedAt", entry.started_at)
                .done()
        })
        .collect();
    json!({ "entries": entries, "error": parsed.error })
}

fn event_value(event: &TranscriptEvent) -> Value {
    let usage = event.usage.map(|usage| {
        Obj::new()
            .num("in", usage.input)
            .num("out", usage.output)
            .num("cacheRead", usage.cache_read)
            .num("cacheWrite", usage.cache_write)
            .done()
    });
    let result = event.tool_use_result.as_ref().map(|result| {
        Obj::new()
            .str("agentId", result.agent_id.as_deref())
            .str("resolvedModel", result.resolved_model.as_deref())
            .num("durationMs", result.duration_ms)
            .str("status", result.status.as_deref())
            .bool("async", result.is_async)
            .done()
    });
    let mut out = Obj::new()
        .put("type", line_type(event.kind).into())
        .str("timestamp", event.timestamp.as_deref())
        .str("uuid", event.uuid.as_deref())
        .str("parentUuid", event.parent_uuid.as_deref())
        .str("sessionId", event.session_id.as_deref())
        .str("agentId", event.agent_id.as_deref())
        .bool("isSidechain", event.is_sidechain)
        .str("requestId", event.request_id.as_deref())
        .num("apiBlockIndex", event.api_block_index)
        .str("effort", event.effort.as_deref())
        .str("messageId", event.message_id.as_deref())
        .str("model", event.model.as_deref())
        .str("role", event.role.as_deref());
    if let Some(usage) = usage {
        out = out.put("usage", usage);
    }
    if let Some(names) = &event.tool_names {
        out = out.put("toolNames", names.clone().into());
    }
    if let Some(result) = result {
        out = out.put("toolUseResult", result);
    }
    out.str("taskText", event.task_text.as_deref()).done()
}

fn extract_line(case: &Value) -> Value {
    let options = ExtractOptions {
        task_text: flag(case, "taskText"),
    };
    extract_transcript_line(text(case, "raw"), options).map_or(Value::Null, |e| event_value(&e))
}

fn bridge_value(bridge: &AgentBridge) -> Value {
    Obj::new()
        .str("modelId", bridge.model_id.as_deref())
        .num("durationMs", bridge.duration_ms)
        .put("completed", bridge.completed.into())
        .str("status", bridge.status.as_deref())
        .done()
}

fn stats(case: &Value) -> Value {
    let options = ExtractOptions {
        task_text: flag(case, "taskText"),
    };
    let mut stats = TranscriptStats::new();
    for line in case
        .get("lines")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(event) = line
            .as_str()
            .and_then(|raw| extract_transcript_line(raw, options))
        {
            stats.add(&event);
        }
    }
    let bridges: BTreeMap<&String, Value> = stats
        .agent_bridges()
        .iter()
        .map(|(id, bridge)| (id, bridge_value(bridge)))
        .collect();
    json!({
        "lineCount": stats.line_count(),
        "assistantLineCount": stats.assistant_line_count(),
        "uniqueMessageCount": stats.unique_message_count(),
        "dedupeFallbacks": stats.dedupe_fallbacks(),
        "tokens": totals(stats.tokens()),
        "naiveTokens": totals(stats.naive_tokens()),
        "model": stats.model(),
        "effort": stats.effort(),
        "currentTool": stats.current_tool(),
        "toolCalls": stats.tool_calls(),
        "lastLineType": stats.last_line_type().map(line_type),
        "pendingToolUse": stats.pending_tool_use(),
        "startedAt": stats.started_at().map(num),
        "lastEventAt": stats.last_event_at().map(num),
        "firstTask": stats.first_task(),
        "lastTask": stats.last_task(),
        "bridges": bridges,
    })
}

fn opt_string(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// The case's metas, activity and bridges are hand-built model values in the TypeScript's
/// own shape, so they are read here field by field: the same values reach both builders.
fn agent_tree(case: &Value) -> Result<Value, String> {
    let metas: Vec<AgentMeta> = case
        .get("metas")
        .and_then(Value::as_array)
        .ok_or("no metas")?
        .iter()
        .map(|meta| AgentMeta {
            id: opt_string(meta, "id").unwrap_or_default(),
            agent_type: opt_string(meta, "agentType"),
            model: opt_string(meta, "model"),
            parent_agent_id: opt_string(meta, "parentAgentId"),
            spawn_depth: meta.get("spawnDepth").and_then(Value::as_f64),
            tool_use_id: opt_string(meta, "toolUseId"),
            description: opt_string(meta, "description"),
            workflow_run_id: opt_string(meta, "workflowRunId"),
        })
        .collect();
    let mut activity: HashMap<String, AgentActivity> = HashMap::new();
    for (id, one) in case
        .get("activity")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let tokens = one.get("tokens").map(|t| SessionTokens {
            input: t.get("in").and_then(Value::as_f64),
            output: t.get("out").and_then(Value::as_f64),
            cache_read: t.get("cacheRead").and_then(Value::as_f64),
            cache_write: t.get("cacheWrite").and_then(Value::as_f64),
        });
        activity.insert(
            id.clone(),
            AgentActivity {
                tokens,
                effort: opt_string(one, "effort"),
                model: opt_string(one, "model"),
                current_tool: opt_string(one, "currentTool"),
                tool_calls: one.get("toolCalls").and_then(Value::as_u64),
                started_at: number(one, "startedAt"),
                last_event_at: number(one, "lastEventAt"),
                last_write_at: number(one, "lastWriteAt"),
                last_line_type: match one.get("lastLineType").and_then(Value::as_str) {
                    Some("assistant") => Some(LastLineType::Assistant),
                    Some("user") => Some(LastLineType::User),
                    _ => None,
                },
                pending_tool_use: one.get("pendingToolUse").and_then(Value::as_bool),
                task: opt_string(one, "task"),
            },
        );
    }
    let mut bridges: HashMap<String, AgentBridge> = HashMap::new();
    for (id, bridge) in case
        .get("bridges")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        bridges.insert(
            id.clone(),
            AgentBridge {
                model_id: opt_string(bridge, "modelId"),
                duration_ms: number(bridge, "durationMs"),
                completed: flag(bridge, "completed"),
                status: opt_string(bridge, "status"),
            },
        );
    }
    let tree = build_agent_tree(&BuildAgentTreeOptions {
        session_id: text(case, "sessionId"),
        metas: &metas,
        activity: &activity,
        bridges: &bridges,
        now: number(case, "now").unwrap_or(0.0),
        running_window_ms: number(case, "runningWindowMs"),
        quiet_ms: number(case, "quietMs"),
        session_gone: flag(case, "sessionGone"),
        omit_description: flag(case, "omitDescription"),
    });
    Ok(json!({
        "wire": tree_wire(&tree.agents, &tree.roots, &options(case)),
        "meta": { "orphans": tree.orphans },
    }))
}

fn relative(base: &Path, dir: &Path) -> String {
    dir.strip_prefix(base)
        .unwrap_or(dir)
        .to_string_lossy()
        .replace('\\', "/")
}

fn session_tree(case: &Value) -> Value {
    let dir = Path::new(text(case, "dir"));
    let mut watcher = SessionTreeWatcher::new(SessionTreeOptions {
        watch: false,
        task_text: flag(case, "taskText"),
        running_window_ms: number(case, "runningWindowMs"),
        quiet_ms: number(case, "quietMs"),
        ..SessionTreeOptions::new(text(case, "sessionId"), dir)
    });
    let now = number(case, "now").unwrap_or(0.0);
    watcher.refresh(now);
    if flag(case, "gone") {
        watcher.set_session_gone(true, now);
    }
    let s = watcher.snapshot();
    let runs: Vec<Value> = s
        .workflow_runs
        .iter()
        .map(|run| json!({ "runId": run.run_id, "agentIds": run.agent_ids, "dir": relative(dir, &run.dir) }))
        .collect();
    let meta = Obj::new()
        .put("sessionId", s.session_id.clone().into())
        .some("tokens", s.tokens.map(|t| totals(Some(t))))
        .some("treeTokens", s.tree_tokens.map(|t| totals(Some(t))))
        .str("model", s.model.as_deref())
        .str("effort", s.effort.as_deref())
        .str("currentTool", s.current_tool.as_deref())
        .str("task", s.task.as_deref())
        .num("toolCalls", s.tool_calls.map(|n| n as f64))
        .num("startedAt", s.started_at)
        .num("lastWriteAt", s.last_write_at)
        .num("writeAgeMs", s.write_age_ms)
        .put("orphans", s.orphans.clone().into())
        .put("workflowRuns", runs.into())
        .put("dedupeFallbacks", s.dedupe_fallbacks.into())
        .put("warnings", s.warnings.into())
        .put("bytesRead", s.bytes_read.into())
        .put("filesTailed", s.files_tailed.into())
        .done();
    json!({ "wire": tree_wire(&s.agents, &s.roots, &options(case)), "meta": meta })
}

fn history(case: &Value) -> Value {
    let clock = Arc::new(ManualClock::new(number(case, "now").unwrap_or(0.0)));
    let mut scanner = HistoryScanner::new(HistoryScannerOptions {
        index_ttl_ms: 0.0,
        task_text: flag(case, "taskText"),
        concurrency: case.get("concurrency").and_then(Value::as_u64).unwrap_or(4) as usize,
        ..HistoryScannerOptions::new(text(case, "dir"), text(case, "scanHome"), clock)
    });
    let options = options(case);
    let list = |key: &str| -> HistoryListOptions {
        let spec = case.get(key).cloned().unwrap_or(Value::Null);
        HistoryListOptions {
            limit: spec.get("limit").and_then(Value::as_u64),
            offset: spec.get("offset").and_then(Value::as_u64),
            project: spec
                .get("project")
                .and_then(Value::as_str)
                .map(str::to_owned),
        }
    };
    let first = scanner.list(&list("list"));
    let opened: Vec<String> = case
        .get("open")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|id| match scanner.open(id.as_str().unwrap_or_default()) {
            Some(history) => wire::to_json(&wire::to_wire_history(&history, &options)),
            None => "null".to_owned(),
        })
        .collect();
    let second = scanner.list(&list("list"));
    let ids = scanner.ids();
    let stats = scanner.stats();
    json!({
        "wire": format!(
            "{{\"first\":{},\"opened\":[{}],\"second\":{},\"ids\":{}}}",
            wire::to_json(&wire::to_wire_history_page(&first, &options)),
            opened.join(","),
            wire::to_json(&wire::to_wire_history_page(&second, &options)),
            wire::to_json(&wire::to_wire_history_ids(&ids)),
        ),
        "meta": {
            "walks": stats.walks, "stats": stats.stats, "fileReads": stats.file_reads,
            "parses": stats.parses, "cacheHits": stats.cache_hits, "cacheMisses": stats.cache_misses,
            "cacheSize": stats.cache_size, "evictions": stats.evictions,
        },
    })
}

/// Answer one lane-A case.
pub fn run(op: &str, case: &Value) -> Result<Value, String> {
    Ok(match op {
        "session-file" => session_file(case),
        "agents-output" => agents_output(case),
        "extract-line" => extract_line(case),
        "stats" => stats(case),
        "agent-tree" => agent_tree(case)?,
        "session-tree" => session_tree(case),
        "history-open" => history(case),
        other => return Err(format!("unknown lane-A op {other}")),
    })
}
