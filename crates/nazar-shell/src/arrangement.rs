//! What the panes module remembers between runs (N-WP28), with no file and no page in sight.
//!
//! ```text
//!   panes page ── pane_arrange {tabs: [{tab, manual, tree of terminal ids}]} ──▶ read_proposal
//!                                                    the shell's own record of each terminal ─┘
//!   desktop.json  "panesArrangement": {tab id: {manual, tree of folders}}  ◀── merge / prune
//!   grid shown ── pane_restore {tab} ──▶ plan ──▶ a tree of slots ──▶ pane_open {slot} ──▶ restore_folder
//! ```
//!
//! **What is kept.** Per canvas tab: the split tree with its ratios, whether a hand has set a
//! size in it, and for each leaf the folder its terminal was opened in — the folder the shell
//! itself resolved when it spawned the shell, not wherever the shell has `cd`-ed since.
//! Nothing else: no terminal contents, no scrollback, no title a program set, no command, no
//! environment, and not which agent ran in it.
//!
//! **Who says what.** The panes page proposes the tree, because it is the one that knows the
//! layout; the shell decides everything else. A leaf of a proposal names a terminal by the
//! id the shell gave it, and the folder stored for it is the one the shell recorded when it
//! opened that terminal — a page cannot name a folder, and cannot put a terminal of one tab
//! into another tab's tree. On the way back, the page is given a tree of *slots*, never
//! folders, and opens each slot; the shell looks the folder up again.
//!
//! **Read as untrusted input.** The stored form is in a JSON file a person can edit and an
//! older or newer build can write; the proposal comes from a page. Both are bounded —
//! [`MAX_TABS`] tabs, [`MAX_LEAVES`] leaves a tab, [`MAX_DEPTH`] levels, [`MAX_FOLDER`]
//! characters a folder — and read leniently: a node that is not one is dropped with its
//! subtree, a split whose ratios are not one positive number per child gets equal shares, a
//! tab with nothing left is dropped, and an arrangement too large to be one this shell wrote
//! is dropped whole. Nothing here can fail a start.
//!
//! The tree's shape and its normal form are `packages/panes/src/tree.ts`'s, written a second
//! time on purpose: the two are in different languages, the shell must not trust the page's
//! copy, and the rules are short enough to be checked against each other by reading them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

use crate::panes::{MAX_TERMINALS, WorkingDirectory};

/// The most tabs an arrangement keeps. A canvas has no limit of its own; thirty-two tabs
/// each with terminals in them is already more than anybody arranges by hand.
pub const MAX_TABS: usize = 32;

/// The most leaves one tab keeps: as many terminals as the shell will ever have open.
pub const MAX_LEAVES: usize = MAX_TERMINALS;

/// How deep a tree is read. Sixty-four leaves need at most sixty-three levels in the worst
/// shape, but a grid anybody made is a handful deep; past this the subtree is dropped.
pub const MAX_DEPTH: usize = 16;

/// The longest folder kept, in characters — the same bound `switches.rs` puts on a root.
pub const MAX_FOLDER: usize = 1024;

/// The longest tab id kept, in characters — the same bound `switches.rs` puts on an id.
pub const MAX_TAB_ID: usize = 64;

/// The most nodes one reading walks, across every tab. A tab of [`MAX_LEAVES`] leaves has
/// fewer than twice as many nodes, and [`MAX_TABS`] such tabs fit; an input past this is not
/// one this shell wrote, and is dropped whole rather than walked.
pub const NODE_BUDGET: usize = 2 * MAX_LEAVES * MAX_TABS;

/// The canvas's All tab (`packages/ui/src/workspace.ts`, `ALL_TAB`).
pub const ALL_TAB: &str = "all";

/// How far from 1 a split's ratios may sum before they are rescaled (`tree.ts`,
/// `SUM_TOLERANCE`).
const SUM_TOLERANCE: f64 = 1e-12;

/// `row`: children side by side. `column`: stacked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    /// Side by side, left to right.
    Row,
    /// Stacked, top to bottom.
    Column,
}

impl Dir {
    /// The stored word, or `None` for anything else.
    #[must_use]
    pub fn parse(word: &str) -> Option<Dir> {
        match word {
            "row" => Some(Dir::Row),
            "column" => Some(Dir::Column),
            _ => None,
        }
    }

    /// The stored word.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Dir::Row => "row",
            Dir::Column => "column",
        }
    }
}

/// A tree of splits whose leaves carry `L`: a folder on disk, a terminal id in a proposal,
/// a slot in a restore.
#[derive(Debug, Clone, PartialEq)]
pub enum Node<L> {
    /// One terminal.
    Leaf(L),
    /// Two or more children along one axis, each taking its ratio of the length.
    Split {
        /// Which axis.
        dir: Dir,
        /// The children, in order.
        children: Vec<Node<L>>,
        /// One positive share per child, summing to 1.
        ratios: Vec<f64>,
    },
}

/// One tab's grid.
#[derive(Debug, Clone, PartialEq)]
pub struct Tab<L> {
    /// Whether a hand set a size in it (`tree.ts`, `PaneTab.manual`).
    pub manual: bool,
    /// The tree; never empty — a tab with nothing in it is not kept.
    pub tree: Node<L>,
}

/// What is stored: a tab id to that tab's grid of folders.
pub type Stored = BTreeMap<String, Tab<String>>;

/// A node as it was read off JSON, before anything is decided about it. `apps/desktop`
/// fills it in mechanically; every judgement is made here.
#[derive(Debug, Clone, PartialEq)]
pub enum RawNode {
    /// `kind: "leaf"`, with its payload if that was a string.
    Leaf(Option<String>),
    /// `kind: "split"` with a `children` array.
    Split {
        /// `dir`, if it was a string.
        dir: Option<String>,
        /// `ratios`, if it was an array of numbers and nothing else.
        ratios: Option<Vec<f64>>,
        /// The children, read the same way.
        children: Vec<RawNode>,
    },
    /// Anything else, or a node deeper than [`MAX_DEPTH`].
    Invalid,
}

/// One tab as it was read off JSON.
#[derive(Debug, Clone, PartialEq)]
pub struct RawTab {
    /// The tab's id.
    pub id: String,
    /// `manual`, true only when it said `true`.
    pub manual: bool,
    /// `tree`, when there was one.
    pub tree: Option<RawNode>,
}

/// A whole arrangement as it was read off JSON.
#[derive(Debug, Clone, PartialEq)]
pub enum RawArrangement {
    /// Nothing there, or nothing that is an arrangement.
    Absent,
    /// More than [`NODE_BUDGET`] nodes: not walked, and dropped whole.
    Oversized,
    /// The tabs, in the order they were found.
    Tabs(Vec<RawTab>),
}

/* ------------------------------------------------------------------ *
 * The normal form
 * ------------------------------------------------------------------ */

/// The ratios a split's children get: the ones given when there is exactly one positive
/// finite number per child, otherwise equal shares — all or nothing, as `tree.ts` reads them.
fn shares(raw: Option<&[f64]>, count: usize) -> Vec<f64> {
    match raw {
        Some(given)
            if given.len() == count && given.iter().all(|one| one.is_finite() && *one > 0.0) =>
        {
            given.to_vec()
        }
        _ => vec![1.0 / count.max(1) as f64; count],
    }
}

fn summing_to_one(ratios: Vec<f64>) -> Vec<f64> {
    let sum: f64 = ratios.iter().sum();
    if (sum - 1.0).abs() <= SUM_TOLERANCE || sum <= 0.0 || !sum.is_finite() {
        return ratios;
    }
    ratios.into_iter().map(|one| one / sum).collect()
}

/// Restore `tree.ts`'s four invariants: no split of one child or none, no split inside a
/// split of its own direction, ratios positive and summing to 1. Leaves are not touched.
#[must_use]
pub fn normalise<L>(node: Node<L>) -> Option<Node<L>> {
    let Node::Split {
        dir,
        children,
        ratios,
    } = node
    else {
        return Some(node);
    };
    let given = shares(Some(&ratios), children.len());
    let mut kept: Vec<Node<L>> = Vec::new();
    let mut kept_ratios: Vec<f64> = Vec::new();
    for (child, share) in children.into_iter().zip(given) {
        match normalise(child) {
            None => {}
            Some(Node::Split {
                dir: inner,
                children: grandchildren,
                ratios: inner_ratios,
            }) if inner == dir => {
                for (grandchild, inner_share) in grandchildren.into_iter().zip(inner_ratios) {
                    kept.push(grandchild);
                    kept_ratios.push(share * inner_share);
                }
            }
            Some(other) => {
                kept.push(other);
                kept_ratios.push(share);
            }
        }
    }
    match kept.len() {
        0 => None,
        1 => kept.pop(),
        _ => Some(Node::Split {
            dir,
            children: kept,
            ratios: summing_to_one(kept_ratios),
        }),
    }
}

/// Every leaf, depth first, children in order.
#[must_use]
pub fn leaves<L>(node: &Node<L>) -> Vec<&L> {
    let mut found = Vec::new();
    let mut stack = vec![node];
    while let Some(at) = stack.pop() {
        match at {
            Node::Leaf(value) => found.push(value),
            Node::Split { children, .. } => stack.extend(children.iter().rev()),
        }
    }
    found
}

/// The same tree with every leaf mapped.
pub fn map_leaves<L, M>(node: &Node<L>, map: &mut dyn FnMut(&L) -> M) -> Node<M> {
    match node {
        Node::Leaf(value) => Node::Leaf(map(value)),
        Node::Split {
            dir,
            children,
            ratios,
        } => Node::Split {
            dir: *dir,
            children: children
                .iter()
                .map(|child| map_leaves(child, map))
                .collect(),
            ratios: ratios.clone(),
        },
    }
}

/// Read one raw tree, keeping a leaf only when `leaf` accepts its payload and at most
/// [`MAX_LEAVES`] of them; the result is normalised. `None` when nothing is left.
pub fn read_tree<L>(raw: &RawNode, leaf: &mut dyn FnMut(&str) -> Option<L>) -> Option<Node<L>> {
    let mut count = 0usize;
    let read = read_node(raw, leaf, 0, &mut count)?;
    if count > MAX_LEAVES {
        return None;
    }
    normalise(read)
}

fn read_node<L>(
    raw: &RawNode,
    leaf: &mut dyn FnMut(&str) -> Option<L>,
    depth: usize,
    count: &mut usize,
) -> Option<Node<L>> {
    if depth > MAX_DEPTH {
        return None;
    }
    match raw {
        RawNode::Invalid => None,
        RawNode::Leaf(payload) => {
            let value = leaf(payload.as_deref()?)?;
            *count += 1;
            Some(Node::Leaf(value))
        }
        RawNode::Split {
            dir,
            ratios,
            children,
        } => {
            let dir = Dir::parse(dir.as_deref()?)?;
            let given = shares(ratios.as_deref(), children.len());
            let mut kept = Vec::new();
            let mut kept_ratios = Vec::new();
            for (child, share) in children.iter().zip(given) {
                if let Some(read) = read_node(child, leaf, depth + 1, count) {
                    kept.push(read);
                    kept_ratios.push(share);
                }
            }
            Some(Node::Split {
                dir,
                children: kept,
                ratios: kept_ratios,
            })
        }
    }
}

/* ------------------------------------------------------------------ *
 * Folders and tab ids
 * ------------------------------------------------------------------ */

/// A folder worth storing or restoring into: an absolute path on this machine's own disks,
/// at most [`MAX_FOLDER`] characters, with no `.` or `..` in it, no NUL, and not a network or
/// device path — asking Windows whether `\\host\share` is a folder is a connection to `host`,
/// and the file is something a person, or a program that is not this shell, can edit.
#[must_use]
pub fn valid_folder(folder: &str) -> Option<String> {
    if folder.is_empty() || folder.chars().count() > MAX_FOLDER || folder.contains('\0') {
        return None;
    }
    if folder.starts_with(r"\\")
        || folder.starts_with("//")
        || folder.starts_with(r"\/")
        || folder.starts_with(r"/\")
    {
        return None;
    }
    let path = Path::new(folder);
    if !path.is_absolute() {
        return None;
    }
    if path
        .components()
        .any(|part| matches!(part, Component::CurDir | Component::ParentDir))
        || folder
            .split(['/', '\\'])
            .any(|part| part == "." || part == "..")
    {
        return None;
    }
    Some(folder.to_owned())
}

/// A tab id worth keeping: not empty, at most [`MAX_TAB_ID`] characters, no control
/// characters. Kept exactly; never trimmed into another id.
#[must_use]
pub fn valid_tab_id(id: &str) -> bool {
    !id.is_empty() && id.chars().count() <= MAX_TAB_ID && !id.chars().any(char::is_control)
}

/* ------------------------------------------------------------------ *
 * Reading what is stored
 * ------------------------------------------------------------------ */

/// The arrangement a file holds, or nothing.
///
/// Dropped **whole** when it is larger than anything this shell writes — more than
/// [`MAX_TABS`] tabs, or more than [`NODE_BUDGET`] nodes — because a file like that was not
/// written by it, and keeping part of it would be a guess at which part. Otherwise a tab is
/// dropped on its own when its id is not one, it repeats an id before it, or nothing of its
/// tree is left; a leaf is dropped when its folder is not one ([`valid_folder`]); and a tab
/// with more than [`MAX_LEAVES`] leaves is dropped.
#[must_use]
pub fn read_stored(raw: &RawArrangement) -> Stored {
    let RawArrangement::Tabs(tabs) = raw else {
        return Stored::new();
    };
    if tabs.len() > MAX_TABS {
        return Stored::new();
    }
    let mut stored = Stored::new();
    for tab in tabs {
        if !valid_tab_id(&tab.id) || stored.contains_key(&tab.id) {
            continue;
        }
        let Some(raw_tree) = &tab.tree else {
            continue;
        };
        if let Some(tree) = read_tree(raw_tree, &mut |folder| valid_folder(folder)) {
            stored.insert(
                tab.id.clone(),
                Tab {
                    manual: tab.manual,
                    tree,
                },
            );
        }
    }
    stored
}

/// Every leaf of every tab.
#[must_use]
pub fn total_leaves(stored: &Stored) -> usize {
    stored.values().map(|tab| leaves(&tab.tree).len()).sum()
}

/* ------------------------------------------------------------------ *
 * What the page proposes
 * ------------------------------------------------------------------ */

/// What the shell recorded about one open terminal when it opened it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    /// The canvas tab it was opened for.
    pub tab: String,
    /// The folder its shell was started in, as the shell resolved it; `None` when it had
    /// none or the name is not text.
    pub folder: Option<String>,
}

/// A terminal id as a proposal names it: decimal digits and nothing else.
fn terminal_id(text: &str) -> Option<u32> {
    if text.is_empty() || text.len() > 10 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// What a proposal changes: for each tab the shell let the page take up in this run, the
/// grid to store, or `None` to forget it. `None` overall when the proposal is refused.
///
/// - **Only tabs taken up** (`taken`): restored, or opened into, by this page. A tab the page
///   has not shown in this run still has the arrangement the last run left, and the page
///   knows nothing of it, so whatever the page says about it is ignored.
/// - **Every leaf is one of the shell's open terminals**, named once across the whole
///   proposal, and its folder is the one the shell recorded for it.
/// - **A terminal belongs to the tab it was opened for**; only All may hold another tab's
///   terminal — one whose tab the canvas removed, which All took in — and only when no tab
///   proposed holds it itself. The other tabs are read first for that reason.
/// - **Refused** when it names more than [`MAX_TABS`] tabs.
#[must_use]
pub fn read_proposal(
    raw: &[RawTab],
    recorded: &BTreeMap<u32, Recorded>,
    taken: &BTreeSet<String>,
) -> Option<BTreeMap<String, Option<Tab<String>>>> {
    if raw.len() > MAX_TABS {
        return None;
    }
    let mut update: BTreeMap<String, Option<Tab<String>>> =
        taken.iter().map(|tab| (tab.clone(), None)).collect();
    let mut used: BTreeSet<u32> = BTreeSet::new();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let ordered = raw
        .iter()
        .filter(|tab| tab.id != ALL_TAB)
        .chain(raw.iter().filter(|tab| tab.id == ALL_TAB));
    for tab in ordered {
        if !taken.contains(&tab.id) || !seen.insert(tab.id.as_str()) {
            continue;
        }
        let Some(raw_tree) = &tab.tree else {
            continue;
        };
        let all = tab.id == ALL_TAB;
        let tree = read_tree(raw_tree, &mut |text| {
            let id = terminal_id(text)?;
            let known = recorded.get(&id)?;
            if !all && known.tab != tab.id {
                return None;
            }
            let folder = valid_folder(known.folder.as_deref()?)?;
            used.insert(id).then_some(folder)
        });
        if let Some(tree) = tree {
            update.insert(
                tab.id.clone(),
                Some(Tab {
                    manual: tab.manual,
                    tree,
                }),
            );
        }
    }
    Some(update)
}

/// Apply a proposal's changes. Answers whether anything changed. A tab not stored yet is
/// added only while fewer than [`MAX_TABS`] are: past that the oldest arrangements are the
/// ones a person is most likely to want back, and nothing here knows which they are.
pub fn merge(stored: &mut Stored, update: BTreeMap<String, Option<Tab<String>>>) -> bool {
    let mut changed = false;
    for (id, tab) in update {
        match tab {
            None => changed |= stored.remove(&id).is_some(),
            Some(tab) => {
                if stored.get(&id) == Some(&tab) {
                    continue;
                }
                if !stored.contains_key(&id) && stored.len() >= MAX_TABS {
                    continue;
                }
                stored.insert(id, tab);
                changed = true;
            }
        }
    }
    changed
}

/// Forget every tab the canvas no longer has. All always stays: it is not a tab a canvas can
/// remove. Answers whether anything was forgotten.
///
/// **Only after the canvas has said which tabs it has in this run** — the caller's rule, and
/// the reason this takes the list rather than looking for one: a canvas that has not loaded
/// yet has said nothing, and saying nothing is not removing every tab.
pub fn prune(stored: &mut Stored, live: &[String]) -> bool {
    let before = stored.len();
    stored.retain(|id, _| id == ALL_TAB || live.iter().any(|tab| tab == id));
    stored.len() != before
}

/* ------------------------------------------------------------------ *
 * Bringing it back
 * ------------------------------------------------------------------ */

/// The tree the page is given for one stored tab: the same shape and ratios, each leaf a
/// slot `slot` hands out for its folder. The page never sees a folder.
pub fn plan(tab: &Tab<String>, slot: &mut dyn FnMut(&String) -> u32) -> Tab<u32> {
    Tab {
        manual: tab.manual,
        tree: map_leaves(&tab.tree, slot),
    }
}

/// Where a restored terminal starts: its stored folder when that is still a folder, or home
/// — saying it fell back, as a project tab's missing folder does (N-WP26).
#[must_use]
pub fn restore_folder(
    folder: &str,
    home: Option<&Path>,
    is_dir: &dyn Fn(&Path) -> bool,
) -> WorkingDirectory {
    if let Some(folder) = valid_folder(folder) {
        let path = Path::new(&folder);
        if is_dir(path) {
            return WorkingDirectory {
                path: Some(path.to_path_buf()),
                fell_back: false,
            };
        }
    }
    WorkingDirectory {
        path: home.filter(|home| is_dir(home)).map(Path::to_path_buf),
        fell_back: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An absolute folder on the platform the tests run on.
    fn abs(name: &str) -> String {
        if cfg!(windows) {
            format!(r"C:\Users\someone\{name}")
        } else {
            format!("/home/someone/{name}")
        }
    }

    fn leaf(payload: &str) -> RawNode {
        RawNode::Leaf(Some(payload.to_owned()))
    }

    fn split(dir: &str, ratios: Option<Vec<f64>>, children: Vec<RawNode>) -> RawNode {
        RawNode::Split {
            dir: Some(dir.to_owned()),
            ratios,
            children,
        }
    }

    fn tab(id: &str, manual: bool, tree: RawNode) -> RawTab {
        RawTab {
            id: id.to_owned(),
            manual,
            tree: Some(tree),
        }
    }

    fn sum(node: &Node<String>) -> bool {
        match node {
            Node::Leaf(_) => true,
            Node::Split {
                children, ratios, ..
            } => {
                children.len() >= 2
                    && children.len() == ratios.len()
                    && (ratios.iter().sum::<f64>() - 1.0).abs() < 1e-9
                    && ratios.iter().all(|r| *r > 0.0)
                    && children.iter().all(sum)
            }
        }
    }

    #[test]
    fn a_stored_tab_round_trips_its_shape_ratios_and_folders() {
        let raw = RawArrangement::Tabs(vec![tab(
            "t1",
            true,
            split(
                "row",
                Some(vec![0.3, 0.7]),
                vec![
                    leaf(&abs("a b")),
                    split(
                        "column",
                        Some(vec![0.25, 0.75]),
                        vec![leaf(&abs("ü")), leaf(&abs("c"))],
                    ),
                ],
            ),
        )]);
        let stored = read_stored(&raw);
        let t1 = &stored["t1"];
        assert!(t1.manual);
        assert_eq!(
            leaves(&t1.tree),
            [&abs("a b"), &abs("ü"), &abs("c")],
            "depth first, children in order"
        );
        let Node::Split { dir, ratios, .. } = &t1.tree else {
            panic!("a split")
        };
        assert_eq!((*dir, ratios.as_slice()), (Dir::Row, &[0.3, 0.7][..]));
        assert!(sum(&t1.tree));
    }

    #[test]
    fn a_malformed_node_is_dropped_with_its_subtree_and_the_rest_is_kept() {
        let raw = RawArrangement::Tabs(vec![
            tab(
                "t1",
                false,
                split(
                    "row",
                    Some(vec![0.5, 0.25, 0.25]),
                    vec![
                        leaf(&abs("kept")),
                        RawNode::Invalid,
                        split("sideways", None, vec![leaf(&abs("x")), leaf(&abs("y"))]),
                    ],
                ),
            ),
            tab("t2", false, RawNode::Invalid),
            tab("", false, leaf(&abs("nameless"))),
            tab("t1", false, leaf(&abs("again"))),
        ]);
        let stored = read_stored(&raw);
        assert_eq!(
            stored.len(),
            1,
            "t2 has nothing, the empty id and the repeat are dropped"
        );
        assert_eq!(
            stored["t1"].tree,
            Node::Leaf(abs("kept")),
            "one child is that child"
        );
    }

    #[test]
    fn ratios_that_are_not_one_positive_number_per_child_are_evened_out() {
        for ratios in [
            None,
            Some(vec![0.5]),
            Some(vec![0.5, 0.0]),
            Some(vec![0.5, -1.0]),
            Some(vec![f64::NAN, 0.5]),
            Some(vec![f64::INFINITY, 1.0]),
        ] {
            let stored = read_stored(&RawArrangement::Tabs(vec![tab(
                "all",
                false,
                split(
                    "column",
                    ratios.clone(),
                    vec![leaf(&abs("a")), leaf(&abs("b"))],
                ),
            )]));
            let Node::Split { ratios: read, .. } = &stored["all"].tree else {
                panic!("a split");
            };
            assert_eq!(read, &[0.5, 0.5], "{ratios:?}");
        }
        // Positive ones that do not sum to 1 are rescaled, not replaced.
        let stored = read_stored(&RawArrangement::Tabs(vec![tab(
            "all",
            false,
            split(
                "row",
                Some(vec![1.0, 3.0]),
                vec![leaf(&abs("a")), leaf(&abs("b"))],
            ),
        )]));
        let Node::Split { ratios, .. } = &stored["all"].tree else {
            panic!("a split");
        };
        assert_eq!(ratios, &[0.25, 0.75]);
    }

    #[test]
    fn a_split_inside_one_of_its_own_direction_is_flattened() {
        let stored = read_stored(&RawArrangement::Tabs(vec![tab(
            "all",
            true,
            split(
                "row",
                Some(vec![0.5, 0.5]),
                vec![
                    leaf(&abs("a")),
                    split(
                        "row",
                        Some(vec![0.5, 0.5]),
                        vec![leaf(&abs("b")), leaf(&abs("c"))],
                    ),
                ],
            ),
        )]));
        let Node::Split {
            children, ratios, ..
        } = &stored["all"].tree
        else {
            panic!("a split");
        };
        assert_eq!(children.len(), 3);
        assert_eq!(ratios, &[0.5, 0.25, 0.25]);
    }

    #[test]
    fn a_folder_that_is_not_one_on_this_machine_drops_its_leaf() {
        for bad in [
            String::new(),
            "relative\\folder".to_owned(),
            "relative/folder".to_owned(),
            r"\\server\share\x".to_owned(),
            "//server/share/x".to_owned(),
            format!("{}\\..\\..\\etc", abs("a")),
            format!("{}/../etc", abs("a")),
            format!("{}\0x", abs("a")),
            format!("{}{}", abs(""), "x".repeat(MAX_FOLDER + 1)),
        ] {
            assert_eq!(valid_folder(&bad), None, "{bad:?}");
        }
        assert_eq!(valid_folder(&abs("proj ü x")), Some(abs("proj ü x")));
        let stored = read_stored(&RawArrangement::Tabs(vec![tab(
            "all",
            false,
            split(
                "row",
                None,
                vec![leaf("relative"), leaf(&abs("kept")), RawNode::Leaf(None)],
            ),
        )]));
        assert_eq!(stored["all"].tree, Node::Leaf(abs("kept")));
    }

    #[test]
    fn an_oversized_arrangement_is_dropped_whole_and_an_oversized_tab_alone() {
        assert!(read_stored(&RawArrangement::Oversized).is_empty());
        assert!(read_stored(&RawArrangement::Absent).is_empty());
        let many: Vec<RawTab> = (0..=MAX_TABS)
            .map(|n| tab(&format!("t{n}"), false, leaf(&abs("a"))))
            .collect();
        assert!(read_stored(&RawArrangement::Tabs(many.clone())).is_empty());
        assert_eq!(
            read_stored(&RawArrangement::Tabs(many[..MAX_TABS].to_vec())).len(),
            MAX_TABS
        );

        let wide = split(
            "row",
            None,
            (0..=MAX_LEAVES)
                .map(|n| leaf(&abs(&format!("f{n}"))))
                .collect(),
        );
        let stored = read_stored(&RawArrangement::Tabs(vec![
            tab("t1", false, wide),
            tab("t2", false, leaf(&abs("b"))),
        ]));
        assert_eq!(
            stored.keys().collect::<Vec<_>>(),
            ["t2"],
            "a tab of more leaves than terminals can be open is not one this shell wrote"
        );
    }

    #[test]
    fn nesting_past_the_depth_bound_is_dropped() {
        let mut deep = leaf(&abs("bottom"));
        for n in 0..(MAX_DEPTH + 4) {
            deep = split(
                if n % 2 == 0 { "row" } else { "column" },
                None,
                vec![leaf(&abs(&format!("side{n}"))), deep],
            );
        }
        let stored = read_stored(&RawArrangement::Tabs(vec![tab("all", false, deep)]));
        let kept = leaves(&stored["all"].tree);
        assert!(kept.len() <= MAX_DEPTH + 1, "{}", kept.len());
        assert!(!kept.contains(&&abs("bottom")));
        assert!(sum(&stored["all"].tree));
    }

    fn recorded(entries: &[(u32, &str, Option<String>)]) -> BTreeMap<u32, Recorded> {
        entries
            .iter()
            .map(|(id, tab, folder)| {
                (
                    *id,
                    Recorded {
                        tab: (*tab).to_owned(),
                        folder: folder.clone(),
                    },
                )
            })
            .collect()
    }

    fn taken(tabs: &[&str]) -> BTreeSet<String> {
        tabs.iter().map(|tab| (*tab).to_owned()).collect()
    }

    #[test]
    fn a_proposal_stores_the_folders_the_shell_recorded_never_one_the_page_names() {
        let known = recorded(&[
            (1, "t1", Some(abs("one"))),
            (2, "t1", Some(abs("two"))),
            (3, "all", Some(abs("three"))),
        ]);
        let update = read_proposal(
            &[
                tab(
                    "t1",
                    true,
                    split("row", Some(vec![0.6, 0.4]), vec![leaf("1"), leaf("2")]),
                ),
                tab(
                    "all",
                    false,
                    split("row", None, vec![leaf("3"), leaf(&abs("evil"))]),
                ),
            ],
            &known,
            &taken(&["t1", "all"]),
        )
        .expect("read");
        let t1 = update["t1"].as_ref().expect("t1");
        assert_eq!(leaves(&t1.tree), [&abs("one"), &abs("two")]);
        assert!(t1.manual);
        assert_eq!(
            update["all"].as_ref().map(|tab| tab.tree.clone()),
            Some(Node::Leaf(abs("three"))),
            "a leaf naming a folder is not a terminal, and is dropped"
        );
    }

    #[test]
    fn a_terminal_stays_in_its_own_tab_and_is_named_once() {
        let known = recorded(&[(1, "t1", Some(abs("one"))), (2, "t2", Some(abs("two")))]);
        let update = read_proposal(
            &[
                // All is listed first and names t1's terminal; t1 is read first and keeps it.
                tab("all", false, split("row", None, vec![leaf("1"), leaf("2")])),
                tab("t1", false, split("row", None, vec![leaf("1"), leaf("1")])),
                tab("t3", false, leaf("2")),
            ],
            &known,
            &taken(&["all", "t1", "t3"]),
        )
        .expect("read");
        assert_eq!(
            update["t1"].as_ref().map(|t| t.tree.clone()),
            Some(Node::Leaf(abs("one")))
        );
        assert_eq!(update["t3"], None, "t2's terminal is not t3's to hold");
        assert_eq!(
            update["all"].as_ref().map(|t| t.tree.clone()),
            Some(Node::Leaf(abs("two"))),
            "All holds a terminal of a tab that is not in the proposal, and not t1's"
        );
    }

    #[test]
    fn a_tab_the_page_has_not_taken_up_is_left_as_the_last_run_left_it() {
        let known = recorded(&[(1, "t1", Some(abs("one")))]);
        let update = read_proposal(
            &[tab("t1", false, leaf("1")), tab("t9", false, leaf("1"))],
            &known,
            &taken(&["t1"]),
        )
        .expect("read");
        assert_eq!(update.keys().collect::<Vec<_>>(), ["t1"]);

        let mut stored = Stored::new();
        stored.insert(
            "t9".to_owned(),
            Tab {
                manual: false,
                tree: Node::Leaf(abs("nine")),
            },
        );
        assert!(merge(&mut stored, update));
        assert_eq!(stored.len(), 2, "t9 is kept untouched");
        // A taken tab the proposal leaves out, or leaves empty, is forgotten.
        let emptied = read_proposal(&[], &known, &taken(&["t1"])).expect("read");
        assert!(merge(&mut stored, emptied));
        assert_eq!(stored.keys().collect::<Vec<_>>(), ["t9"]);
        // And the same proposal twice changes nothing the second time.
        let again = read_proposal(&[], &known, &taken(&["t1"])).expect("read");
        assert!(!merge(&mut stored, again));
    }

    #[test]
    fn a_proposal_of_odd_leaves_or_too_many_tabs_takes_nothing_it_should_not() {
        let known = recorded(&[(7, "all", Some(abs("seven"))), (8, "all", None)]);
        let update = read_proposal(
            &[tab(
                "all",
                false,
                split(
                    "row",
                    None,
                    vec![
                        leaf("+7"),
                        leaf(" 7"),
                        leaf("07x"),
                        leaf("8"),
                        leaf("99"),
                        leaf("7"),
                    ],
                ),
            )],
            &known,
            &taken(&["all"]),
        )
        .expect("read");
        assert_eq!(
            update["all"].as_ref().map(|t| t.tree.clone()),
            Some(Node::Leaf(abs("seven"))),
            "digits only, a terminal the shell knows, with a folder"
        );
        let many: Vec<RawTab> = (0..=MAX_TABS)
            .map(|n| tab(&format!("t{n}"), false, leaf("7")))
            .collect();
        assert_eq!(read_proposal(&many, &known, &taken(&["all"])), None);
    }

    #[test]
    fn a_new_tab_past_the_bound_is_not_added_and_an_existing_one_still_changes() {
        let mut stored: Stored = (0..MAX_TABS)
            .map(|n| {
                (
                    format!("t{n}"),
                    Tab {
                        manual: false,
                        tree: Node::Leaf(abs("a")),
                    },
                )
            })
            .collect();
        let mut update = BTreeMap::new();
        update.insert(
            "new".to_owned(),
            Some(Tab {
                manual: false,
                tree: Node::Leaf(abs("b")),
            }),
        );
        update.insert(
            "t0".to_owned(),
            Some(Tab {
                manual: true,
                tree: Node::Leaf(abs("c")),
            }),
        );
        assert!(merge(&mut stored, update));
        assert_eq!(stored.len(), MAX_TABS);
        assert!(!stored.contains_key("new"));
        assert!(stored["t0"].manual);
    }

    #[test]
    fn pruning_forgets_tabs_the_canvas_no_longer_has_and_never_all() {
        let mut stored: Stored = ["all", "t1", "t2"]
            .iter()
            .map(|id| {
                (
                    (*id).to_owned(),
                    Tab {
                        manual: false,
                        tree: Node::Leaf(abs(id)),
                    },
                )
            })
            .collect();
        assert!(!prune(
            &mut stored,
            &["all".to_owned(), "t1".to_owned(), "t2".to_owned()]
        ));
        assert!(prune(&mut stored, &["t2".to_owned()]));
        assert_eq!(stored.keys().collect::<Vec<_>>(), ["all", "t2"]);
    }

    #[test]
    fn a_restore_hands_out_slots_and_never_a_folder() {
        let stored = read_stored(&RawArrangement::Tabs(vec![tab(
            "t1",
            true,
            split(
                "row",
                Some(vec![0.3, 0.7]),
                vec![leaf(&abs("a")), leaf(&abs("b"))],
            ),
        )]));
        let mut given = Vec::new();
        let mut next = 40;
        let planned = plan(&stored["t1"], &mut |folder| {
            next += 1;
            given.push((next, folder.clone()));
            next
        });
        assert_eq!(leaves(&planned.tree), [&41, &42]);
        assert!(planned.manual);
        assert_eq!(given, [(41, abs("a")), (42, abs("b"))]);
        let Node::Split { ratios, .. } = planned.tree else {
            panic!("a split");
        };
        assert_eq!(
            ratios,
            [0.3, 0.7],
            "the shape and the ratios come back as they were"
        );
    }

    #[test]
    fn a_restored_terminal_opens_in_its_folder_or_at_home_saying_so() {
        let home = std::path::PathBuf::from(abs(""));
        let present = abs("here");
        let exists = |path: &Path| path == Path::new(&present) || path == home.as_path();
        let found = restore_folder(&present, Some(&home), &exists);
        assert_eq!(found.path.as_deref(), Some(Path::new(&present)));
        assert!(!found.fell_back);
        for gone in [
            abs("gone"),
            r"\\server\share".to_owned(),
            "relative".to_owned(),
        ] {
            let back = restore_folder(&gone, Some(&home), &exists);
            assert_eq!(back.path.as_deref(), Some(home.as_path()), "{gone}");
            assert!(back.fell_back, "{gone}");
        }
    }

    #[test]
    fn a_tab_id_is_kept_exactly_or_not_at_all() {
        assert!(valid_tab_id("t1"));
        assert!(valid_tab_id(ALL_TAB));
        assert!(!valid_tab_id(""));
        assert!(!valid_tab_id(&"x".repeat(MAX_TAB_ID + 1)));
        assert!(!valid_tab_id("t\n1"));
    }
}
