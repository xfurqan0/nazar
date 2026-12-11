//! What is remembered between runs (N-WP28): each canvas tab's arrangement of terminals.
//!
//! ```text
//!   panes ── pane_arrange {generation, tabs: [{tab, manual, tree of terminal ids}]}
//!              └─▶ nazar_shell::arrangement::read_proposal ──▶ merge ──▶ desktop.json
//!         ── pane_restore {generation, tab} ──▶ {manual, tree of slots} | null
//!         ── pane_open {slot, …} ──▶ the stored folder, a plain shell, never an agent
//!   canvas ── set_tabs ──▶ canvas_tabs ──▶ prune (only once the canvas has said, this run)
//!   quit ──▶ flush
//! ```
//!
//! **What is stored** is the tree, its ratios, whether a hand set a size, and each leaf's
//! folder — the folder the shell resolved when it spawned that terminal's shell, recorded
//! with the terminal (`panes.rs`), never one the page names. `desktop.json`'s
//! `panesArrangement` (`config.rs`).
//!
//! **When it is written.** Whenever the panes page proposes a tree after a change that is
//! finished: a terminal opened or closed, a drag let go, a swap, *even out*, a tab the canvas
//! removed. Never during a drag: the page proposes only at a gesture's end. Each write is the
//! whole file, atomically, as every write of it is; one that fails is kept in memory and
//! written by the next, or at quit ([`flush`]).
//!
//! **When it comes back.** Only when the grid is actually on screen — the module on, the
//! view split or grid, the window shown ([`crate::switches::grid_shown`]) — and per tab, the
//! first time the page shows that tab in this page's life ([`pane_restore`]). Never at a
//! start in the tray, never behind the canvas. A restored terminal is a fresh, plain shell in
//! its folder, or at home when the folder is gone: **never an agent, whatever the switch
//! says, and nothing is typed into it** — a program that starts agents by itself is a
//! launcher (`docs/PANES.md`, answer 2). The terminal cap holds: past it a slot opens nothing.
//!
//! **A page's life is a generation** (`nazar_shell::panes::TerminalTable`): a reload, or the
//! module going off and on, starts another. What this page has restored or opened into, and
//! the slots it was handed, belong to its generation and are forgotten with it — the stored
//! arrangement is not, so the next page brings it back the same way.
//!
//! **Only what the page has taken up is its to change.** A tab not shown yet in this
//! generation keeps what the last run left, whatever the page proposes; so a hidden start, a
//! canvas view, a reload and a tab nobody has opened lose nothing. A tab the canvas no longer
//! has is not restored, and is forgotten once the canvas has said which tabs it has in this
//! run — a canvas that has not loaded yet has said nothing, and is not taken to have removed
//! them all. Turning the module off keeps everything.
//!
//! **Nothing here is printed but counts**: no folder, no tab id, no name.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use nazar_shell::arrangement::{
    self, MAX_DEPTH, MAX_TABS, NODE_BUDGET, Node, RawArrangement, RawNode, RawTab, Stored,
};
use nazar_shell::panes::WorkingDirectory;
use serde::Serialize;
use serde_json::{Map, Value, json};
use tauri::{AppHandle, Manager, Webview};

use crate::panes::Terminals;
use crate::switches;

/// The stored form's version, for the day its shape changes. Read as this shape whatever it
/// says, for now — the same rule as the page's `StoredPaneTab.v`.
const VERSION: u64 = 1;

/* ------------------------------------------------------------------ *
 * JSON, walked as untrusted input
 * ------------------------------------------------------------------ */

/// A tree as JSON, into the raw form `nazar_shell::arrangement` judges. `leaf_key` is the
/// field a leaf carries its payload in: `folder` on disk, `id` from the page. `None` once
/// `budget` nodes have been walked: past that the input is not one this shell wrote.
fn raw_node(value: &Value, leaf_key: &str, depth: usize, budget: &mut usize) -> Option<RawNode> {
    if *budget == 0 {
        return None;
    }
    *budget -= 1;
    if depth > MAX_DEPTH {
        return Some(RawNode::Invalid);
    }
    let Some(object) = value.as_object() else {
        return Some(RawNode::Invalid);
    };
    match object.get("kind").and_then(Value::as_str) {
        Some("leaf") => Some(RawNode::Leaf(
            object
                .get(leaf_key)
                .and_then(Value::as_str)
                .map(str::to_owned),
        )),
        Some("split") => {
            let Some(list) = object.get("children").and_then(Value::as_array) else {
                return Some(RawNode::Invalid);
            };
            let ratios = object
                .get("ratios")
                .and_then(Value::as_array)
                .and_then(|ratios| ratios.iter().map(Value::as_f64).collect::<Option<Vec<_>>>());
            let mut children = Vec::with_capacity(list.len().min(64));
            for child in list {
                children.push(raw_node(child, leaf_key, depth + 1, budget)?);
            }
            Some(RawNode::Split {
                dir: object.get("dir").and_then(Value::as_str).map(str::to_owned),
                ratios,
                children,
            })
        }
        _ => Some(RawNode::Invalid),
    }
}

/// `desktop.json`'s `panesArrangement`, as `nazar_shell::arrangement::read_stored` takes it.
#[must_use]
pub fn raw_arrangement(value: &Value) -> RawArrangement {
    let Some(tabs) = value.get("tabs").and_then(Value::as_object) else {
        return RawArrangement::Absent;
    };
    if tabs.len() > MAX_TABS {
        return RawArrangement::Oversized;
    }
    let mut budget = NODE_BUDGET;
    let mut read = Vec::with_capacity(tabs.len());
    for (id, tab) in tabs {
        let tree = match tab.get("tree") {
            Some(tree) => match raw_node(tree, "folder", 0, &mut budget) {
                Some(raw) => Some(raw),
                None => return RawArrangement::Oversized,
            },
            None => None,
        };
        read.push(RawTab {
            id: id.clone(),
            manual: tab.get("manual") == Some(&Value::Bool(true)),
            tree,
        });
    }
    RawArrangement::Tabs(read)
}

fn node_value<L>(node: &Node<L>, leaf: &dyn Fn(&L) -> (&'static str, Value)) -> Value {
    match node {
        Node::Leaf(value) => {
            let (key, payload) = leaf(value);
            let mut object = Map::new();
            object.insert("kind".into(), "leaf".into());
            object.insert(key.into(), payload);
            Value::Object(object)
        }
        Node::Split {
            dir,
            children,
            ratios,
        } => json!({
            "kind": "split",
            "dir": dir.as_str(),
            "ratios": ratios,
            "children": children.iter().map(|child| node_value(child, leaf)).collect::<Vec<_>>(),
        }),
    }
}

/// The stored arrangement as `desktop.json` carries it.
#[must_use]
pub fn arrangement_value(stored: &Stored) -> Value {
    let tabs: Map<String, Value> = stored
        .iter()
        .map(|(id, tab)| {
            (
                id.clone(),
                json!({
                    "manual": tab.manual,
                    "tree": node_value(&tab.tree, &|folder: &String| ("folder", Value::from(folder.as_str()))),
                }),
            )
        })
        .collect();
    json!({ "v": VERSION, "tabs": tabs })
}

/* ------------------------------------------------------------------ *
 * This page's life
 * ------------------------------------------------------------------ */

/// A slot handed to the page by a restore: the tab it is for and its stored folder.
#[derive(Debug, Clone)]
struct Slot {
    tab: String,
    folder: String,
}

/// What belongs to the page that is loaded now, and what belongs to the run.
#[derive(Default)]
pub struct Memory {
    inner: Mutex<Inner>,
    /// A change the last write could not take to disk.
    unsaved: AtomicBool,
}

#[derive(Default)]
struct Inner {
    /// The page generation everything below belongs to.
    generation: u64,
    /// Tabs this page has been handed a restore for.
    restored: BTreeSet<String>,
    /// Tabs this page may change: restored, or opened into.
    taken: BTreeSet<String>,
    slots: BTreeMap<u32, Slot>,
    next_slot: u32,
}

impl Inner {
    /// Forget a page that has gone.
    fn at(&mut self, generation: u64) -> &mut Inner {
        if self.generation != generation {
            self.generation = generation;
            self.restored.clear();
            self.taken.clear();
            self.slots.clear();
        }
        self
    }
}

fn generation(app: &AppHandle) -> u64 {
    app.try_state::<Terminals>()
        .map_or(u64::MAX, |terminals| terminals.generation())
}

fn stored(app: &AppHandle) -> Stored {
    crate::with_config(app, |config| config.panes_arrangement.clone()).unwrap_or_default()
}

/// Change the stored arrangement and write it. The change is kept even when the write fails:
/// the next write, or the one at quit, takes it to disk.
fn change(app: &AppHandle, what: impl FnOnce(&mut Stored) -> bool) -> bool {
    let unsaved = |value: bool| {
        if let Some(memory) = app.try_state::<Memory>() {
            memory.unsaved.store(value, Ordering::SeqCst);
        }
    };
    match crate::with_config(app, |config| config.change_arrangement(what)) {
        Some(Ok(changed)) => {
            if changed {
                unsaved(false);
            }
            changed
        }
        Some(Err(_)) => {
            unsaved(true);
            if cfg!(debug_assertions) {
                eprintln!(
                    "nazar-desktop: the arrangement could not be written; it is kept for the next write"
                );
            }
            true
        }
        None => false,
    }
}

/// N-WP28: a terminal is opening in tab `tab` for this page, not from a restore: the page has
/// taken the tab up, and what it proposes for it from now on is kept.
pub fn opened_into(app: &AppHandle, generation: u64, tab: &str) {
    if let Some(memory) = app.try_state::<Memory>()
        && let Ok(mut inner) = memory.inner.lock()
        && arrangement::valid_tab_id(tab)
    {
        inner.at(generation).taken.insert(tab.to_owned());
    }
}

/// A slot handed out by a restore, taken once: its tab and its stored folder, resolved on
/// this machine now — home, saying so, when the folder has gone.
pub fn take_slot(
    app: &AppHandle,
    generation: u64,
    slot: u32,
) -> Result<(String, WorkingDirectory), String> {
    let found = app
        .try_state::<Memory>()
        .and_then(|memory| {
            let mut inner = memory.inner.lock().ok()?;
            if inner.generation != generation {
                return None;
            }
            inner.slots.remove(&slot)
        })
        .ok_or("that terminal is not one this page was asked to bring back")?;
    let home = app.path().home_dir().ok();
    let folder =
        arrangement::restore_folder(&found.folder, home.as_deref(), &std::path::Path::is_dir);
    Ok((found.tab, folder))
}

/* ------------------------------------------------------------------ *
 * The panes page's two commands
 * ------------------------------------------------------------------ */

/// What `pane_restore` answers: `restored`, with a tab's grid and a slot at each leaf — never
/// a folder; `nothing`, there is nothing to bring back and the page need not ask again; or
/// `later`, not now — the grid is not on screen, or a quit is being asked.
#[derive(Debug, Clone, Serialize)]
pub struct Restore {
    state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    manual: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tree: Option<Value>,
}

impl Restore {
    fn only(state: &'static str) -> Restore {
        Restore {
            state,
            manual: None,
            tree: None,
        }
    }
}

/// N-WP28: the page shows tab `tab` in the grid; bring back what was arranged in it, once per
/// page. Nothing is brought back while the grid is not on screen or a quit is being asked,
/// for a tab the canvas does not have, for one already brought back, or to a page that has
/// gone.
#[tauri::command]
pub async fn pane_restore(
    app: AppHandle,
    webview: Webview,
    generation: u64,
    tab: String,
) -> Result<Restore, String> {
    crate::panes::from_panes(&webview)?;
    if !switches::grid_shown(&app) || crate::ending::asking_to_quit(&app) {
        return Ok(Restore::only("later"));
    }
    if generation != self::generation(&app)
        || !arrangement::valid_tab_id(&tab)
        || !switches::has_tab(&app, &tab)
    {
        return Ok(Restore::only("nothing"));
    }
    let stored = stored(&app).remove(&tab);
    let memory = app.state::<Memory>();
    let mut inner = memory
        .inner
        .lock()
        .map_err(|_| "the arrangement is locked".to_owned())?;
    let inner = inner.at(generation);
    if !inner.restored.insert(tab.clone()) {
        return Ok(Restore::only("nothing"));
    }
    inner.taken.insert(tab.clone());
    let Some(stored) = stored else {
        return Ok(Restore::only("nothing"));
    };
    let mut handed = Vec::new();
    let planned = arrangement::plan(&stored, &mut |folder| {
        inner.next_slot = inner.next_slot.wrapping_add(1);
        handed.push((inner.next_slot, folder.clone()));
        inner.next_slot
    });
    let count = handed.len();
    for (slot, folder) in handed {
        inner.slots.insert(
            slot,
            Slot {
                tab: tab.clone(),
                folder,
            },
        );
    }
    if cfg!(debug_assertions) {
        eprintln!("nazar-desktop: restoring a tab of {count} terminal(s), as plain shells");
    }
    Ok(Restore {
        state: "restored",
        manual: Some(planned.manual),
        tree: Some(node_value(&planned.tree, &|slot: &u32| {
            ("id", Value::from(slot.to_string()))
        })),
    })
}

/// N-WP28: the page's arrangement after a finished change. Only the tabs this page has taken
/// up are changed, and only with the folders the shell recorded for its own terminals.
#[tauri::command]
pub async fn pane_arrange(
    app: AppHandle,
    webview: Webview,
    generation: u64,
    tabs: Vec<Value>,
) -> Result<(), String> {
    crate::panes::from_panes(&webview)?;
    if tabs.len() > MAX_TABS {
        return Err(format!("{} tabs is more than a grid has", tabs.len()));
    }
    if generation != self::generation(&app) {
        return Ok(());
    }
    let mut budget = NODE_BUDGET;
    let mut raw = Vec::with_capacity(tabs.len());
    for tab in &tabs {
        let Some(id) = tab.get("tab").and_then(Value::as_str) else {
            continue;
        };
        let tree = match tab.get("tree") {
            Some(tree) => Some(
                raw_node(tree, "id", 0, &mut budget)
                    .ok_or("the arrangement is larger than any grid")?,
            ),
            None => None,
        };
        raw.push(RawTab {
            id: id.to_owned(),
            manual: tab.get("manual") == Some(&Value::Bool(true)),
            tree,
        });
    }
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let taken = handle
            .state::<Memory>()
            .inner
            .lock()
            .map(|mut inner| inner.at(generation).taken.clone())
            .unwrap_or_default();
        let recorded = handle.state::<Terminals>().recorded();
        let Some(update) = arrangement::read_proposal(&raw, &recorded, &taken) else {
            return;
        };
        let changed = change(&handle, |stored| arrangement::merge(stored, update));
        if changed && cfg!(debug_assertions) {
            let (tabs, leaves) = crate::with_config(&handle, |config| {
                (
                    config.panes_arrangement.len(),
                    arrangement::total_leaves(&config.panes_arrangement),
                )
            })
            .unwrap_or_default();
            eprintln!("nazar-desktop: arrangement written: {tabs} tab(s), {leaves} terminal(s)");
        }
    })
    .await
    .map_err(|error| error.to_string())
}

/* ------------------------------------------------------------------ *
 * The canvas's tabs, and quitting
 * ------------------------------------------------------------------ */

/// The canvas said which tabs it has: an arrangement for a tab it does not have is forgotten.
/// This is the only place one is, and it runs only when the canvas has spoken in this run —
/// never at start, never from the file alone. Off the window's thread, since forgetting is a
/// write.
pub fn canvas_tabs(app: &AppHandle, live: Vec<String>) {
    let gone = stored(app)
        .keys()
        .any(|id| id != arrangement::ALL_TAB && !live.contains(id));
    if !gone {
        return;
    }
    let handle = app.clone();
    let _ = std::thread::Builder::new()
        .name("nazar-arrangement-prune".into())
        .spawn(move || {
            if change(&handle, |stored| arrangement::prune(stored, &live)) && cfg!(debug_assertions)
            {
                eprintln!(
                    "nazar-desktop: an arrangement for a tab the canvas no longer has was forgotten"
                );
            }
        });
}

/// Quitting: whatever the last write could not take to disk goes now. Nothing is changed
/// here — the terminals ending at quit are not a person closing them, and the arrangement
/// stays what it was.
pub fn flush(app: &AppHandle) {
    let unsaved = app
        .try_state::<Memory>()
        .is_some_and(|memory| memory.unsaved.swap(false, Ordering::SeqCst));
    if unsaved {
        let _ = crate::with_config(app, |config| config.save());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nazar_shell::arrangement::Tab;

    fn folder(name: &str) -> String {
        if cfg!(windows) {
            format!(r"C:\Users\someone\{name}")
        } else {
            format!("/home/someone/{name}")
        }
    }

    #[test]
    fn the_stored_form_reads_back_as_it_was_written() {
        let value = json!({ "v": 1, "tabs": {
            "t1": { "manual": true, "tree": { "kind": "split", "dir": "column", "ratios": [0.25, 0.75],
                "children": [ { "kind": "leaf", "folder": folder("a b") }, { "kind": "leaf", "folder": folder("ü") } ] } }
        } });
        let stored = arrangement::read_stored(&raw_arrangement(&value));
        assert_eq!(arrangement_value(&stored), value);
    }

    #[test]
    fn a_tree_past_the_node_budget_is_not_walked() {
        let wide = json!({ "tabs": { "all": { "tree": { "kind": "split", "dir": "row",
            "children": (0..=NODE_BUDGET).map(|_| json!({ "kind": "leaf", "folder": folder("x") })).collect::<Vec<_>>() } } } });
        assert_eq!(raw_arrangement(&wide), RawArrangement::Oversized);
        assert_eq!(raw_arrangement(&json!("x")), RawArrangement::Absent);
        assert_eq!(
            raw_arrangement(&json!({ "tabs": [] })),
            RawArrangement::Absent
        );
    }

    #[test]
    fn the_page_is_given_slots_and_never_a_folder() {
        let tab = Tab {
            manual: false,
            tree: Node::Split {
                dir: arrangement::Dir::Row,
                children: vec![Node::Leaf(folder("a")), Node::Leaf(folder("b"))],
                ratios: vec![0.5, 0.5],
            },
        };
        let mut next = 0;
        let planned = arrangement::plan(&tab, &mut |_| {
            next += 1;
            next
        });
        let value = node_value(&planned.tree, &|slot: &u32| {
            ("id", Value::from(slot.to_string()))
        });
        let text = value.to_string();
        assert!(
            !text.contains("someone") && !text.contains("folder"),
            "{text}"
        );
        assert_eq!(value["children"][1]["id"], "2");
    }

    #[test]
    fn nothing_this_file_prints_carries_a_folder_a_tab_or_a_name() {
        let source = std::fs::read_to_string(
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("src")
                .join("remember.rs"),
        )
        .expect("remember.rs");
        let code = source.split("#[cfg(test)]").next().unwrap_or_default();
        for print in code.split("eprintln!(").skip(1) {
            let call = print.split(");").next().unwrap_or_default();
            for forbidden in ["folder", "{tab}", "{tab:", "name", "{id", "path"] {
                assert!(
                    !call.contains(forbidden),
                    "a debug print names {forbidden}: {call}"
                );
            }
        }
    }
}
