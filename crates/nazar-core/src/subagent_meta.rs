//! The subagent tree source on disk. The port of `packages/core/src/subagent-meta.ts`.
//!
//! `~/.claude/projects/<slug>/<session>/subagents/` holds two files per subagent,
//! `agent-<id>.meta.json` and `agent-<id>.jsonl`, and the meta files are the whole tree:
//! `parentAgentId` and `spawnDepth` are written, not inferred. Workflow runs group their
//! agents under `subagents/workflows/<runId>/`; never observed, so handled defensively: a
//! run with no agent files is still surfaced as an empty group.
//!
//! `description` is the exception to "metadata only": a person wrote it. It is parsed here
//! only when it is at most [`MAX_DESCRIPTION_LENGTH`] UTF-16 units (a longer one is dropped,
//! never cut), kept in memory for the live hover card, dropped on the wire unless task text
//! is on, and never built into a history tree with task text off
//! (`agent_tree::BuildAgentTreeOptions::omit_description`).

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::files::{self, EntryKind, FileText, Listing};
use crate::js;
use crate::json::{self, finite_number};
use crate::paths::{agent_id_from_meta_file_name, agent_id_from_transcript_file_name};

/// Longest `description` kept in memory, in UTF-16 code units.
pub const MAX_DESCRIPTION_LENGTH: usize = 200;

/// The name of the workflow runs directory inside `subagents/`.
pub const WORKFLOWS_DIR_NAME: &str = "workflows";

/// One `agent-<id>.meta.json`, reduced to the fields the tree needs.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AgentMeta {
    /// The id in the file name, which is also `toolUseResult.agentId`.
    pub id: String,
    /// `agentType`.
    pub agent_type: Option<String>,
    /// Shortcut model name (`opus`).
    pub model: Option<String>,
    /// Absent on a root; an empty string means root too.
    pub parent_agent_id: Option<String>,
    /// As written, when it is a finite number.
    pub spawn_depth: Option<f64>,
    /// `toolUseId`.
    pub tool_use_id: Option<String>,
    /// User-authored. Hover card only, capped, never persisted.
    pub description: Option<String>,
    /// Set when the agent lives under `subagents/workflows/<runId>/`.
    pub workflow_run_id: Option<String>,
}

/// One `agent-<id>.jsonl` found on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentTranscriptFile {
    /// The id in the file name.
    pub agent_id: String,
    /// The file.
    pub file: PathBuf,
    /// Its workflow run, if it lives in one.
    pub workflow_run_id: Option<String>,
}

/// A `subagents/workflows/<runId>/` directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowRun {
    /// The directory name.
    pub run_id: String,
    /// The directory.
    pub dir: PathBuf,
    /// Agents with a meta file or a transcript in it, sorted.
    pub agent_ids: Vec<String>,
}

/// One session's `subagents/` directory.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SubagentsScan {
    /// Meta files, sorted by id.
    pub metas: Vec<AgentMeta>,
    /// Agent transcripts, sorted by agent id.
    pub transcripts: Vec<AgentTranscriptFile>,
    /// Workflow runs, sorted by run id.
    pub workflow_runs: Vec<WorkflowRun>,
    /// Meta files that could not be parsed, plus one for a directory that exists and could
    /// not be listed.
    pub warnings: u64,
    /// The directory is absent: the normal case for a session with no subagent.
    pub missing_directory: bool,
}

/// JavaScript's `<` on strings: by UTF-16 code unit, which is not Rust's code point order
/// for characters past U+FFFF.
#[must_use]
pub fn cmp_utf16(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

fn read_string(value: Option<&Value>, max: usize) -> Option<String> {
    let text = value?.as_str()?;
    let length = js::len16(text);
    (length > 0 && length <= max).then(|| text.to_owned())
}

/// Parse one meta file. `file_name` supplies the id: the file name is the agent's identity
/// everywhere else. `None` for anything unusable.
#[must_use]
pub fn parse_agent_meta(
    file_name: &str,
    raw: &str,
    workflow_run_id: Option<&str>,
) -> Option<AgentMeta> {
    let id = agent_id_from_meta_file_name(file_name)?;
    let parsed = json::parse_lossy(raw).ok()?;
    let record = parsed.as_object()?;
    Some(AgentMeta {
        id: id.to_owned(),
        agent_type: read_string(record.get("agentType"), 200),
        model: read_string(record.get("model"), 200),
        parent_agent_id: read_string(record.get("parentAgentId"), 200),
        spawn_depth: record.get("spawnDepth").and_then(finite_number),
        tool_use_id: read_string(record.get("toolUseId"), 200),
        description: read_string(record.get("description"), MAX_DESCRIPTION_LENGTH),
        workflow_run_id: workflow_run_id.map(str::to_owned),
    })
}

#[derive(Default)]
struct DirScan {
    metas: Vec<AgentMeta>,
    transcripts: Vec<AgentTranscriptFile>,
    warnings: u64,
}

fn scan_agent_files(dir: &Path, names: &[String], workflow_run_id: Option<&str>) -> DirScan {
    let mut out = DirScan::default();
    for name in names {
        if let Some(agent_id) = agent_id_from_transcript_file_name(name) {
            out.transcripts.push(AgentTranscriptFile {
                agent_id: agent_id.to_owned(),
                file: dir.join(name),
                workflow_run_id: workflow_run_id.map(str::to_owned),
            });
            continue;
        }
        if agent_id_from_meta_file_name(name).is_none() {
            continue;
        }
        // Cleaned up between the listing and the read: silently skipped.
        let FileText::Text(raw) = files::read_text(&dir.join(name), u64::MAX) else {
            continue;
        };
        match parse_agent_meta(name, &raw, workflow_run_id) {
            Some(meta) => out.metas.push(meta),
            None => out.warnings += 1,
        }
    }
    out
}

fn names_in(dir: &Path) -> Vec<String> {
    match files::list_dir(dir) {
        Listing::Entries(entries) => entries.into_iter().map(|entry| entry.name).collect(),
        Listing::Missing | Listing::Failed(_) => Vec::new(),
    }
}

/// Read one session's `subagents/` directory, workflow runs included. A missing directory
/// is reported, not counted.
#[must_use]
pub fn read_subagents_dir(subagents_dir: &Path) -> SubagentsScan {
    let entries = match files::list_dir(subagents_dir) {
        Listing::Entries(entries) => entries,
        Listing::Missing => {
            return SubagentsScan {
                missing_directory: true,
                ..SubagentsScan::default()
            };
        }
        Listing::Failed(_) => {
            return SubagentsScan {
                warnings: 1,
                ..SubagentsScan::default()
            };
        }
    };

    let top_names: Vec<String> = entries.iter().map(|entry| entry.name.clone()).collect();
    let top = scan_agent_files(subagents_dir, &top_names, None);
    let mut metas = top.metas;
    let mut transcripts = top.transcripts;
    let mut warnings = top.warnings;
    let mut workflow_runs = Vec::new();

    let has_workflows = entries
        .iter()
        .any(|entry| entry.kind == EntryKind::Dir && entry.name == WORKFLOWS_DIR_NAME);
    if has_workflows {
        let workflows_dir = subagents_dir.join(WORKFLOWS_DIR_NAME);
        let mut runs: Vec<String> = match files::list_dir(&workflows_dir) {
            Listing::Entries(entries) => entries
                .into_iter()
                .filter(|entry| entry.kind == EntryKind::Dir)
                .map(|entry| entry.name)
                .collect(),
            Listing::Missing | Listing::Failed(_) => Vec::new(),
        };
        runs.sort_by(|a, b| cmp_utf16(a, b));
        for run_id in runs {
            let run_dir = workflows_dir.join(&run_id);
            let names = names_in(&run_dir);
            let scan = scan_agent_files(&run_dir, &names, Some(&run_id));
            let mut agent_ids: Vec<String> = Vec::new();
            for id in scan
                .metas
                .iter()
                .map(|meta| &meta.id)
                .chain(scan.transcripts.iter().map(|entry| &entry.agent_id))
            {
                if !agent_ids.contains(id) {
                    agent_ids.push(id.clone());
                }
            }
            agent_ids.sort_by(|a, b| cmp_utf16(a, b));
            metas.extend(scan.metas);
            transcripts.extend(scan.transcripts);
            warnings += scan.warnings;
            workflow_runs.push(WorkflowRun {
                run_id,
                dir: run_dir,
                agent_ids,
            });
        }
    }

    metas.sort_by(|a, b| cmp_utf16(&a.id, &b.id));
    transcripts.sort_by(|a, b| cmp_utf16(&a.agent_id, &b.agent_id));

    SubagentsScan {
        metas,
        transcripts,
        workflow_runs,
        warnings,
        missing_directory: false,
    }
}

#[cfg(test)]
mod tests {
    //! The pure tests of `packages/core/test/subagent-meta.test.ts`, under the same names. The
    //! ones that read a directory are in `tests/subagent_meta.rs`.

    use super::*;

    #[test]
    fn description_is_capped_rather_than_truncated_and_the_file_name_is_the_identity() {
        let long = "x".repeat(MAX_DESCRIPTION_LENGTH + 1);
        let meta = parse_agent_meta(
            "agent-a0000000000000001.meta.json",
            &serde_json::json!({ "agentType": "general-purpose", "spawnDepth": 1, "description": long })
                .to_string(),
            None,
        )
        .unwrap();
        assert_eq!(meta.id, "a0000000000000001");
        assert_eq!(meta.description, None);

        let any = r#"{"agentType":"general-purpose","spawnDepth":2}"#;
        assert_eq!(parse_agent_meta("agent-.meta.json", any, None), None);
        assert_eq!(parse_agent_meta("random.json", any, None), None);
        assert_eq!(
            parse_agent_meta("agent-a1.meta.json", "not json", None),
            None
        );
        assert_eq!(parse_agent_meta("agent-a1.meta.json", "[]", None), None);
    }

    #[test]
    fn an_empty_parent_agent_id_means_root_exactly_as_an_absent_one_does() {
        let meta = parse_agent_meta(
            "agent-a0000000000000001.meta.json",
            r#"{"agentType":"general-purpose","parentAgentId":"","spawnDepth":1}"#,
            None,
        )
        .unwrap();
        assert_eq!(meta.parent_agent_id, None);
    }

    #[test]
    fn utf16_order_is_javascript_order() {
        // U+FF61 sorts after U+1F4CA by code point and before it by code unit.
        assert_eq!(cmp_utf16("\u{FF61}", "\u{1F4CA}"), Ordering::Greater);
        assert_eq!("\u{FF61}".cmp("\u{1F4CA}"), Ordering::Less);
        assert_eq!(cmp_utf16("a", "b"), Ordering::Less);
    }
}
