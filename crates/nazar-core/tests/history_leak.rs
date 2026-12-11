//! `packages/core/test/history-leak.test.ts` in full: the metadata-only gate for the history
//! builder, test for test under the same names.
//!
//! The first test runs the whole history path over **this machine's real transcript store**,
//! read-only, and asks whether anything a person typed came out the far end. Four probes, in
//! order of strength:
//!
//! 1. **Structural.** Every string in the result is walked, and its key must be on a closed
//!    list ([`ALLOWED_STRING_KEYS`]).
//! 2. **Length.** No string over 200 UTF-16 units.
//! 3. **Vocabulary.** Words sampled at test time from each file's `text` and `thinking`
//!    blocks must not turn up in a string value unless the session's own structural sources
//!    (tool names, model ids, meta files, slug, ids) explain them. The words live in this
//!    test's memory for the length of one session and are written nowhere; a failure names
//!    the hashed file and the key path, never the word.
//! 4. **Identity.** No home path, no account name, no home slug, nothing e-mail shaped, no
//!    absolute path.
//!
//! It skips (with a line on stderr, counts only) on a machine with no store. The other seven
//! tests are synthetic and prove the probes bite.
//!
//! The TypeScript walked the in-memory `History` object. The Rust model types carry no
//! serialiser, so [`history_value`] rebuilds the object under the TypeScript's own key
//! names, destructuring every struct exhaustively: a field added to `History`, `Agent` or
//! `AgentNode` fails to compile here until somebody decides how the walk sees it.

mod support;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use nazar_core::agent_tree::{BuildAgentTreeOptions, build_agent_tree};
use nazar_core::files::{self, EntryKind, Listing, Stat};
use nazar_core::history::{HistoryListOptions, HistoryScanner, HistoryScannerOptions};
use nazar_core::model::{
    Agent, AgentNode, History, HistoryListPage, HistorySummary, SessionTokens,
};
use nazar_core::paths::{PathEnv, projects_dir_path, session_transcript_paths};
use nazar_core::poll::SystemClock;
use nazar_core::project_slug::{Platform, project_slug_for};
use nazar_core::subagent_meta::{AgentMeta, read_subagents_dir};
use regex::Regex;
use serde_json::{Value, json};
use support::TempDir;

const SAMPLE_SESSIONS: usize = 10;
const WORDS_PER_FILE: usize = 200;
const SAMPLE_BYTES_PER_FILE: u64 = 4 * 1024 * 1024;
const PROSE_CHAR_FLOOR: usize = 200;
const MIN_TOTAL_WORDS: usize = 100;
const CANDIDATE_LIMIT: usize = SAMPLE_SESSIONS * 10;
const MIN_WORD_LENGTH: usize = 4;
const MIN_LEAKED_WORDS: usize = 2;
const MAX_STRING: usize = 200;

/// Every key in a `History` whose value may be a string. `description` is not on it.
const ALLOWED_STRING_KEYS: [&str; 15] = [
    // History
    "sessionId",
    "project",
    "cwd",
    "model",
    "effort",
    // Agent
    "id",
    "parentAgentId",
    "agentType",
    "modelId",
    "workflowRunId",
    "state",
    "doneSignal",
    "currentTool",
    "toolUseId",
    // orphans[] is an array of agent ids
    "orphans",
];

const SCHEMA_ENUM_TOKENS: [&str; 14] = [
    "running", "done", "unknown", "parent", "result", "session", "gone", "quiet", "turn", "none",
    "low", "medium", "high", "xhigh",
];

fn allowed(key: &str) -> bool {
    ALLOWED_STRING_KEYS.contains(&key)
}

fn hash_name(value: &Path) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    format!("{:012x}", hasher.finish() & 0xffff_ffff_ffff)
}

/* ---- The object, as the TypeScript held it ------------------------------ */

fn opt<T: Into<Value>>(value: Option<T>) -> Value {
    value.map_or(Value::Null, Into::into)
}

fn tokens_value(tokens: &Option<SessionTokens>) -> Value {
    match tokens {
        None => Value::Null,
        Some(SessionTokens {
            input,
            output,
            cache_read,
            cache_write,
        }) => {
            json!({ "in": *input, "out": *output, "cacheRead": *cache_read, "cacheWrite": *cache_write })
        }
    }
}

fn agent_value(agent: &Agent) -> Value {
    let Agent {
        id,
        session_id,
        parent_agent_id,
        spawn_depth,
        agent_type,
        model,
        model_id,
        description,
        task,
        tool_use_id,
        workflow_run_id,
        orphan,
        started_at,
        ended_at,
        duration_ms,
        tool_calls,
        effort,
        tokens,
        current_tool,
        last_write_at,
        write_age_ms,
        state,
        done_signal,
    } = agent;
    let mut out = serde_json::Map::new();
    let mut put = |key: &str, value: Value| {
        if !value.is_null() {
            out.insert(key.to_owned(), value);
        }
    };
    put("id", id.clone().into());
    put("sessionId", session_id.clone().into());
    put("parentAgentId", opt(parent_agent_id.clone()));
    put("spawnDepth", (*spawn_depth).into());
    put("agentType", agent_type.clone().into());
    put("model", opt(model.clone()));
    put("modelId", opt(model_id.clone()));
    put("description", opt(description.clone()));
    put("task", opt(task.clone()));
    put("toolUseId", opt(tool_use_id.clone()));
    put("workflowRunId", opt(workflow_run_id.clone()));
    put("orphan", opt(*orphan));
    put("startedAt", opt(*started_at));
    put("endedAt", opt(*ended_at));
    put("durationMs", opt(*duration_ms));
    put("toolCalls", opt(*tool_calls));
    put("effort", opt(effort.clone()));
    put("tokens", tokens_value(tokens));
    put("currentTool", opt(current_tool.clone()));
    put("lastWriteAt", opt(*last_write_at));
    put("writeAgeMs", opt(*write_age_ms));
    put("state", format!("{state:?}").to_lowercase().into());
    put(
        "doneSignal",
        opt(
            done_signal.map(|signal| match format!("{signal:?}").as_str() {
                "ParentResult" => "parent-result",
                "SessionGone" => "session-gone",
                _ => "quiet-turn",
            }),
        ),
    );
    Value::Object(out)
}

fn node_value(node: &AgentNode) -> Value {
    let AgentNode { agent, children } = node;
    json!({ "agent": agent_value(agent), "children": children.iter().map(node_value).collect::<Vec<_>>() })
}

fn history_value(history: &History) -> Value {
    let History {
        session_id,
        project,
        cwd,
        first_write_at,
        last_write_at,
        duration_ms,
        model,
        effort,
        task,
        tokens,
        tree_tokens,
        tool_calls,
        agent_count,
        agents,
        roots,
        orphans,
        dedupe_fallbacks,
        bytes_read,
    } = history;
    let mut out = serde_json::Map::new();
    let mut put = |key: &str, value: Value| {
        if !value.is_null() {
            out.insert(key.to_owned(), value);
        }
    };
    put("sessionId", session_id.clone().into());
    put("project", project.clone().into());
    put("cwd", opt(cwd.clone()));
    put("firstWriteAt", opt(*first_write_at));
    put("lastWriteAt", opt(*last_write_at));
    put("durationMs", opt(*duration_ms));
    put("model", opt(model.clone()));
    put("effort", opt(effort.clone()));
    put("task", opt(task.clone()));
    put("tokens", tokens_value(tokens));
    put("treeTokens", tokens_value(tree_tokens));
    put("toolCalls", opt(*tool_calls));
    put("agentCount", (*agent_count).into());
    put(
        "agents",
        agents.iter().map(agent_value).collect::<Vec<_>>().into(),
    );
    put(
        "roots",
        roots.iter().map(node_value).collect::<Vec<_>>().into(),
    );
    put("orphans", orphans.clone().into());
    put("dedupeFallbacks", (*dedupe_fallbacks).into());
    put("bytesRead", (*bytes_read).into());
    Value::Object(out)
}

fn summary_value(summary: &HistorySummary) -> Value {
    let HistorySummary {
        session_id,
        project,
        transcript_bytes,
        last_write_at,
        agent_count,
        hydrated,
        first_write_at,
        duration_ms,
        model,
        tokens,
        tree_tokens,
    } = summary;
    json!({
        "sessionId": session_id, "project": project, "transcriptBytes": transcript_bytes,
        "lastWriteAt": last_write_at, "agentCount": agent_count, "hydrated": hydrated,
        "firstWriteAt": first_write_at, "durationMs": duration_ms, "model": model,
        "tokens": tokens_value(tokens), "treeTokens": tokens_value(tree_tokens),
    })
}

fn page_value(page: &HistoryListPage) -> Value {
    let HistoryListPage {
        generated_at,
        total,
        offset,
        sessions,
        projects,
        next_offset,
        list_ms,
        warnings,
    } = page;
    json!({
        "generatedAt": generated_at, "total": total, "offset": offset,
        "sessions": sessions.iter().map(summary_value).collect::<Vec<_>>(),
        "projects": projects, "nextOffset": next_offset, "listMs": list_ms, "warnings": warnings,
    })
}

/* ---- The probes ---------------------------------------------------------- */

fn tokens_of(value: &str) -> Vec<String> {
    value
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|token| !token.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Every string in a structure, with its key and the path that reaches it.
fn walk_strings(value: &Value, key_path: &str, visit: &mut dyn FnMut(&str, &str, &str)) {
    match value {
        Value::String(text) => {
            let last = &key_path[key_path.rfind('.').map_or(0, |at| at + 1)..];
            let key = Regex::new(r"\[\d+\]$").unwrap().replace(last, "");
            visit(&key, text, key_path);
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                walk_strings(item, &format!("{key_path}[{index}]"), visit);
            }
        }
        Value::Object(map) => {
            for (child_key, child) in map {
                walk_strings(child, &format!("{key_path}.{child_key}"), visit);
            }
        }
        _ => {}
    }
}

#[derive(Default)]
struct SampleSink {
    words: Vec<String>,
    seen: HashSet<String>,
    tool_names: BTreeSet<String>,
    model_ids: BTreeSet<String>,
    prose_chars: usize,
    files: usize,
}

impl SampleSink {
    fn add_word(&mut self, word: &str) {
        if self.seen.insert(word.to_owned()) {
            self.words.push(word.to_owned());
        }
    }
}

fn prose_of(block: &Value) -> Option<&str> {
    match block {
        Value::String(text) => Some(text),
        Value::Object(map) => map
            .get("text")
            .and_then(Value::as_str)
            .or_else(|| map.get("thinking").and_then(Value::as_str)),
        _ => None,
    }
}

/// Words from `text` and `thinking` blocks of `user` and `assistant` lines only; tool names
/// and model ids from every line.
fn sample_line(line: &str, into: &mut SampleSink, limit: usize) {
    let Ok(record) = serde_json::from_str::<Value>(line) else {
        return;
    };
    if let Some(model) = record.pointer("/message/model").and_then(Value::as_str) {
        into.model_ids.insert(model.to_owned());
    }
    if let Some(resolved) = record
        .pointer("/toolUseResult/resolvedModel")
        .and_then(Value::as_str)
    {
        into.model_ids.insert(resolved.to_owned());
    }
    let content = record.pointer("/message/content");
    let blocks: Vec<&Value> = match content {
        Some(Value::Array(items)) => items.iter().collect(),
        Some(text @ Value::String(_)) => vec![text],
        _ => Vec::new(),
    };
    let kind = record.get("type").and_then(Value::as_str);
    let carries_prose = kind == Some("user") || kind == Some("assistant");
    for block in blocks {
        if let Value::Object(map) = block {
            if map.get("type").and_then(Value::as_str) == Some("tool_use") {
                if let Some(name) = map.get("name").and_then(Value::as_str) {
                    into.tool_names.insert(name.to_owned());
                }
            }
        }
        if !carries_prose {
            continue;
        }
        let Some(text) = prose_of(block) else {
            continue;
        };
        into.prose_chars += text.encode_utf16().count();
        if into.words.len() >= limit {
            continue;
        }
        for word in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
            if word.len() < MIN_WORD_LENGTH {
                continue;
            }
            into.add_word(word);
            if into.words.len() >= limit {
                break;
            }
        }
    }
}

/// One byte range, `start..=end`, a line at a time. A range that does not begin at byte 0
/// begins inside a record, so its first fragment is dropped.
fn sample_range(file: &Path, into: &mut SampleSink, limit: usize, start: u64, end: u64) {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut handle) = std::fs::File::open(file) else {
        return;
    };
    if handle.seek(SeekFrom::Start(start)).is_err() {
        return;
    }
    let mut bytes = Vec::new();
    if handle
        .take(end - start + 1)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return;
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut lines = Regex::new(r"\r\n|\n|\r")
        .unwrap()
        .split(&text)
        .collect::<Vec<_>>();
    // readline emits no line for the empty string after a final newline.
    if lines.last() == Some(&"") {
        lines.pop();
    }
    for (index, line) in lines.into_iter().enumerate() {
        if index == 0 && start > 0 {
            continue;
        }
        sample_line(line, into, limit);
    }
}

fn sample_file(file: &Path, into: &mut SampleSink, limit: usize, budget: u64) {
    let Stat::Found(info) = files::stat(file) else {
        return;
    };
    if info.size == 0 {
        return;
    }
    into.files += 1;
    if info.size <= budget {
        sample_range(file, into, limit, 0, info.size - 1);
        return;
    }
    let half = budget / 2;
    sample_range(file, into, limit, 0, half - 1);
    sample_range(file, into, limit, info.size - half, info.size - 1);
}

fn sample_transcripts(files: &[PathBuf], limit: usize, budget: u64) -> SampleSink {
    let mut into = SampleSink::default();
    for (index, file) in files.iter().enumerate() {
        if index > 0 && into.words.len() >= limit {
            break;
        }
        sample_file(file, &mut into, limit, budget);
    }
    into
}

fn sample_prose(file: &Path, limit: usize, budget: u64) -> SampleSink {
    sample_transcripts(&[file.to_path_buf()], limit, budget)
}

struct Structural<'a> {
    slug: &'a str,
    project: &'a str,
    session_id: &'a str,
    tool_names: Vec<String>,
    model_ids: Vec<String>,
    metas: &'a [AgentMeta],
}

/// Everything one session may legitimately say, from its **sources**, never its output.
fn structural_vocabulary(input: &Structural<'_>) -> HashSet<String> {
    let mut vocabulary: HashSet<String> =
        SCHEMA_ENUM_TOKENS.iter().map(|t| (*t).to_owned()).collect();
    let mut add = |value: Option<&str>| {
        if let Some(value) = value {
            vocabulary.extend(tokens_of(value));
        }
    };
    add(Some(input.slug));
    add(Some(input.project));
    add(Some(input.session_id));
    for name in &input.tool_names {
        add(Some(name));
    }
    for id in &input.model_ids {
        add(Some(id));
    }
    for meta in input.metas {
        add(Some(&meta.id));
        add(meta.agent_type.as_deref());
        add(meta.model.as_deref());
        add(meta.parent_agent_id.as_deref());
        add(meta.tool_use_id.as_deref());
        add(meta.workflow_run_id.as_deref());
        // `meta.description` is deliberately absent: a leak must not write its own alibi.
    }
    vocabulary
}

fn is_explained(token: &str, vocabulary: &HashSet<String>) -> bool {
    vocabulary.contains(token)
        || Regex::new(r"^\d+$").unwrap().is_match(token)
        || Regex::new(r"^\d{4}-\d{2}(-\d{2})?$")
            .unwrap()
            .is_match(token)
}

struct Leak {
    key_path: String,
    word: String,
}

fn find_prose_leaks(value: &Value, words: &[String], vocabulary: &HashSet<String>) -> Vec<Leak> {
    let mut wanted: HashMap<String, String> = HashMap::new();
    for word in words {
        let lower = word.to_lowercase();
        if is_explained(&lower, vocabulary) {
            continue;
        }
        wanted.insert(lower, word.clone());
    }
    if wanted.is_empty() {
        return Vec::new();
    }
    let mut leaks = Vec::new();
    walk_strings(value, "root", &mut |_key, text, key_path| {
        let tokens: HashSet<String> = tokens_of(text).into_iter().collect();
        for token in tokens {
            if let Some(word) = wanted.get(&token) {
                leaks.push(Leak {
                    key_path: key_path.to_owned(),
                    word: word.clone(),
                });
            }
        }
    });
    leaks
}

/// Does `text` name the account as a token of its own (no letter or digit either side),
/// case-insensitively? The TypeScript's `(?<![A-Za-z0-9])name(?![A-Za-z0-9])` with `/iu`.
fn mentions_account(text: &str, account: &str) -> bool {
    if account.is_empty() {
        return false;
    }
    let pattern = Regex::new(&format!("(?i){}", regex::escape(account))).unwrap();
    let mut from = 0;
    while let Some(found) = pattern.find_at(text, from) {
        let before = text[..found.start()].chars().next_back();
        let after = text[found.end()..].chars().next();
        let boundary = |c: Option<char>| !c.is_some_and(|c| c.is_ascii_alphanumeric());
        if boundary(before) && boundary(after) {
            return true;
        }
        from = found.start()
            + text[found.start()..]
                .chars()
                .next()
                .map_or(1, char::len_utf8);
    }
    false
}

struct Candidate {
    session_id: String,
    file: PathBuf,
    slug: String,
    project_dir: PathBuf,
    mtime_ms: f64,
}

/// Every session transcript in the store, most recently written first.
fn recent_sessions(root: &Path) -> Vec<Candidate> {
    let mut found = Vec::new();
    let Listing::Entries(projects) = files::list_dir(root) else {
        return found;
    };
    for project in projects {
        let dir = root.join(&project.name);
        let Listing::Entries(entries) = files::list_dir(&dir) else {
            continue;
        };
        for entry in entries {
            if entry.kind != EntryKind::File || !entry.name.ends_with(".jsonl") {
                continue;
            }
            let file = dir.join(&entry.name);
            let Stat::Found(info) = files::stat(&file) else {
                continue;
            };
            if info.size == 0 {
                continue;
            }
            found.push(Candidate {
                session_id: entry.name[..entry.name.len() - ".jsonl".len()].to_owned(),
                file,
                slug: project.name.clone(),
                project_dir: dir.clone(),
                mtime_ms: info.mtime_ms.unwrap_or(0.0),
            });
        }
    }
    found.sort_by(|a, b| {
        b.mtime_ms
            .partial_cmp(&a.mtime_ms)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    found
}

fn email() -> Regex {
    Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}").unwrap()
}

#[test]
fn no_content_from_10_real_transcripts_reaches_the_history_builder_s_output() {
    let Some(env) = PathEnv::from_process() else {
        eprintln!("skipped: no home directory");
        return;
    };
    let root = projects_dir_path(&env);
    let candidates = recent_sessions(&root);
    if candidates.is_empty() {
        eprintln!("skipped: needs a real transcript store under the project directory; found none");
        return;
    }

    let home = env.home.to_string_lossy().into_owned();
    let account = env
        .home
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let home_slug = project_slug_for(&home, Platform::current());
    let mut scanner = HistoryScanner::new(HistoryScannerOptions::new(
        &root,
        home.clone(),
        Arc::new(SystemClock),
    ));
    let absolute = Regex::new(r#"[A-Za-z]:[\\/]"#).unwrap();
    let unix_home = Regex::new(r#"(^|")/(home|Users)/"#).unwrap();

    let (mut examined, mut used, mut passed_over, mut words_probed) = (0, 0, 0, 0);
    let (mut files_sampled, mut strings_walked, mut agents_seen, mut vocabulary_size) =
        (0, 0, 0u64, 0);
    let mut single_word_sessions: Vec<String> = Vec::new();

    for session in &candidates {
        if used >= SAMPLE_SESSIONS || examined >= CANDIDATE_LIMIT {
            break;
        }
        examined += 1;
        let label = hash_name(&session.file);

        let scan = read_subagents_dir(
            &session_transcript_paths(&session.project_dir, &session.session_id).subagents_dir,
        );
        let mut files = vec![session.file.clone()];
        files.extend(scan.transcripts.iter().map(|t| t.file.clone()));
        let sample = sample_transcripts(&files, WORDS_PER_FILE, SAMPLE_BYTES_PER_FILE);

        assert!(
            !sample.words.is_empty() || sample.prose_chars < PROSE_CHAR_FLOOR,
            "{label}: {} characters of prose were read and not one word came out of them, so it is the sampler that is broken",
            sample.prose_chars
        );
        if sample.words.is_empty() {
            passed_over += 1;
            continue;
        }

        let history = scanner
            .open(&session.session_id)
            .unwrap_or_else(|| panic!("{label} is in the store but the scanner would not open it"));
        used += 1;
        words_probed += sample.words.len();
        files_sampled += sample.files;
        agents_seen += history.agent_count;
        let value = history_value(&history);

        // 1 and 2: structure and length.
        walk_strings(&value, "root", &mut |key, text, key_path| {
            strings_walked += 1;
            assert!(
                allowed(key),
                "{label}: a string turned up at {key_path}, whose key is not on the allowed list"
            );
            let length = text.encode_utf16().count();
            assert!(
                length <= MAX_STRING,
                "{label}: a string of {length} characters at {key_path} is not an identifier"
            );
        });

        // 3: vocabulary.
        let vocabulary = structural_vocabulary(&Structural {
            slug: &session.slug,
            project: &history.project,
            session_id: &session.session_id,
            tool_names: sample.tool_names.iter().cloned().collect(),
            model_ids: sample.model_ids.iter().cloned().collect(),
            metas: &scan.metas,
        });
        vocabulary_size += vocabulary.len();
        let leaks = find_prose_leaks(&value, &sample.words, &vocabulary);
        let distinct: HashSet<&str> = leaks.iter().map(|leak| leak.word.as_str()).collect();
        let mut fields: Vec<&str> = Vec::new();
        for leak in &leaks {
            if !fields.contains(&leak.key_path.as_str()) && fields.len() < 5 {
                fields.push(&leak.key_path);
            }
        }
        let fields = fields.join(", ");
        assert!(
            distinct.len() < MIN_LEAKED_WORDS,
            "{label}: {} distinct words from the transcript's own prose reached the history output at {fields}",
            distinct.len()
        );
        if !distinct.is_empty() {
            single_word_sessions.push(format!("{label} ({fields})"));
        }

        // 4: identity.
        let serialised = value.to_string();
        assert!(
            !serialised.contains(&home),
            "{label}: the home directory reached the output"
        );
        assert!(
            !mentions_account(&serialised, &account),
            "{label}: the account name reached the output"
        );
        assert!(
            !serialised.contains(&home_slug),
            "{label}: the home directory's slug reached the output"
        );
        assert!(
            !email().is_match(&serialised),
            "{label}: something e-mail shaped reached the output"
        );
        assert!(
            !absolute.is_match(&serialised) && !unix_home.is_match(&serialised),
            "{label}: an absolute path reached the output"
        );
    }

    if used == 0 {
        eprintln!(
            "skipped: needs a transcript somebody spoke in; {examined} of {} were read and none carried prose",
            candidates.len()
        );
        return;
    }

    assert!(
        single_word_sessions.len() <= 1,
        "{} sessions each carried an unexplained prose word: {}",
        single_word_sessions.len(),
        single_word_sessions.join(" · ")
    );
    assert!(
        words_probed >= MIN_TOTAL_WORDS,
        "only {words_probed} words were probed across {used} sessions"
    );
    assert!(
        strings_walked > used,
        "only {strings_walked} strings were walked"
    );
    assert!(vocabulary_size > 0, "the structural vocabulary was empty");
    eprintln!(
        "{used} of {examined} sessions read · {passed_over} carried no prose · {files_sampled} transcripts sampled · {agents_seen} agents · {strings_walked} strings walked · {words_probed} prose words probed · {vocabulary_size} structural tokens · {} single-word coincidences",
        single_word_sessions.len()
    );

    // And the listing, which is the other thing the panel shows.
    let page = scanner.list(&HistoryListOptions {
        limit: Some(200),
        ..HistoryListOptions::default()
    });
    let page = page_value(&page);
    let listing = page.to_string();
    assert!(!listing.contains(&home));
    assert!(
        !listing.contains(&home_slug),
        "the listing must collapse the home slug too"
    );
    assert!(
        !email().is_match(&listing),
        "something e-mail shaped reached the listing"
    );
    walk_strings(&page, "root", &mut |key, text, key_path| {
        assert!(
            allowed(key) || key == "projects",
            "a string turned up in the listing at {key_path}"
        );
        assert!(
            text.encode_utf16().count() <= MAX_STRING,
            "a long string reached the listing"
        );
    });
}

/* ---- The probes must bite. Everything below is synthetic. ---------------- */

const SENTINELS: [&str; 2] = ["zephyrquell", "brindlewax"];

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|w| (*w).to_owned()).collect()
}

fn meta(id: &str, agent_type: &str, model: &str) -> AgentMeta {
    AgentMeta {
        id: id.into(),
        agent_type: Some(agent_type.into()),
        model: Some(model.into()),
        ..AgentMeta::default()
    }
}

#[test]
fn probe_3_bites_prose_in_an_allowed_field_is_caught_by_the_same_function() {
    let metas = [meta("a0000000000000001", "general-purpose", "opus")];
    let vocabulary = structural_vocabulary(&Structural {
        slug: "C--proj-alpha",
        project: "C--proj-alpha",
        session_id: "00000000-0000-4000-8000-000000000001",
        tool_names: words(&["Read", "Bash"]),
        model_ids: words(&["claude-opus-5[1m]"]),
        metas: &metas,
    });
    let leaked = json!({
        "sessionId": "00000000-0000-4000-8000-000000000001",
        "project": "C--proj-alpha",
        "agents": [{ "id": "a0000000000000001", "agentType": format!("{} the {}", SENTINELS[0], SENTINELS[1]) }],
    });
    let leaks = find_prose_leaks(
        &leaked,
        &words(&[SENTINELS[0], SENTINELS[1], "Read", "opus"]),
        &vocabulary,
    );
    let distinct: HashSet<&str> = leaks.iter().map(|leak| leak.word.as_str()).collect();
    assert_eq!(distinct.len(), SENTINELS.len());
    assert!(distinct.len() >= MIN_LEAKED_WORDS);
    assert!(
        leaks
            .iter()
            .all(|leak| leak.key_path == "root.agents[0].agentType")
    );
    assert!(
        !leaks
            .iter()
            .any(|leak| leak.word == "Read" || leak.word == "opus")
    );
}

#[test]
fn probe_3_does_not_fire_on_structural_tokens_that_also_read_as_prose() {
    let metas = [meta("a0000000000000001", "general-purpose", "opus")];
    let vocabulary = structural_vocabulary(&Structural {
        slug: "C--work-project",
        project: "C--work-project",
        session_id: "00000000-0000-4000-8000-000000000001",
        tool_names: words(&["Read", "Bash", "Skill"]),
        model_ids: words(&["claude-opus-5[1m]"]),
        metas: &metas,
    });
    let clean = json!({
        "sessionId": "00000000-0000-4000-8000-000000000001",
        "project": "C--work-project",
        "agents": [{
            "id": "a0000000000000001", "agentType": "general-purpose", "model": "opus",
            "state": "done", "doneSignal": "session-gone", "currentTool": "Skill",
        }],
    });
    let prose = words(&[
        "project", "general", "purpose", "session", "gone", "done", "Skill", "work",
    ]);
    assert!(find_prose_leaks(&clean, &prose, &vocabulary).is_empty());
    // Key names are this codebase's, not the user's: values are matched, not the text.
    assert!(clean.to_string().contains("\"project\""));
    assert!(
        find_prose_leaks(
            &clean,
            &words(&["children", "agents", "tokens"]),
            &vocabulary
        )
        .is_empty()
    );
}

#[test]
fn probe_1_bites_a_string_under_an_unknown_key_fails_whatever_it_says() {
    let mut caught = false;
    walk_strings(
        &json!({ "sessionId": "x", "note": "anything at all" }),
        "root",
        &mut |key, _, _| {
            if !allowed(key) {
                caught = true;
            }
        },
    );
    assert!(
        caught,
        "an unexpected string key must fail the structural probe"
    );

    let mut description = false;
    walk_strings(
        &json!({ "agents": [{ "description": "anything" }] }),
        "root",
        &mut |key, _, _| {
            if !allowed(key) {
                description = true;
            }
        },
    );
    assert!(
        description,
        "description must not be whitelisted back onto the history object"
    );
}

#[test]
fn probe_4_bites_on_the_account_name_and_not_on_a_folder_that_contains_its_letters() {
    let account = "ada";
    for leaked in [
        r#"{"project":"/home/ada/notes"}"#,
        r#"{"project":"C:\\Users\\ada\\notes"}"#,
        r#"{"project":"-home-ada-notes"}"#,
        r#"{"project":"~/notes","author":"ada"}"#,
        r#"{"project":"ada"}"#,
    ] {
        assert!(
            mentions_account(leaked, account),
            "{leaked} names the account and must fail"
        );
    }
    for clean in [
        r#"{"project":"~/2-notes-adaOS"}"#,
        r#"{"project":"~/adaptive-layout"}"#,
        r#"{"project":"-home-~-nomada-src"}"#,
        r#"{"project":"~/ADAPTER"}"#,
    ] {
        assert!(
            !mentions_account(clean, account),
            "{clean} is a folder name, not a leak"
        );
    }
    assert!(mentions_account(
        r#"{"project":"/home/Ada/notes"}"#,
        account
    ));
    assert!(mentions_account(r#"{"project":"/home/a.b/notes"}"#, "a.b"));
    assert!(!mentions_account(r#"{"project":"/home/axb/notes"}"#, "a.b"));
}

#[test]
fn a_description_written_by_a_person_never_reaches_the_history_object() {
    let root = TempDir::new("leak");
    let session_id = "00000000-0000-4000-8000-0000000000aa";
    let agent_id = "a00000000000000aa";
    let slug = "C--proj-synthetic";
    let project_dir = root.join(slug);
    std::fs::create_dir_all(&project_dir).unwrap();

    let lines = [
        json!({
            "type": "user", "uuid": "00000000-0000-4000-8000-0000000000b1", "sessionId": session_id,
            "timestamp": "2026-01-01T00:00:00.000Z",
            "message": { "role": "user", "content": [{ "type": "text", "text": format!("please {} it", SENTINELS[0]) }] },
        }),
        json!({
            "type": "assistant", "uuid": "00000000-0000-4000-8000-0000000000b2",
            "parentUuid": "00000000-0000-4000-8000-0000000000b1", "sessionId": session_id,
            "timestamp": "2026-01-01T00:00:10.000Z",
            "message": {
                "id": "msg_0000000000000001", "role": "assistant", "model": "claude-opus-5[1m]",
                "content": [
                    { "type": "thinking", "thinking": format!("the {} needs doing", SENTINELS[1]) },
                    { "type": "tool_use", "id": "toolu_0000000000000001", "name": "Read", "input": { "file": "x" } },
                ],
                "usage": { "input_tokens": 10, "output_tokens": 20 },
            },
            "requestId": "req_0000000000000001",
        }),
    ];
    let transcript = project_dir.join(format!("{session_id}.jsonl"));
    std::fs::write(
        &transcript,
        lines
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();
    let subagents = project_dir.join(session_id).join("subagents");
    std::fs::create_dir_all(&subagents).unwrap();
    std::fs::write(
        subagents.join(format!("agent-{agent_id}.meta.json")),
        json!({
            "agentType": "general-purpose", "model": "opus", "spawnDepth": 1,
            "toolUseId": "toolu_0000000000000001",
            "description": format!("{} and {}", SENTINELS[0], SENTINELS[1]),
        })
        .to_string(),
    )
    .unwrap();

    let mut scanner = HistoryScanner::new(HistoryScannerOptions::new(
        root.path(),
        root.join("nobody").to_string_lossy(),
        Arc::new(SystemClock),
    ));
    let history = scanner
        .open(session_id)
        .expect("the synthetic session must open");
    assert_eq!(history.agent_count, 1);
    let value = history_value(&history);
    assert!(
        !value.to_string().contains("description"),
        "no description is constructed at all"
    );
    walk_strings(&value, "root", &mut |key, _, key_path| {
        assert!(allowed(key), "an unexpected string survived at {key_path}");
    });

    let sample = sample_prose(&transcript, WORDS_PER_FILE, SAMPLE_BYTES_PER_FILE);
    assert!(
        SENTINELS
            .iter()
            .all(|word| sample.words.iter().any(|w| w == word))
    );
    let scan =
        read_subagents_dir(&session_transcript_paths(&project_dir, session_id).subagents_dir);
    let vocabulary = structural_vocabulary(&Structural {
        slug,
        project: &history.project,
        session_id,
        tool_names: sample.tool_names.iter().cloned().collect(),
        model_ids: sample.model_ids.iter().cloned().collect(),
        metas: &scan.metas,
    });
    assert!(find_prose_leaks(&value, &sample.words, &vocabulary).is_empty());

    // The same tree with the drop undone leaks both sentinels: the probe is not blind.
    let unguarded = build_agent_tree(&BuildAgentTreeOptions {
        session_id,
        metas: &scan.metas,
        activity: &HashMap::new(),
        bridges: &HashMap::new(),
        now: 1_788_800_000_000.0,
        running_window_ms: None,
        quiet_ms: None,
        session_gone: true,
        omit_description: false,
    });
    let unguarded = json!({
        "agents": unguarded.agents.iter().map(agent_value).collect::<Vec<_>>(),
        "roots": unguarded.roots.iter().map(node_value).collect::<Vec<_>>(),
        "orphans": unguarded.orphans,
    });
    let leaks = find_prose_leaks(&unguarded, &sample.words, &vocabulary);
    let distinct: HashSet<&str> = leaks.iter().map(|leak| leak.word.as_str()).collect();
    assert_eq!(distinct.len(), SENTINELS.len());
    assert!(
        leaks
            .iter()
            .all(|leak| leak.key_path.ends_with(".description"))
    );
}

#[test]
fn a_transcript_nobody_spoke_in_yields_no_prose_and_that_is_a_fact_not_a_fault() {
    let root = TempDir::new("leak");
    let file = root.join("00000000-0000-4000-8000-0000000000cc.jsonl");
    std::fs::write(
        &file,
        json!({
            "type": "bridge-session",
            "sessionId": "00000000-0000-4000-8000-0000000000cc",
            "bridgeSessionId": "00000000-0000-4000-8000-0000000000cd",
            "lastSequenceNum": 0,
        })
        .to_string()
            + "\n",
    )
    .unwrap();
    let sample = sample_prose(&file, WORDS_PER_FILE, SAMPLE_BYTES_PER_FILE);
    assert!(
        sample.words.is_empty(),
        "a bridge-session record is nobody speaking"
    );
    assert_eq!(sample.prose_chars, 0);
    assert!(sample.prose_chars < PROSE_CHAR_FLOOR);
}

#[test]
fn the_sampler_reads_both_ends_of_a_transcript_that_is_over_the_byte_budget() {
    let root = TempDir::new("leak");
    let file = root.join("00000000-0000-4000-8000-0000000000dd.jsonl");
    let speaks = |word: &str| {
        json!({
            "type": "assistant",
            "message": { "role": "assistant", "model": "claude-opus-5[1m]", "content": [{ "type": "thinking", "thinking": format!("the {word} needs doing") }] },
        })
        .to_string()
    };
    let works = json!({
        "type": "assistant",
        "message": { "role": "assistant", "content": [{ "type": "tool_use", "id": "toolu_0000000000000001", "name": "Read", "input": {} }] },
    })
    .to_string();
    let mut lines = vec![speaks("zephyrquell")];
    lines.extend(std::iter::repeat_n(works.clone(), 400));
    lines.push(speaks("middlemarker"));
    lines.extend(std::iter::repeat_n(works, 400));
    lines.push(speaks("brindlewax"));
    std::fs::write(&file, lines.join("\n") + "\n").unwrap();

    let budget = 4096;
    let Stat::Found(info) = files::stat(&file) else {
        panic!("written")
    };
    assert!(info.size > budget * 4);
    let sample = sample_prose(&file, WORDS_PER_FILE, budget);
    assert!(
        sample.words.iter().any(|w| w == "zephyrquell"),
        "the head is sampled"
    );
    assert!(
        sample.words.iter().any(|w| w == "brindlewax"),
        "and so is the tail"
    );
    assert!(
        !sample.words.iter().any(|w| w == "middlemarker"),
        "the middle of an over-budget file is not read"
    );
}
