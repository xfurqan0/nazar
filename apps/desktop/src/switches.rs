//! One window, two views, three switches (N-WP26).
//!
//! ```text
//!   canvas ── get_panes / set_panes {enabled?, agent?, view?} ──▶ PanesState
//!          ── set_tabs {active, tabs: [{id, name, kind, root}]}  (redacted roots, as drawn)
//!   panes  ── pane_context ──▶ {view, agent, debug, active, tabs: [{id, name, kind, fellBack}],
//!                               links, reveal}                    (N-WP27, `links.rs`)
//!          ── pane_set_view {view}
//!   shell  ── "panes-changed" (no payload) ──▶ both pages, which then ask again
//! ```
//!
//! **The module's switch.** On Windows the terminals' webview exists exactly when
//! `panes.enabled` is on in `desktop.json` — off on install. Turning it on creates the
//! webview there and then; turning it off while a terminal is open is **refused**, and the
//! canvas says why, because ending somebody's work is not what a settings switch does
//! (closing them, and quitting, name what would end since N-WP28, `ending.rs`). Turning it
//! off keeps the remembered arrangement (`remember.rs`). With it off nothing of the module
//! exists: no webview, no page, and the canvas fills the window as it did before N-WP24.
//!
//! **The two agent switches** are one value, `panes.agent`: `none`, `claude` or `codex`.
//! A terminal opened while it names an agent starts the shell with the agent as its first
//! command (`nazar_shell::panes::with_agent`); one opened while it is `none` starts the
//! shell and nothing else. Only a terminal the person opens is affected — the shell never
//! opens one by itself.
//!
//! **The tab and its folder.** The canvas tells the shell its tabs and which one is active
//! whenever either changes, with each project tab's root exactly as the canvas has it — the
//! **redacted** form the wire carried (`~` for home, cut at 80 characters, credentials
//! masked). The unredacted path never reaches the browser, the server or the npm package.
//! The shell turns a root back into a folder (`nazar_shell::panes::tab_folder`) when a
//! terminal is opened, and the panes page never sends or receives a project's folder: it
//! names a tab, and the shell decides where that is.
//!
//! **Events carry nothing.** Until N-WP26s both pages held `core:default`, which includes
//! emitting events to any target, so an event's payload could have come from the other page.
//! Neither may emit any more — each is granted listening and nothing else of Tauri's own
//! (`capabilities/*.json`) — and the rule stays: each page treats `panes-changed` as "ask
//! again" and reads the state through its own command.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use nazar_shell::panes::{TRUNCATION_MARK, WorkingDirectory, tab_folder};
use nazar_shell::views::{Agent, Keyboard, Pane, PaneView, focus_target};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, EventTarget, Manager, Webview};

use crate::config::PanesSettings;
use crate::webviews::{CANVAS, PANES};

/// The event both pages listen for. It carries nothing; see the module note.
pub const CHANGED_EVENT: &str = "panes-changed";

/// Whether this platform has the terminals at all. Linux and macOS are N-WP29's, and until
/// then their canvas is not even shown the switches.
pub const SUPPORTED: bool = cfg!(windows);

/// A debug build's stand-in for the agent's command, so the acceptance can prove what a
/// switch starts without starting a real `claude` or `codex`. **Read only by a debug
/// build**; a release build never looks at it.
pub const AGENT_OVERRIDE_VAR: &str = "NAZAR_PANES_AGENT_COMMAND";

/// The tab that always exists in the canvas, and the one terminals with no tab of their own
/// belong to (`packages/ui/src/workspace.ts`, `ALL_TAB`).
pub const ALL_TAB: &str = "all";

/// The most tabs the shell keeps. The canvas has no limit of its own, and a page that sent
/// a thousand must not grow the shell's memory with them.
const MAX_TABS: usize = 256;
/// The longest tab id, name and root kept. The canvas's own limits are 40 characters for a
/// name and 81 for a redacted root; these are generous bounds, not the canvas's rules.
const MAX_ID: usize = 64;
const MAX_NAME: usize = 120;
const MAX_ROOT: usize = 1024;

/// The module as it is running. The webview exists exactly when `enabled` is true.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Runtime {
    /// Whether the terminals' webview exists.
    pub enabled: bool,
    /// How the window shows the two webviews while it does.
    pub view: PaneView,
}

impl Runtime {
    /// What a start begins with: the settings, or a debug build's `--panes` /
    /// `--panes-alone`, which turn the module on for that run without writing anything.
    #[must_use]
    pub fn at_start(settings: &PanesSettings, debug_override: Option<PaneView>) -> Runtime {
        if !SUPPORTED {
            return Runtime::default();
        }
        match debug_override {
            Some(view) => Runtime {
                enabled: true,
                view,
            },
            None => Runtime {
                enabled: settings.enabled,
                view: settings.view,
            },
        }
    }

    /// The view, or `None` when the module is off.
    #[must_use]
    pub fn shown(self) -> Option<PaneView> {
        self.enabled.then_some(self.view)
    }
}

/// One canvas tab, as the shell keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TabEntry {
    id: String,
    name: String,
    kind: TabKind,
    /// The redacted root, for a project tab; empty otherwise.
    root: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TabKind {
    All,
    Manual,
    Project,
}

impl TabKind {
    fn as_str(self) -> &'static str {
        match self {
            TabKind::All => "all",
            TabKind::Manual => "manual",
            TabKind::Project => "project",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Tabs {
    active: String,
    list: Vec<TabEntry>,
}

impl Default for Tabs {
    fn default() -> Self {
        Tabs {
            active: ALL_TAB.to_owned(),
            list: vec![all_tab("All")],
        }
    }
}

fn all_tab(name: &str) -> TabEntry {
    TabEntry {
        id: ALL_TAB.to_owned(),
        name: name.to_owned(),
        kind: TabKind::All,
        root: String::new(),
    }
}

/// N-WP26's shared state.
#[derive(Default)]
pub struct Switches {
    runtime: Mutex<Runtime>,
    tabs: Mutex<Tabs>,
    /// N-WP26s: whether each project tab's folder could be found, as last looked at.
    folders: Mutex<FolderLooks>,
    /// Which webview holds the keyboard now and which held it last (`webviews.rs` records it
    /// from WebView2's own focus events).
    keyboard: Mutex<Keyboard>,
    /// Held while a change is applied, so two clicks cannot create two webviews.
    gate: Mutex<()>,
}

/// N-WP26s: the project tabs' folders, looked at **off the window's thread**.
///
/// Asking whether a folder exists can take as long as Windows likes — a root on a mapped
/// drive that is offline waits for the network — and `pane_context` used to ask for every
/// project tab, up to 256, on the thread that draws the window, every time the panes page
/// asked again. Now the folders are looked at on a thread of their own when the canvas's tabs
/// change and after a terminal opens, one look at a time, and `pane_context` reads the last
/// answer. A root not looked at yet reads as found until the look ends, which tells the panes
/// page to ask again.
#[derive(Default)]
struct FolderLooks {
    fell_back: HashMap<String, bool>,
    running: bool,
    again: bool,
}

impl Switches {
    /// The state a start begins with.
    #[must_use]
    pub fn new(runtime: Runtime) -> Switches {
        Switches {
            runtime: Mutex::new(runtime),
            ..Switches::default()
        }
    }

    /// The module as it is running now.
    #[must_use]
    pub fn runtime(&self) -> Runtime {
        self.runtime
            .lock()
            .map(|runtime| *runtime)
            .unwrap_or_default()
    }

    /// A webview took the keyboard.
    pub fn focused(&self, pane: Pane) {
        if let Ok(mut keyboard) = self.keyboard.lock() {
            keyboard.got(pane);
        }
    }

    /// A webview lost the keyboard.
    pub fn unfocused(&self, pane: Pane) {
        if let Ok(mut keyboard) = self.keyboard.lock() {
            keyboard.lost(pane);
        }
    }

    /// Where the keyboard is.
    #[must_use]
    pub fn keyboard(&self) -> Keyboard {
        self.keyboard
            .lock()
            .map(|keyboard| *keyboard)
            .unwrap_or_default()
    }

    /// Which webview should have the keyboard in the view shown now.
    #[must_use]
    pub fn focus_target(&self) -> Pane {
        focus_target(self.runtime().shown(), self.keyboard().last())
    }
}

/// The label of a webview.
#[must_use]
pub fn label(pane: Pane) -> &'static str {
    match pane {
        Pane::Canvas => CANVAS,
        Pane::Panes => PANES,
    }
}

/* ------------------------------------------------------------------ *
 * What the canvas reads and writes
 * ------------------------------------------------------------------ */

/// What the canvas paints its three switches and its view control from.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PanesState {
    /// Whether this platform has the terminals. False everywhere but Windows.
    pub supported: bool,
    /// Whether the module is on — as it is running, which a debug build's flag can differ
    /// from the file in.
    pub enabled: bool,
    /// `none`, `claude` or `codex`.
    pub agent: &'static str,
    /// `canvas`, `split` or `grid`.
    pub view: &'static str,
    /// Terminals open or opening.
    pub open: usize,
    /// Why the last change was not made, when it was not: `terminals-open`.
    pub refused: Option<&'static str>,
}

fn settings(app: &AppHandle) -> PanesSettings {
    crate::with_config(app, |config| config.panes.clone()).unwrap_or_default()
}

fn open_terminals(app: &AppHandle) -> usize {
    app.try_state::<crate::panes::Terminals>()
        .map(|terminals| terminals.count())
        .unwrap_or(0)
}

fn state(app: &AppHandle, refused: Option<&'static str>) -> PanesState {
    let runtime = app
        .try_state::<Switches>()
        .map(|switches| switches.runtime())
        .unwrap_or_default();
    PanesState {
        supported: SUPPORTED,
        enabled: runtime.enabled,
        agent: settings(app).agent.as_str(),
        view: runtime.view.as_str(),
        open: open_terminals(app),
        refused,
    }
}

/// The second lock, as `panes.rs` has one: these commands answer the canvas's webview and
/// no other, whatever a capability file says. N-WP27's two (`links.rs`) use it too.
///
/// N-WP26s: and only the page on the canvas server's exact origin in it
/// (`webviews::from_canvas_page`), since the capability matches any loopback port.
pub(crate) fn from_canvas(webview: &Webview) -> Result<(), String> {
    crate::webviews::from_canvas_page(webview)
}

/// Whether the module is on now.
pub(crate) fn module_on(app: &AppHandle) -> bool {
    app.try_state::<Switches>()
        .is_some_and(|switches| switches.runtime().enabled)
}

/// The three switches and the view, as they are.
#[tauri::command]
pub fn get_panes(app: AppHandle, webview: Webview) -> Result<PanesState, String> {
    from_canvas(&webview)?;
    Ok(state(&app, None))
}

/// Change any of the three settings, and answer with what they are **now** — which is not
/// what was asked for when the module was asked to go off with a terminal open.
#[tauri::command]
pub async fn set_panes(
    app: AppHandle,
    webview: Webview,
    enabled: Option<bool>,
    agent: Option<String>,
    view: Option<String>,
) -> Result<PanesState, String> {
    from_canvas(&webview)?;
    let agent = match agent {
        Some(word) => Some(Agent::parse(&word).ok_or_else(|| format!("no agent {word:?}"))?),
        None => None,
    };
    let view = match view {
        Some(word) => Some(PaneView::parse(&word).ok_or_else(|| format!("no view {word:?}"))?),
        None => None,
    };
    change(&app, enabled, agent, view)
}

/// Make a change and apply it to the window.
pub fn change(
    app: &AppHandle,
    enabled: Option<bool>,
    agent: Option<Agent>,
    view: Option<PaneView>,
) -> Result<PanesState, String> {
    if !SUPPORTED {
        return Ok(state(app, None));
    }
    let switches = app.state::<Switches>();
    let _gate = switches
        .gate
        .lock()
        .map_err(|_| "the terminals' settings are locked".to_owned())?;

    let before = switches.runtime();
    let mut runtime = before;
    let mut next = settings(app);
    let mut refused = None;
    if let Some(agent) = agent {
        next.agent = agent;
    }
    if let Some(view) = view {
        next.view = view;
        runtime.view = view;
    }
    if let Some(on) = enabled {
        if !on && before.enabled && open_terminals(app) > 0 {
            refused = Some("terminals-open");
        } else {
            next.enabled = on;
            runtime.enabled = on;
        }
    }

    let previous = settings(app);
    let mut save = |settings: PanesSettings| {
        crate::with_config(app, |config| config.set_panes(settings))
            .ok_or_else(|| "the settings are locked".to_owned())?
    };
    save_then_apply(&previous, next, &mut save, || {
        if let Ok(mut slot) = switches.runtime.lock() {
            *slot = runtime;
        }
        let applied = if runtime.enabled != before.enabled {
            if runtime.enabled {
                crate::webviews::open_panes(app, runtime.view)
            } else {
                crate::webviews::close_panes(app)
            }
        } else if runtime.enabled && runtime.view != before.view {
            crate::webviews::show_view(app, runtime.view)
        } else {
            Ok(())
        };
        if applied.is_err()
            && let Ok(mut slot) = switches.runtime.lock()
        {
            *slot = before;
        }
        applied
    })?;
    if !runtime.enabled && before.enabled {
        // A terminal that started opening between the count and the close has no page
        // left to show it; it goes with the page, as a reload's terminals do.
        crate::panes::close_all(app);
        // N-WP27: what the canvas told the shell about its sessions is forgotten with it.
        crate::links::forget(app);
    }
    notify(app);
    Ok(state(app, refused))
}

/// Write the settings, apply them to the window, and when the window refuses, **put the file
/// back** — so `desktop.json`, the shell's memory and what is on screen never disagree
/// (N-WP26s). Before, the file was written first and only memory was rolled back, so a
/// failed webview change left a file that the next start would have obeyed. `apply` puts
/// the memory back itself; this keeps the file. A save that fails stops it before anything
/// is applied.
fn save_then_apply<E: std::fmt::Display>(
    previous: &PanesSettings,
    next: PanesSettings,
    save: &mut dyn FnMut(PanesSettings) -> Result<bool, String>,
    apply: impl FnOnce() -> Result<(), E>,
) -> Result<(), String> {
    save(next)?;
    if let Err(error) = apply() {
        if let Err(again) = save(previous.clone()) {
            return Err(format!(
                "{error}; and the settings file could not be put back: {again}"
            ));
        }
        return Err(error.to_string());
    }
    Ok(())
}

/// N-WP27: make the grid visible for *show this pane*. From the canvas-only view the window
/// goes to the split view **for this run and without writing it**: the stored view is the
/// person's choice, a jump is not one, and the next start opens as they left it. The two
/// pages are told, so both view controls show what is on screen. Answers whether the view
/// changed; with the grid already shown, nothing moves.
pub fn show_grid(app: &AppHandle) -> Result<bool, String> {
    if !SUPPORTED {
        return Ok(false);
    }
    let switches = app.state::<Switches>();
    let _gate = switches
        .gate
        .lock()
        .map_err(|_| "the terminals' settings are locked".to_owned())?;
    let before = switches.runtime();
    if !before.enabled || before.view != PaneView::Canvas {
        return Ok(false);
    }
    let shown = Runtime {
        view: PaneView::Split,
        ..before
    };
    if let Ok(mut slot) = switches.runtime.lock() {
        *slot = shown;
    }
    if let Err(error) = crate::webviews::show_view(app, shown.view) {
        if let Ok(mut slot) = switches.runtime.lock() {
            *slot = before;
        }
        return Err(error.to_string());
    }
    notify(app);
    Ok(true)
}

/// Tell both pages that something changed; each asks again with its own command.
pub fn notify(app: &AppHandle) {
    for target in [PANES, CANVAS] {
        let _ = app.emit_to(EventTarget::webview(target), CHANGED_EVENT, ());
    }
}

/// One tab, as the canvas sends it.
#[derive(Debug, Clone, Deserialize)]
pub struct TabIn {
    id: String,
    name: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    root: Option<String>,
}

/// Cut a string to `max` characters, on a character boundary.
fn bounded(value: &str, max: usize) -> String {
    value.trim().chars().take(max).collect()
}

/// The canvas's tabs and which one is active, kept as the shell's own copy.
fn read_tabs(active: &str, tabs: &[TabIn]) -> Tabs {
    let mut list: Vec<TabEntry> = Vec::new();
    for tab in tabs {
        if list.len() >= MAX_TABS {
            break;
        }
        let id = bounded(&tab.id, MAX_ID);
        if id.is_empty() || list.iter().any(|known| known.id == id) {
            continue;
        }
        let name = bounded(&tab.name, MAX_NAME);
        if id == ALL_TAB {
            list.insert(0, all_tab(if name.is_empty() { "All" } else { &name }));
            continue;
        }
        // A root longer than any the canvas draws is not cut into a different folder: it
        // is kept as a cut one, which opens at home and says so.
        let root = match tab.root.as_deref().map(str::trim) {
            Some(root) if root.chars().count() > MAX_ROOT => TRUNCATION_MARK.to_string(),
            Some(root) => root.to_owned(),
            None => String::new(),
        };
        let project = tab.kind.as_deref() == Some("project") && !root.is_empty();
        list.push(TabEntry {
            name: if name.is_empty() { id.clone() } else { name },
            id,
            kind: if project {
                TabKind::Project
            } else {
                TabKind::Manual
            },
            root: if project { root } else { String::new() },
        });
    }
    if list.first().map(|tab| tab.kind) != Some(TabKind::All) {
        list.insert(0, all_tab("All"));
    }
    let active = bounded(active, MAX_ID);
    let active = if list.iter().any(|tab| tab.id == active) {
        active
    } else {
        ALL_TAB.to_owned()
    };
    Tabs { active, list }
}

/// The canvas's tabs changed, or which one is active did.
#[tauri::command]
pub fn set_tabs(
    app: AppHandle,
    webview: Webview,
    active: String,
    tabs: Vec<TabIn>,
) -> Result<(), String> {
    from_canvas(&webview)?;
    let next = read_tabs(&active, &tabs);
    let switches = app.state::<Switches>();
    let changed = {
        let mut slot = switches
            .tabs
            .lock()
            .map_err(|_| "the tabs are locked".to_owned())?;
        let changed = *slot != next;
        *slot = next;
        changed
    };
    if changed {
        let _ = app.emit_to(EventTarget::webview(PANES), CHANGED_EVENT, ());
        look_at_folders(&app);
    }
    // N-WP28: the canvas has said which tabs it has; an arrangement for one it does not have
    // is forgotten. Every time it says so, including the first, and never before.
    let live = switches
        .tabs
        .lock()
        .map(|tabs| tabs.list.iter().map(|tab| tab.id.clone()).collect())
        .unwrap_or_default();
    crate::remember::canvas_tabs(&app, live);
    Ok(())
}

/// N-WP28: whether the canvas has a tab of this id now. Before it has said anything, only All.
#[must_use]
pub fn has_tab(app: &AppHandle, id: &str) -> bool {
    app.try_state::<Switches>().is_some_and(|switches| {
        switches
            .tabs
            .lock()
            .is_ok_and(|tabs| tabs.list.iter().any(|tab| tab.id == id))
    })
}

/// N-WP28: whether the grid is on screen — the module on, a view that shows it, and the
/// window shown. A start in the tray, the canvas view and a window hidden to the tray are not.
#[must_use]
pub fn grid_shown(app: &AppHandle) -> bool {
    let shows_grid = app
        .try_state::<Switches>()
        .and_then(|switches| switches.runtime().shown())
        .is_some_and(|view| view != PaneView::Canvas);
    shows_grid
        && crate::webviews::main_window(app)
            .and_then(|window| window.is_visible().ok())
            .unwrap_or(false)
}

/// N-WP26s: look at every project tab's folder on a thread of its own, and tell the panes
/// page when an answer changed. One look at a time; a request during one runs another after.
pub fn look_at_folders(app: &AppHandle) {
    let Some(switches) = app.try_state::<Switches>() else {
        return;
    };
    {
        let Ok(mut looks) = switches.folders.lock() else {
            return;
        };
        if looks.running {
            looks.again = true;
            return;
        }
        looks.running = true;
    }
    let handle = app.clone();
    let spawned = std::thread::Builder::new()
        .name("nazar-tab-folders".into())
        .spawn(move || {
            let switches = handle.state::<Switches>();
            loop {
                let roots: Vec<String> = switches
                    .tabs
                    .lock()
                    .map(|tabs| {
                        tabs.list
                            .iter()
                            .filter(|tab| tab.kind == TabKind::Project)
                            .map(|tab| tab.root.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                let home = home(&handle);
                let looked: HashMap<String, bool> = roots
                    .into_iter()
                    .map(|root| {
                        let fell_back = tab_folder(&root, home.as_deref(), &Path::is_dir).fell_back;
                        (root, fell_back)
                    })
                    .collect();
                let (changed, again) = match switches.folders.lock() {
                    Ok(mut looks) => {
                        let changed = looks.fell_back != looked;
                        looks.fell_back = looked;
                        let again = std::mem::take(&mut looks.again);
                        looks.running = again;
                        (changed, again)
                    }
                    Err(_) => (false, false),
                };
                if changed {
                    let _ = handle.emit_to(EventTarget::webview(PANES), CHANGED_EVENT, ());
                }
                if !again {
                    return;
                }
            }
        });
    if spawned.is_err()
        && let Ok(mut looks) = switches.folders.lock()
    {
        looks.running = false;
    }
}

/* ------------------------------------------------------------------ *
 * What the panes page reads
 * ------------------------------------------------------------------ */

/// One tab, as the panes page sees it: a name and whether its folder could be found —
/// **never the folder itself**.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TabOut {
    id: String,
    name: String,
    kind: &'static str,
    fell_back: bool,
}

/// Everything the panes page needs to draw its bar and choose a tab.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaneContext {
    view: &'static str,
    agent: &'static str,
    /// Whether this is a debug build: the page installs its acceptance hook only then.
    debug: bool,
    active: String,
    tabs: Vec<TabOut>,
    /// N-WP27: each linked pane's session — the card's name, its provider, its state and how
    /// many are linked — by terminal id. Never a session id, a pid or a folder.
    links: Vec<crate::links::PaneLinkOut>,
    /// N-WP27: the pane the canvas last asked to be shown, with a serial the page compares.
    reveal: Option<crate::links::Reveal>,
    /// N-WP26s: the generation this page names when it opens a terminal. A reload — or the
    /// module going off and on — starts a new one, and a request naming an older one opens
    /// nothing.
    generation: u64,
    /// N-WP28: whether the grid is on screen now ([`grid_shown`]); the page brings a tab's
    /// arrangement back only then.
    shown: bool,
    /// N-WP28: the quit question out, if one is.
    ask: Option<crate::ending::Question>,
    /// N-WP28: the words of the one control the page gained, in the machine's language.
    strings: PageStrings,
}

/// The page's own words that come from the locale files (N-WP28).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageStrings {
    close_all: String,
    close_all_title: String,
}

fn page_strings() -> PageStrings {
    let strings = crate::i18n::shell_catalog();
    PageStrings {
        close_all: strings.text("panes.closeAll"),
        close_all_title: strings.text("panes.closeAllTitle"),
    }
}

fn home(app: &AppHandle) -> Option<std::path::PathBuf> {
    app.path().home_dir().ok()
}

/// The panes page's view of the module. Reads only what the shell already holds: no disk
/// (N-WP26s, `FolderLooks`).
pub fn context(app: &AppHandle) -> PaneContext {
    let switches = app.state::<Switches>();
    let tabs = switches
        .tabs
        .lock()
        .map(|tabs| tabs.clone())
        .unwrap_or_default();
    let looked = switches
        .folders
        .lock()
        .map(|looks| looks.fell_back.clone())
        .unwrap_or_default();
    let (links, reveal) = crate::links::for_page(app);
    let generation = app
        .try_state::<crate::panes::Terminals>()
        .map_or(0, |terminals| terminals.generation());
    PaneContext {
        links,
        reveal,
        generation,
        shown: grid_shown(app),
        ask: crate::ending::for_page(app),
        strings: page_strings(),
        view: switches.runtime().view.as_str(),
        agent: settings(app).agent.as_str(),
        debug: cfg!(debug_assertions),
        active: tabs.active,
        tabs: tabs
            .list
            .iter()
            .map(|tab| TabOut {
                id: tab.id.clone(),
                name: tab.name.clone(),
                kind: tab.kind.as_str(),
                fell_back: tab.kind == TabKind::Project
                    && looked.get(&tab.root).copied().unwrap_or(false),
            })
            .collect(),
    }
}

/// Where a terminal opened in `tab` starts: the project's folder, or home.
pub fn folder_for(app: &AppHandle, tab: Option<&str>) -> WorkingDirectory {
    let root = tab
        .and_then(|id| {
            let switches = app.state::<Switches>();
            let tabs = switches.tabs.lock().ok()?;
            tabs.list
                .iter()
                .find(|known| known.id == id && known.kind == TabKind::Project)
                .map(|known| known.root.clone())
        })
        .unwrap_or_default();
    tab_folder(&root, home(app).as_deref(), &Path::is_dir)
}

/// What a new terminal runs besides its shell: nothing, or the switched-on agent's command.
pub fn agent_command(app: &AppHandle) -> Option<String> {
    let command = settings(app).agent.command()?;
    if cfg!(debug_assertions)
        && let Some(stand_in) =
            std::env::var_os(AGENT_OVERRIDE_VAR).filter(|value| !value.is_empty())
    {
        return Some(stand_in.to_string_lossy().into_owned());
    }
    Some(command.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(id: &str, name: &str, kind: Option<&str>, root: Option<&str>) -> TabIn {
        TabIn {
            id: id.to_owned(),
            name: name.to_owned(),
            kind: kind.map(str::to_owned),
            root: root.map(str::to_owned),
        }
    }

    #[test]
    fn a_start_follows_the_file_and_a_debug_flag_turns_the_module_on_for_one_run() {
        let off = PanesSettings::default();
        let on = PanesSettings {
            enabled: true,
            view: PaneView::Canvas,
            ..PanesSettings::default()
        };
        if SUPPORTED {
            assert_eq!(Runtime::at_start(&off, None).shown(), None);
            assert_eq!(Runtime::at_start(&on, None).shown(), Some(PaneView::Canvas));
            assert_eq!(
                Runtime::at_start(&off, Some(PaneView::Grid)).shown(),
                Some(PaneView::Grid)
            );
        } else {
            assert_eq!(Runtime::at_start(&on, Some(PaneView::Grid)).shown(), None);
        }
    }

    #[test]
    fn the_tabs_always_start_with_all_and_keep_a_root_only_for_a_project() {
        let tabs = read_tabs(
            "t2",
            &[
                tab("t1", "notes", Some("manual"), Some(r"~\ignored")),
                tab("all", "All", Some("manual"), None),
                tab("t2", "nazar", Some("project"), Some(r"~\src\nazar")),
                tab("t2", "again", Some("project"), Some(r"~\elsewhere")),
                tab("t3", "rootless", Some("project"), None),
                tab("", "nameless", None, None),
            ],
        );
        let ids: Vec<&str> = tabs.list.iter().map(|tab| tab.id.as_str()).collect();
        assert_eq!(ids, ["all", "t1", "t2", "t3"]);
        assert_eq!(tabs.active, "t2");
        assert_eq!(tabs.list[1].kind, TabKind::Manual);
        assert_eq!(tabs.list[1].root, "", "a manual tab owns no folder");
        assert_eq!(tabs.list[2].kind, TabKind::Project);
        assert_eq!(tabs.list[2].root, r"~\src\nazar", "the first t2 wins");
        assert_eq!(
            tabs.list[3].kind,
            TabKind::Manual,
            "a project with no root is manual"
        );

        let unknown = read_tabs("gone", &[tab("t1", "one", None, None)]);
        assert_eq!(unknown.active, ALL_TAB, "an active tab nobody sent is All");
        assert_eq!(
            unknown.list[0],
            all_tab("All"),
            "All is there even when not sent"
        );
    }

    #[test]
    fn the_three_canvas_commands_are_declared_registered_and_granted_to_the_canvas_alone() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let build = std::fs::read_to_string(dir.join("build.rs")).expect("build.rs");
        let main = std::fs::read_to_string(dir.join("src").join("main.rs")).expect("main.rs");
        for command in ["get_panes", "set_panes", "set_tabs"] {
            assert!(
                build.contains(&format!("\"{command}\"")),
                "build.rs: {command}"
            );
            assert!(
                main.contains(&format!("switches::{command}")),
                "main.rs: {command}"
            );
            let permission = format!("\"allow-{}\"", command.replace('_', "-"));
            let mut granted_by = Vec::new();
            for entry in std::fs::read_dir(dir.join("capabilities")).expect("capabilities") {
                let path = entry.expect("an entry").path();
                let text = std::fs::read_to_string(&path).expect("readable");
                if text.contains(&permission) {
                    granted_by.push(path.file_name().map(|n| n.to_string_lossy().into_owned()));
                }
            }
            assert_eq!(granted_by, [Some("canvas.json".to_owned())], "{command}");
        }
    }

    /// N-WP26s: the file and the window agree. A window change that fails puts the file
    /// back, and a save that fails changes nothing on screen.
    #[test]
    fn a_change_the_window_refuses_leaves_the_file_as_it_was() {
        let previous = PanesSettings::default();
        let next = PanesSettings {
            enabled: true,
            ..PanesSettings::default()
        };

        // The file, as a record of every write.
        let mut file: Vec<PanesSettings> = Vec::new();
        let mut save = |settings: PanesSettings| -> Result<bool, String> {
            file.push(settings);
            Ok(true)
        };
        let outcome = save_then_apply(&previous, next.clone(), &mut save, || {
            Err::<(), _>("the webview could not be created")
        });
        assert_eq!(outcome, Err("the webview could not be created".to_owned()));
        assert_eq!(file, [next.clone(), previous.clone()]);
        assert_eq!(
            file.last(),
            Some(&previous),
            "the file ends as it was before"
        );

        let mut file: Vec<PanesSettings> = Vec::new();
        let mut save = |settings: PanesSettings| -> Result<bool, String> {
            file.push(settings);
            Ok(true)
        };
        assert_eq!(
            save_then_apply(&previous, next.clone(), &mut save, || Ok::<(), String>(())),
            Ok(())
        );
        assert_eq!(
            file,
            std::slice::from_ref(&next),
            "a change that applies is written once"
        );

        let mut applied = false;
        let mut refuse = |_: PanesSettings| -> Result<bool, String> { Err("disk full".into()) };
        assert!(
            save_then_apply(&previous, next.clone(), &mut refuse, || {
                applied = true;
                Ok::<(), String>(())
            })
            .is_err()
        );
        assert!(!applied, "nothing is applied that was not written");

        // Both failing says both.
        let mut writes = 0;
        let mut first_only = |_: PanesSettings| -> Result<bool, String> {
            writes += 1;
            if writes == 1 {
                Ok(true)
            } else {
                Err("disk full".into())
            }
        };
        let both = save_then_apply(&previous, next, &mut first_only, || {
            Err::<(), _>("no webview")
        })
        .expect_err("fails");
        assert!(both.contains("no webview") && both.contains("could not be put back"));
    }

    #[test]
    fn the_tabs_kept_are_bounded_whatever_the_page_sends() {
        let many: Vec<TabIn> = (0..(MAX_TABS + 50))
            .map(|n| {
                tab(
                    &format!("t{n}"),
                    &"x".repeat(500),
                    Some("project"),
                    Some(&"~/y".repeat(900)),
                )
            })
            .collect();
        let tabs = read_tabs(&"z".repeat(500), &many);
        assert!(tabs.list.len() <= MAX_TABS + 1);
        assert!(
            tabs.list
                .iter()
                .all(|tab| tab.name.chars().count() <= MAX_NAME
                    && tab.root.chars().count() <= MAX_ROOT
                    && tab.id.chars().count() <= MAX_ID)
        );
    }
}
