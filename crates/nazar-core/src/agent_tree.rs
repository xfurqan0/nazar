//! The per-session subagent tree. The port of `packages/core/src/agent-tree.ts`.
//!
//! The structure is read, not inferred: `parentAgentId` and `spawnDepth` are both written
//! into `agent-<id>.meta.json`. A depth is computed only when the file carries none.
//!
//! The rule that matters under failure: a `parentAgentId` naming an agent with no meta file
//! never panics and never makes the node vanish. It hangs off the session with
//! `orphan: true`. A parent chain that loops, which Claude Code cannot produce but a
//! half-written directory could imitate, is broken the same way, at the first node that sees
//! itself again, exactly where the TypeScript broke it.
//!
//! Each agent's state comes from [`crate::agent_done`]: a completed parent result, a gone
//! session, or a quiet closing turn; otherwise running inside the window, unknown outside.
//! Pure: no I/O and no clock beyond the `now` passed in.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use crate::agent_done::{
    AgentDoneInput, DEFAULT_RUNNING_WINDOW_MS, LastLineType, agent_done_state,
};
use crate::js;
use crate::model::{Agent, AgentNode, AgentState, SessionTokens};
use crate::subagent_meta::{AgentMeta, cmp_utf16};
use crate::transcript_stats::AgentBridge;

/// What one agent's own transcript contributed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AgentActivity {
    /// Its deduplicated tokens.
    pub tokens: Option<SessionTokens>,
    /// Last `effort`.
    pub effort: Option<String>,
    /// `message.model` from its own transcript. Carried, not used by the tree: the agent's
    /// model is the meta file's shortcut and the bridge's full id.
    pub model: Option<String>,
    /// The tool it is running now.
    pub current_tool: Option<String>,
    /// `tool_use` blocks.
    pub tool_calls: Option<u64>,
    /// First timestamp.
    pub started_at: Option<f64>,
    /// Last timestamp.
    pub last_event_at: Option<f64>,
    /// `mtimeMs` of its transcript.
    pub last_write_at: Option<f64>,
    /// Type of its transcript's last line.
    pub last_line_type: Option<LastLineType>,
    /// Its transcript ends on an unanswered `tool_use`.
    pub pending_tool_use: Option<bool>,
    /// The brief it was launched with: the first human turn of its own transcript. Absent
    /// unless task text was read.
    pub task: Option<String>,
}

/// Everything one tree is built from.
#[derive(Debug, Clone, Copy)]
pub struct BuildAgentTreeOptions<'a> {
    /// The owning session.
    pub session_id: &'a str,
    /// Its meta files, in scan order.
    pub metas: &'a [AgentMeta],
    /// Per-agent transcript facts, by agent id.
    pub activity: &'a HashMap<String, AgentActivity>,
    /// `toolUseResult` bridges from every transcript of the session, by agent id.
    pub bridges: &'a HashMap<String, AgentBridge>,
    /// Now, epoch ms.
    pub now: f64,
    /// Defaults to [`DEFAULT_RUNNING_WINDOW_MS`].
    pub running_window_ms: Option<f64>,
    /// Defaults to [`crate::agent_done::DONE_QUIET_MS`].
    pub quiet_ms: Option<f64>,
    /// The session is gone: every agent is finished.
    pub session_gone: bool,
    /// Leave `description` off every agent. History sets it unless task text is on.
    pub omit_description: bool,
}

/// One session's agents, flat and as a forest.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AgentTree {
    /// Every agent, sorted by depth, then start, then id.
    pub agents: Vec<Agent>,
    /// The same agents as a forest hanging off the session.
    pub roots: Vec<AgentNode>,
    /// Ids whose written parent did not resolve, sorted. Empty in healthy data.
    pub orphans: Vec<String>,
}

fn is_positive_integer(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_finite() && v.trunc() == *v && *v > 0.0)
}

/// Each agent's effective parent, with links that dangle or loop cleared, and the ids whose
/// written parent was rejected.
fn resolve_parents(metas: &[AgentMeta]) -> (HashMap<String, Option<String>>, HashSet<String>) {
    let known: HashSet<&str> = metas.iter().map(|meta| meta.id.as_str()).collect();
    let mut parent_of: HashMap<String, Option<String>> = HashMap::new();
    let mut orphans: HashSet<String> = HashSet::new();

    for meta in metas {
        match meta.parent_agent_id.as_deref() {
            None | Some("") => {
                parent_of.insert(meta.id.clone(), None);
            }
            Some(written) if written == meta.id || !known.contains(written) => {
                parent_of.insert(meta.id.clone(), None);
                orphans.insert(meta.id.clone());
            }
            Some(written) => {
                parent_of.insert(meta.id.clone(), Some(written.to_owned()));
            }
        }
    }

    // A cycle cannot be reached from any root, so it is broken at the first node that sees
    // itself again: that node becomes a root and is reported as an orphan.
    for meta in metas {
        let mut seen: HashSet<String> = HashSet::from([meta.id.clone()]);
        let mut cursor = parent_of.get(&meta.id).cloned().flatten();
        while let Some(at) = cursor {
            if seen.contains(&at) {
                parent_of.insert(meta.id.clone(), None);
                orphans.insert(meta.id.clone());
                break;
            }
            cursor = parent_of.get(&at).cloned().flatten();
            seen.insert(at);
        }
    }

    (parent_of, orphans)
}

/// The written depth when it is a positive integer, else the parent's plus one. Iterative,
/// so a long chain cannot exhaust a thread's stack; the values are the recursion's.
fn depth_of(
    id: &str,
    meta_by_id: &HashMap<&str, &AgentMeta>,
    parent_of: &HashMap<String, Option<String>>,
    cache: &mut HashMap<String, f64>,
) -> f64 {
    let mut chain: Vec<String> = Vec::new();
    let mut cursor = id.to_owned();
    let base = loop {
        if let Some(&cached) = cache.get(&cursor) {
            break cached;
        }
        if let Some(written) =
            is_positive_integer(meta_by_id.get(cursor.as_str()).and_then(|m| m.spawn_depth))
        {
            cache.insert(cursor.clone(), written);
            break written;
        }
        let parent = parent_of.get(&cursor).cloned().flatten();
        chain.push(cursor);
        match parent {
            Some(parent) => cursor = parent,
            None => break 0.0,
        }
    };
    let mut depth = base;
    while let Some(next) = chain.pop() {
        depth += 1.0;
        cache.insert(next, depth);
    }
    cache.get(id).copied().unwrap_or(base)
}

/// Turn one session's meta files, transcript facts and parent bridges into the tree the
/// canvas draws.
#[must_use]
pub fn build_agent_tree(options: &BuildAgentTreeOptions<'_>) -> AgentTree {
    let now = options.now;
    let running_window_ms = options
        .running_window_ms
        .unwrap_or(DEFAULT_RUNNING_WINDOW_MS);

    // `new Map(metas.map(...))`: a repeated id keeps its last meta.
    let mut meta_by_id: HashMap<&str, &AgentMeta> = HashMap::new();
    for meta in options.metas {
        meta_by_id.insert(meta.id.as_str(), meta);
    }
    let (parent_of, orphans) = resolve_parents(options.metas);
    let mut depth_cache: HashMap<String, f64> = HashMap::new();

    let mut agents: Vec<Agent> = Vec::with_capacity(options.metas.len());
    for meta in options.metas {
        let stats = options.activity.get(&meta.id);
        let bridge = options.bridges.get(&meta.id);
        let last_write_at = stats.and_then(|s| s.last_write_at);
        let write_age_ms = last_write_at.map(|at| js::max_zero(now - at));

        let verdict = agent_done_state(&AgentDoneInput {
            has_parent_result: bridge.is_some_and(|b| b.completed),
            session_gone: options.session_gone,
            last_line_type: stats.and_then(|s| s.last_line_type),
            pending_tool_use: stats.and_then(|s| s.pending_tool_use).unwrap_or(false),
            last_write_at,
            last_event_at: stats.and_then(|s| s.last_event_at),
            now,
            quiet_ms: options.quiet_ms,
            running_window_ms: Some(running_window_ms),
        });

        let effective_parent = parent_of.get(&meta.id).cloned().flatten();
        let parent_agent_id = effective_parent.or_else(|| {
            // Kept so the hover card can say who it claimed to belong to.
            meta.parent_agent_id.clone().filter(|p| !p.is_empty())
        });

        let duration_ms = match bridge.and_then(|b| b.duration_ms) {
            // The tool's own measurement first.
            Some(measured) => Some(measured),
            // Otherwise the span the transcript knows, first line to last.
            None => stats.and_then(|s| s.started_at).and_then(|started| {
                verdict
                    .ended_at
                    .or_else(|| stats.and_then(|s| s.last_event_at))
                    .map(|end| js::max_zero(end - started))
            }),
        };

        agents.push(Agent {
            id: meta.id.clone(),
            session_id: options.session_id.to_owned(),
            parent_agent_id,
            spawn_depth: depth_of(&meta.id, &meta_by_id, &parent_of, &mut depth_cache),
            agent_type: meta
                .agent_type
                .clone()
                .unwrap_or_else(|| "unknown".to_owned()),
            model: meta.model.clone(),
            model_id: bridge.and_then(|b| b.model_id.clone()),
            description: if options.omit_description {
                None
            } else {
                meta.description.clone()
            },
            task: stats.and_then(|s| s.task.clone()),
            tool_use_id: meta.tool_use_id.clone(),
            workflow_run_id: meta.workflow_run_id.clone(),
            orphan: orphans.contains(&meta.id).then_some(true),
            started_at: stats.and_then(|s| s.started_at),
            ended_at: if verdict.state == AgentState::Done {
                verdict.ended_at
            } else {
                None
            },
            duration_ms,
            tool_calls: stats.and_then(|s| s.tool_calls),
            effort: stats.and_then(|s| s.effort.clone()),
            tokens: stats.and_then(|s| s.tokens),
            current_tool: stats.and_then(|s| s.current_tool.clone()),
            last_write_at,
            write_age_ms,
            state: verdict.state,
            done_signal: verdict.signal,
        });
    }

    agents.sort_by(|a, b| {
        let by_number = |x: f64, y: f64| x.partial_cmp(&y).unwrap_or(Ordering::Equal);
        by_number(a.spawn_depth, b.spawn_depth)
            .then_with(|| by_number(a.started_at.unwrap_or(0.0), b.started_at.unwrap_or(0.0)))
            .then_with(|| cmp_utf16(&a.id, &b.id))
    });

    let mut children_of: HashMap<&str, Vec<&Agent>> = HashMap::new();
    let mut roots: Vec<&Agent> = Vec::new();
    for agent in &agents {
        match parent_of.get(&agent.id).and_then(Option::as_deref) {
            None => roots.push(agent),
            Some(parent) => children_of.entry(parent).or_default().push(agent),
        }
    }

    fn build(agent: &Agent, children_of: &HashMap<&str, Vec<&Agent>>) -> AgentNode {
        AgentNode {
            agent: agent.clone(),
            children: children_of
                .get(agent.id.as_str())
                .map(|children| children.iter().map(|c| build(c, children_of)).collect())
                .unwrap_or_default(),
        }
    }
    let roots: Vec<AgentNode> = roots.iter().map(|a| build(a, &children_of)).collect();

    let mut orphans: Vec<String> = orphans.into_iter().collect();
    orphans.sort_by(|a, b| cmp_utf16(a, b));

    AgentTree {
        agents,
        roots,
        orphans,
    }
}

/// Depth-first walk of a forest, parents before children.
pub fn walk_agent_tree(roots: &[AgentNode], visit: &mut dyn FnMut(&AgentNode, usize)) {
    fn walk(nodes: &[AgentNode], depth: usize, visit: &mut dyn FnMut(&AgentNode, usize)) {
        for node in nodes {
            visit(node, depth);
            walk(&node.children, depth + 1, visit);
        }
    }
    walk(roots, 0, visit);
}

#[cfg(test)]
mod tests {
    //! `packages/core/test/agent-tree.test.ts` (the fixture test is in
    //! `tests/subagent_meta.rs`) and the five tree tests of `agent-done.test.ts`, under the
    //! same names.

    use super::*;
    use crate::model::AgentDoneSignal;

    const SESSION: &str = "00000000-0000-4000-8000-000000000005";
    const NOW: f64 = 1_788_800_000_000.0;

    fn meta(id: &str) -> AgentMeta {
        AgentMeta {
            id: id.into(),
            agent_type: Some("general-purpose".into()),
            model: Some("opus".into()),
            spawn_depth: Some(1.0),
            ..AgentMeta::default()
        }
    }

    fn child(id: &str, parent: &str, depth: f64) -> AgentMeta {
        AgentMeta {
            parent_agent_id: Some(parent.into()),
            spawn_depth: Some(depth),
            ..meta(id)
        }
    }

    fn tree(metas: &[AgentMeta]) -> AgentTree {
        tree_with(metas, &HashMap::new(), &HashMap::new(), |o| o)
    }

    fn tree_with(
        metas: &[AgentMeta],
        activity: &HashMap<String, AgentActivity>,
        bridges: &HashMap<String, AgentBridge>,
        tweak: impl FnOnce(BuildAgentTreeOptions<'_>) -> BuildAgentTreeOptions<'_>,
    ) -> AgentTree {
        build_agent_tree(&tweak(BuildAgentTreeOptions {
            session_id: SESSION,
            metas,
            activity,
            bridges,
            now: NOW,
            running_window_ms: None,
            quiet_ms: None,
            session_gone: false,
            omit_description: false,
        }))
    }

    fn by_id(tree: &AgentTree, id: &str) -> Agent {
        tree.agents.iter().find(|a| a.id == id).cloned().unwrap()
    }

    fn count(roots: &[AgentNode]) -> usize {
        let mut n = 0;
        walk_agent_tree(roots, &mut |_, _| n += 1);
        n
    }

    #[test]
    fn a_dangling_parent_attaches_to_the_session_root_and_is_flagged_never_thrown() {
        let tree = tree(&[
            meta("a0000000000000001"),
            child("a0000000000000002", "a0000000000000099", 2.0),
        ]);
        assert_eq!(tree.orphans, ["a0000000000000002"]);
        assert_eq!(tree.roots.len(), 2);
        let orphan = by_id(&tree, "a0000000000000002");
        assert_eq!(orphan.orphan, Some(true));
        assert_eq!(orphan.parent_agent_id.as_deref(), Some("a0000000000000099"));
        assert_eq!(orphan.spawn_depth, 2.0);
    }

    #[test]
    fn a_self_parent_and_a_loop_are_broken_instead_of_hanging_the_builder() {
        let self_parent = tree(&[child("a0000000000000001", "a0000000000000001", 1.0)]);
        assert_eq!(self_parent.orphans, ["a0000000000000001"]);
        assert_eq!(self_parent.roots.len(), 1);

        let looped = tree(&[
            child("a0000000000000001", "a0000000000000002", 2.0),
            child("a0000000000000002", "a0000000000000001", 2.0),
        ]);
        assert!(!looped.orphans.is_empty());
        assert_eq!(looped.agents.len(), 2);
        assert_eq!(count(&looped.roots), 2, "both reachable exactly once");
    }

    #[test]
    fn depth_comes_from_the_file_and_is_computed_only_when_the_file_has_none() {
        let written = tree(&[meta("a1"), child("a2", "a1", 7.0)]);
        assert_eq!(by_id(&written, "a2").spawn_depth, 7.0);

        let bare = |id: &str, parent: Option<&str>| AgentMeta {
            id: id.into(),
            agent_type: Some("general-purpose".into()),
            parent_agent_id: parent.map(str::to_owned),
            ..AgentMeta::default()
        };
        let computed = tree(&[
            bare("a1", None),
            bare("a2", Some("a1")),
            bare("a3", Some("a2")),
        ]);
        assert_eq!(
            computed
                .agents
                .iter()
                .map(|a| (a.id.as_str(), a.spawn_depth))
                .collect::<Vec<_>>(),
            [("a1", 1.0), ("a2", 2.0), ("a3", 3.0)]
        );
    }

    #[test]
    fn the_bridge_gives_the_full_model_id_while_meta_json_keeps_the_shortcut() {
        let bridges = HashMap::from([
            (
                "a0000000000000005".to_owned(),
                AgentBridge {
                    model_id: Some("claude-haiku-4-5-20251001".into()),
                    ..AgentBridge::default()
                },
            ),
            (
                "a0000000000000006".to_owned(),
                AgentBridge {
                    model_id: Some("claude-opus-5[1m]".into()),
                    duration_ms: Some(91_000.0),
                    completed: true,
                    status: None,
                },
            ),
        ]);
        let tree = tree_with(
            &[
                AgentMeta {
                    agent_type: Some("claude-code-guide".into()),
                    model: None,
                    ..meta("a0000000000000005")
                },
                meta("a0000000000000006"),
                meta("a0000000000000007"),
            ],
            &HashMap::new(),
            &bridges,
            |o| o,
        );
        assert_eq!(by_id(&tree, "a0000000000000005").model, None);
        assert_eq!(
            by_id(&tree, "a0000000000000005").model_id.as_deref(),
            Some("claude-haiku-4-5-20251001")
        );
        assert_eq!(
            by_id(&tree, "a0000000000000006").model.as_deref(),
            Some("opus")
        );
        assert_eq!(
            by_id(&tree, "a0000000000000006").model_id.as_deref(),
            Some("claude-opus-5[1m]")
        );
        assert_eq!(
            by_id(&tree, "a0000000000000006").duration_ms,
            Some(91_000.0)
        );
        assert_eq!(by_id(&tree, "a0000000000000007").model_id, None);
    }

    #[test]
    fn running_is_decided_by_the_age_of_the_last_transcript_write_and_never_guessed() {
        let tokens = SessionTokens {
            input: Some(1.0),
            output: Some(2.0),
            cache_read: Some(3.0),
            cache_write: Some(4.0),
        };
        let activity = HashMap::from([
            (
                "a1".to_owned(),
                AgentActivity {
                    last_write_at: Some(NOW - 1_000.0),
                    tokens: Some(tokens),
                    ..AgentActivity::default()
                },
            ),
            (
                "a2".to_owned(),
                AgentActivity {
                    last_write_at: Some(NOW - 600_000.0),
                    ..AgentActivity::default()
                },
            ),
        ]);
        let tree = tree_with(
            &[meta("a1"), meta("a2"), meta("a3")],
            &activity,
            &HashMap::new(),
            |o| BuildAgentTreeOptions {
                running_window_ms: Some(30_000.0),
                ..o
            },
        );
        assert_eq!(by_id(&tree, "a1").state, AgentState::Running);
        assert_eq!(by_id(&tree, "a1").write_age_ms, Some(1_000.0));
        assert_eq!(by_id(&tree, "a1").tokens, Some(tokens));
        assert_eq!(by_id(&tree, "a2").state, AgentState::Unknown);
        assert_eq!(by_id(&tree, "a3").state, AgentState::Unknown);
        assert_eq!(by_id(&tree, "a3").tokens, None);
    }

    #[test]
    fn an_empty_session_has_an_empty_tree_not_an_error() {
        assert_eq!(tree(&[]), AgentTree::default());
    }

    // The five tree tests of `agent-done.test.ts`.

    fn done_meta(id: &str, parent: Option<&str>) -> AgentMeta {
        match parent {
            None => AgentMeta {
                id: id.into(),
                agent_type: Some("general-purpose".into()),
                spawn_depth: Some(1.0),
                ..AgentMeta::default()
            },
            Some(parent) => AgentMeta {
                id: id.into(),
                agent_type: Some("Explore".into()),
                spawn_depth: Some(2.0),
                parent_agent_id: Some(parent.into()),
                ..AgentMeta::default()
            },
        }
    }

    fn activity(entries: &[(&str, AgentActivity)]) -> HashMap<String, AgentActivity> {
        entries
            .iter()
            .map(|(id, a)| ((*id).to_owned(), a.clone()))
            .collect()
    }

    fn act(write: f64, event: Option<f64>, line: Option<LastLineType>) -> AgentActivity {
        AgentActivity {
            last_write_at: Some(NOW - write),
            last_event_at: event.map(|e| NOW - e),
            last_line_type: line,
            ..AgentActivity::default()
        }
    }

    #[test]
    fn the_tree_marks_an_agent_done_when_its_parent_wrote_the_tool_result() {
        let tree = tree_with(
            &[done_meta("a1", None), done_meta("a2", None)],
            &activity(&[
                ("a1", act(1000.0, Some(1200.0), Some(LastLineType::User))),
                ("a2", act(1000.0, Some(1100.0), Some(LastLineType::User))),
            ]),
            &HashMap::from([(
                "a1".to_owned(),
                AgentBridge {
                    model_id: Some("claude-opus-5[1m]".into()),
                    completed: true,
                    ..AgentBridge::default()
                },
            )]),
            |o| o,
        );
        assert_eq!(by_id(&tree, "a1").state, AgentState::Done);
        assert_eq!(
            by_id(&tree, "a1").done_signal,
            Some(AgentDoneSignal::ParentResult)
        );
        assert_eq!(by_id(&tree, "a1").ended_at, Some(NOW - 1200.0));
        assert_eq!(by_id(&tree, "a2").state, AgentState::Running);
        assert_eq!(by_id(&tree, "a2").done_signal, None);
        assert_eq!(
            by_id(&tree, "a2").ended_at,
            None,
            "endedAt belongs to done agents alone"
        );
    }

    #[test]
    fn an_asynchronous_launch_bridge_does_not_end_a_subagent_that_is_still_writing() {
        let tree = tree_with(
            &[done_meta("a1", None)],
            &activity(&[("a1", act(124.0, Some(200.0), Some(LastLineType::User)))]),
            &HashMap::from([(
                "a1".to_owned(),
                AgentBridge {
                    model_id: Some("claude-opus-5[1m]".into()),
                    completed: false,
                    status: Some("async_launched".into()),
                    duration_ms: None,
                },
            )]),
            |o| o,
        );
        let agent = &tree.agents[0];
        assert_eq!(agent.state, AgentState::Running);
        assert_eq!(agent.done_signal, None);
        assert_eq!(agent.model_id.as_deref(), Some("claude-opus-5[1m]"));
    }

    #[test]
    fn the_tree_fades_every_agent_when_the_session_is_gone() {
        let tree = tree_with(
            &[done_meta("a1", None), done_meta("a2", Some("a1"))],
            &activity(&[("a1", act(500.0, None, Some(LastLineType::User)))]),
            &HashMap::new(),
            |o| BuildAgentTreeOptions {
                session_gone: true,
                ..o
            },
        );
        assert_eq!(
            tree.agents
                .iter()
                .map(|a| (a.state, a.done_signal))
                .collect::<Vec<_>>(),
            [
                (AgentState::Done, Some(AgentDoneSignal::SessionGone)),
                (AgentState::Done, Some(AgentDoneSignal::SessionGone)),
            ]
        );
    }

    #[test]
    fn a_done_agent_carries_a_duration_from_the_tool_result_when_there_is_one() {
        let span = |line: Option<LastLineType>, pending: Option<bool>| AgentActivity {
            started_at: Some(NOW - 900_000.0),
            last_event_at: Some(NOW - 180_000.0),
            last_write_at: Some(NOW - 180_000.0),
            last_line_type: line,
            pending_tool_use: pending,
            ..AgentActivity::default()
        };
        let tree = tree_with(
            &[done_meta("a1", None), done_meta("a2", None)],
            &activity(&[
                ("a1", span(None, None)),
                ("a2", span(Some(LastLineType::Assistant), Some(false))),
            ]),
            &HashMap::from([(
                "a1".to_owned(),
                AgentBridge {
                    duration_ms: Some(723_000.0),
                    completed: true,
                    ..AgentBridge::default()
                },
            )]),
            |o| o,
        );
        assert_eq!(by_id(&tree, "a1").duration_ms, Some(723_000.0));
        assert_eq!(by_id(&tree, "a2").duration_ms, Some(720_000.0));
        assert_eq!(
            by_id(&tree, "a2").done_signal,
            Some(AgentDoneSignal::QuietTurn)
        );
    }

    #[test]
    fn the_guard_window_is_configurable_and_shortening_it_does_not_change_the_order() {
        let activity = activity(&[(
            "a1",
            AgentActivity {
                last_write_at: Some(NOW - 40_000.0),
                last_event_at: Some(NOW - 40_000.0),
                last_line_type: Some(LastLineType::Assistant),
                pending_tool_use: Some(false),
                ..AgentActivity::default()
            },
        )]);
        let metas = [done_meta("a1", None)];
        let default = tree_with(&metas, &activity, &HashMap::new(), |o| o);
        assert_eq!(default.agents[0].state, AgentState::Unknown);
        let short = tree_with(&metas, &activity, &HashMap::new(), |o| {
            BuildAgentTreeOptions {
                quiet_ms: Some(1000.0),
                ..o
            }
        });
        assert_eq!(short.agents[0].state, AgentState::Done);
    }

    // Beyond the TypeScript suite.

    #[test]
    fn a_node_outside_a_loop_that_walks_into_one_is_cut_where_the_typescript_cut_it() {
        // C -> A -> B -> A: walking from C meets A twice, so C's own link is the one cut,
        // then A's. B keeps its parent.
        let tree = tree(&[
            child("c", "a", 2.0),
            child("a", "b", 2.0),
            child("b", "a", 2.0),
        ]);
        assert_eq!(tree.orphans, ["a", "c"]);
        assert_eq!(by_id(&tree, "b").parent_agent_id.as_deref(), Some("a"));
        assert_eq!(count(&tree.roots), 3);
    }
}
