//! What the join's tests share: a registry over a temporary sessions directory, a join over
//! it with fake trees, and a pump that moves the registry's changes and the trees' snapshots
//! into the join on the test's own thread.
//!
//! The TypeScript tests awaited `state.start()` and `registry.refresh()` and then asserted;
//! here every step is a plain call and [`Harness::pump`] hands the join what the readers
//! said, so nothing waits on a timer.

#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use nazar_core::claude_agents::{AgentsRunResult, AgentsRunner};
use nazar_core::codex_rollout::SharedCodexSessions;
use nazar_core::limits_file::LimitsScan;
use nazar_core::model::{Agent, AgentNode, AgentState, SessionEnded};
use nazar_core::poll::ManualClock;
use nazar_core::project_settings::ProjectStatusLineProbe;
use nazar_core::project_slug::Platform;
use nazar_core::session_registry::{SessionChange, SessionRegistry, SessionRegistryOptions};
use nazar_core::session_tree::SessionTreeSnapshot;
use nazar_core::state::{
    CreateTree, NazarState, NazarStateOptions, StartedTree, StateSources, TreeLink, TreeSink,
};
use nazar_core::statusline_captures::CaptureScan;
use nazar_core::transcript_stats::TokenTotals;

use super::TempDir;

/// The tests' "now".
pub const NOW: f64 = 1_788_756_000_000.0;

/// A session file as Claude Code writes it, for `pid` and `session_id`.
pub fn session_file(pid: u32, session_id: &str) -> serde_json::Value {
    serde_json::json!({
        "pid": pid,
        "sessionId": session_id,
        "cwd": "C:/proj/nazar",
        "kind": "interactive",
        "name": format!("session-{pid}"),
        "status": "busy",
        "startedAt": NOW - 120_000.0,
        "updatedAt": NOW - 5_000.0,
        "statusUpdatedAt": NOW - 5_000.0,
        "version": "2.1.263",
    })
}

/// Write `<dir>/<pid>.json`.
pub fn write_session(dir: &TempDir, pid: u32, body: &serde_json::Value) {
    std::fs::write(dir.join(&format!("{pid}.json")), body.to_string()).expect("a session file");
}

/// `agent(id)` of the TypeScript tests.
pub fn agent(id: &str) -> Agent {
    Agent {
        id: id.to_owned(),
        session_id: "s".to_owned(),
        spawn_depth: 1.0,
        agent_type: "general-purpose".to_owned(),
        state: AgentState::Running,
        tokens: Some(nazar_core::model::SessionTokens {
            input: Some(10.0),
            output: Some(20.0),
            cache_read: Some(30.0),
            cache_write: Some(40.0),
        }),
        ..Agent::default()
    }
}

fn totals(input: f64, output: f64, cache_read: f64, cache_write: f64) -> TokenTotals {
    TokenTotals {
        input,
        output,
        cache_read,
        cache_write,
    }
}

/// `treeSnapshot(sessionId)` of `state.test.ts`: one running agent, effort `high`, last
/// written three seconds before [`NOW`].
pub fn tree_snapshot(session_id: &str) -> SessionTreeSnapshot {
    let one = agent("agent-a0000000000000001");
    SessionTreeSnapshot {
        session_id: session_id.to_owned(),
        tokens: Some(totals(1.0, 2.0, 3.0, 4.0)),
        tree_tokens: Some(totals(11.0, 22.0, 33.0, 44.0)),
        model: Some("claude-opus-5[1m]".to_owned()),
        effort: Some("high".to_owned()),
        current_tool: Some("Grep".to_owned()),
        task: None,
        tool_calls: Some(7),
        started_at: Some(NOW - 60_000.0),
        last_write_at: Some(NOW - 3_000.0),
        write_age_ms: Some(3_000.0),
        agents: vec![one.clone()],
        roots: vec![AgentNode {
            agent: one,
            children: Vec::new(),
        }],
        orphans: Vec::new(),
        workflow_runs: Vec::new(),
        dedupe_fallbacks: 0,
        warnings: 0,
        bytes_read: 512,
        files_tailed: 2,
    }
}

/// A fake tree: remembers whether it was stopped and what it was last told.
#[derive(Debug, Default)]
pub struct FakeTree {
    pub stopped: AtomicBool,
    pub gone: Mutex<Option<bool>>,
    pub sink: Mutex<Option<TreeSink>>,
}

struct FakeLink(Arc<FakeTree>);

impl TreeLink for FakeLink {
    fn set_session_gone(&self, gone: bool) {
        *self.0.gone.lock().unwrap() = Some(gone);
    }
}

impl Drop for FakeLink {
    fn drop(&mut self) {
        self.0.stopped.store(true, Ordering::SeqCst);
    }
}

/// Trees that answer `snapshot(id)` and read nothing; every tree built is kept in `created`.
pub fn fake_trees(
    snapshot: impl Fn(&str) -> SessionTreeSnapshot + Send + 'static,
) -> (CreateTree, Arc<Mutex<Vec<Arc<FakeTree>>>>) {
    let created: Arc<Mutex<Vec<Arc<FakeTree>>>> = Arc::default();
    let list = Arc::clone(&created);
    let factory: CreateTree = Box::new(move |session, _project_dir, sink| {
        let tree = Arc::new(FakeTree::default());
        *tree.sink.lock().unwrap() = Some(sink);
        list.lock().unwrap().push(Arc::clone(&tree));
        Some(StartedTree {
            link: Box::new(FakeLink(tree)),
            first: Some(snapshot(&session.id)),
        })
    });
    (factory, created)
}

/// No tree for anybody, counting the calls.
pub fn no_trees() -> (CreateTree, Arc<Mutex<u32>>) {
    let calls: Arc<Mutex<u32>> = Arc::default();
    let count = Arc::clone(&calls);
    (
        Box::new(move |_, _, _| {
            *count.lock().unwrap() += 1;
            None
        }),
        calls,
    )
}

/// A gate command that succeeds with nothing listed.
pub fn agents_ok() -> AgentsRunner {
    Box::new(|| AgentsRunResult {
        ok: true,
        entries: Vec::new(),
        duration_ms: 1.0,
        error: None,
    })
}

/// Which optional sources a join is built with.
#[derive(Default)]
pub struct Sources {
    pub captures: Option<CaptureScan>,
    pub limits: Option<LimitsScan>,
    pub codex: Option<SharedCodexSessions>,
    pub status_lines: Option<Arc<ProjectStatusLineProbe>>,
}

/// A registry, the join over it, and the registry's change channel.
pub struct Harness {
    pub registry: SessionRegistry,
    pub changes: Receiver<SessionChange>,
    pub state: NazarState,
    pub clock: Arc<ManualClock>,
}

impl Harness {
    /// A registry over `sessions_dir` that runs no watch and calls `agents` (or nothing) at
    /// its gate, and a join over it with `sources` and `create_tree`.
    pub fn new(
        sessions_dir: PathBuf,
        is_alive: impl Fn(u32) -> bool + Send + Sync + 'static,
        agents: Option<AgentsRunner>,
        sources: Sources,
        create_tree: CreateTree,
    ) -> Harness {
        let mut options = SessionRegistryOptions::new(sessions_dir, agents);
        options.watch = false;
        options.is_alive = Box::new(is_alive);
        let mut registry = SessionRegistry::new(options);
        let changes = registry.subscribe();
        let clock = Arc::new(ManualClock::new(NOW));
        let state = NazarState::new(NazarStateOptions {
            sources: StateSources {
                registry: registry.view(),
                captures: sources.captures.map(|scan| Arc::new(Mutex::new(scan))),
                limits: sources.limits.map(|scan| Arc::new(Mutex::new(scan))),
                codex: sources.codex,
                status_lines: sources.status_lines,
            },
            projects_dir: std::env::temp_dir().join("nazar-never-read"),
            platform: Platform::current(),
            create_tree,
            clock: clock.clone(),
        });
        Harness {
            registry,
            changes,
            state,
            clock,
        }
    }

    /// `await state.start()`: the registry's start pass (a gate), then the join.
    pub fn start(&mut self) -> Vec<SessionEnded> {
        self.registry.gate(NOW);
        self.state.start();
        self.pump()
    }

    /// Hand the join everything the registry and the trees have said, in order.
    pub fn pump(&mut self) -> Vec<SessionEnded> {
        let mut ended = Vec::new();
        while let Ok(change) = self.changes.try_recv() {
            ended.extend(self.state.on_registry_change(&change));
        }
        ended.extend(self.state.drain());
        ended
    }

    /// `await state.registry.refresh()`.
    pub fn refresh(&mut self) -> Vec<SessionEnded> {
        self.registry.refresh_files(NOW);
        self.pump()
    }

    /// `await state.registry.gate()`.
    pub fn gate(&mut self) -> Vec<SessionEnded> {
        self.registry.gate(NOW);
        self.pump()
    }
}
