//! The directory half of `packages/core/test/subagent-meta.test.ts` and the fixture test of
//! `agent-tree.test.ts`, under the same names. The shipped fixtures are the real directory
//! shape; temporary directories cover the shapes never observed, workflow runs above all.

mod support;

use std::collections::HashMap;
use std::fs;

use nazar_core::agent_tree::{BuildAgentTreeOptions, build_agent_tree, walk_agent_tree};
use nazar_core::subagent_meta::read_subagents_dir;
use support::{TempDir, fixtures_dir};

const META: &str = r#"{"agentType":"general-purpose","model":"opus","parentAgentId":"a0000000000000001","spawnDepth":2,"toolUseId":"toolu_000000000000000000000002","description":"task placeholder"}"#;

#[test]
fn the_fixture_directory_reads_back_as_seven_agents_and_one_transcript() {
    let scan = read_subagents_dir(&fixtures_dir().join("subagents"));
    assert!(!scan.missing_directory);
    assert_eq!(scan.warnings, 0);
    assert_eq!(scan.metas.len(), 7);
    assert_eq!(
        scan.transcripts
            .iter()
            .map(|entry| entry.agent_id.as_str())
            .collect::<Vec<_>>(),
        ["a0000000000000006"],
        "parent-slice.jsonl is not an agent transcript"
    );
    assert!(scan.workflow_runs.is_empty());

    let by_id = |id: &str| scan.metas.iter().find(|meta| meta.id == id).unwrap();
    assert_eq!(
        by_id("a0000000000000001").parent_agent_id,
        None,
        "a root writes no parent"
    );
    assert_eq!(by_id("a0000000000000001").spawn_depth, Some(1.0));
    assert_eq!(
        by_id("a0000000000000003").parent_agent_id.as_deref(),
        Some("a0000000000000002")
    );
    assert_eq!(by_id("a0000000000000003").spawn_depth, Some(3.0));
    assert_eq!(
        by_id("a0000000000000005").model,
        None,
        "a guide agent omits model"
    );
    assert_eq!(
        by_id("a0000000000000005").agent_type.as_deref(),
        Some("claude-code-guide")
    );
    assert_eq!(
        by_id("a0000000000000007").agent_type.as_deref(),
        Some("Explore")
    );
}

#[test]
fn a_missing_directory_is_the_normal_state_of_a_session_with_no_subagent() {
    let scan = read_subagents_dir(&std::env::temp_dir().join("nazar-subagents-absent-4676"));
    assert!(scan.missing_directory);
    assert_eq!(scan.warnings, 0);
    assert!(scan.metas.is_empty());
}

#[test]
fn a_malformed_meta_file_is_counted_and_skipped_the_rest_still_read() {
    let dir = TempDir::new("subagents");
    fs::write(dir.join("agent-a0000000000000001.meta.json"), META).unwrap();
    fs::write(dir.join("agent-a0000000000000002.meta.json"), "{ not json").unwrap();
    fs::write(
        dir.join("agent-a0000000000000001.jsonl"),
        "{\"type\":\"user\"}\n",
    )
    .unwrap();
    fs::write(dir.join("notes.txt"), "ignored").unwrap();

    let scan = read_subagents_dir(dir.path());
    assert_eq!(scan.warnings, 1);
    assert_eq!(scan.metas.len(), 1);
    assert_eq!(scan.transcripts.len(), 1);
}

#[test]
fn workflow_runs_are_listed_and_their_agents_tagged_with_the_run_id() {
    let dir = TempDir::new("subagents");
    fs::write(dir.join("agent-a0000000000000001.meta.json"), META).unwrap();
    let run_a = dir.path().join("workflows").join("run-0001");
    let run_b = dir.path().join("workflows").join("run-0002");
    fs::create_dir_all(&run_a).unwrap();
    fs::create_dir_all(&run_b).unwrap();
    fs::write(run_a.join("agent-a0000000000000009.meta.json"), META).unwrap();
    fs::write(
        run_a.join("agent-a0000000000000009.jsonl"),
        "{\"type\":\"user\"}\n",
    )
    .unwrap();

    let scan = read_subagents_dir(dir.path());
    assert_eq!(scan.metas.len(), 2);
    let run_of = |id: &str| {
        scan.metas
            .iter()
            .find(|meta| meta.id == id)
            .and_then(|meta| meta.workflow_run_id.clone())
    };
    assert_eq!(run_of("a0000000000000009").as_deref(), Some("run-0001"));
    assert_eq!(run_of("a0000000000000001"), None);
    assert_eq!(
        scan.transcripts[0].workflow_run_id.as_deref(),
        Some("run-0001")
    );
    // A run with no meta file is still surfaced as a group.
    assert_eq!(
        scan.workflow_runs
            .iter()
            .map(|run| (run.run_id.as_str(), run.agent_ids.clone()))
            .collect::<Vec<_>>(),
        [
            ("run-0001", vec!["a0000000000000009".to_owned()]),
            ("run-0002", vec![])
        ]
    );
}

/// `agent-tree.test.ts`.
#[test]
fn the_fixture_chain_renders_as_depth_1_to_3_with_two_siblings_at_the_bottom() {
    const SESSION: &str = "00000000-0000-4000-8000-000000000005";
    let scan = read_subagents_dir(&fixtures_dir().join("subagents"));
    let tree = build_agent_tree(&BuildAgentTreeOptions {
        session_id: SESSION,
        metas: &scan.metas,
        activity: &HashMap::new(),
        bridges: &HashMap::new(),
        now: 1_788_800_000_000.0,
        running_window_ms: None,
        quiet_ms: None,
        session_gone: false,
        omit_description: false,
    });

    assert!(tree.orphans.is_empty());
    assert_eq!(tree.agents.len(), 7);
    assert_eq!(
        tree.roots.len(),
        4,
        "one chain root plus three standalone agents"
    );
    let mut depths = Vec::new();
    walk_agent_tree(&tree.roots, &mut |node, depth| {
        depths.push((node.agent.id.clone(), depth));
    });
    assert_eq!(depths.len(), 7, "every agent is reachable from a root");

    let chain = tree
        .roots
        .iter()
        .find(|node| node.agent.id == "a0000000000000001")
        .unwrap();
    assert_eq!(chain.agent.spawn_depth, 1.0);
    assert_eq!(chain.children.len(), 1);
    let middle = &chain.children[0];
    assert_eq!(middle.agent.id, "a0000000000000002");
    assert_eq!(middle.agent.spawn_depth, 2.0);
    assert_eq!(
        middle.agent.parent_agent_id.as_deref(),
        Some("a0000000000000001")
    );
    assert_eq!(
        middle
            .children
            .iter()
            .map(|node| (node.agent.id.as_str(), node.agent.spawn_depth))
            .collect::<Vec<_>>(),
        [("a0000000000000003", 3.0), ("a0000000000000004", 3.0)]
    );
    assert_eq!(chain.agent.session_id, SESSION);
    assert_eq!(chain.agent.description.as_deref(), Some("task placeholder"));
}
