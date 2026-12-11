//! Card and pane, linked (N-WP27).
//!
//! ```text
//!   canvas ── set_sessions [{id, provider, pid, name, state, cwd?, startedAt?}] ──▶ Linker
//!          ── show_in_panes {session} ──▶ {linked, viewChanged}
//!   shell  ── one snapshot + the panes' shells ──▶ nazar_shell::link ──▶ badges
//!          ── "panes-changed" (no payload) ──▶ panes page ── pane_context ──▶ {links, reveal}
//! ```
//!
//! **Where the link is computed: here, from metadata only.** The canvas knows the sessions
//! and the shell knows the terminals; the canvas tells the shell the live, local sessions it
//! draws — an id, a provider, a pid, the card's name and its state word, and for Codex the
//! redacted folder and the start time — and the shell decides which pane each runs in
//! (`nazar_shell::link`). No terminal byte is read for it, here or on either page.
//!
//! **What the shell keeps, and where.** In this process's memory and nowhere else: never in
//! `desktop.json`, never on the console — a debug build prints counts and a duration, never
//! a name or an id — and forgotten when the module goes off. The card names come from the
//! canvas's browser storage (`packages/ui/src/names.ts`), and this is the one place outside
//! the browser they reach: the shell on the same machine, to draw them on the pane.
//!
//! **When it is recomputed.** When the canvas sends a session list that differs from the
//! last one, when a pane opens or closes or its shell exits, before a jump is answered, and
//! every [`RECHECK`] **only while** the module is on, a pane is open and a session is known —
//! the one thing a timer catches that nothing else announces is a process starting or ending
//! under a pane while the session list stays the same. One worker thread, started the first
//! time the module is on and something changes; with the module off it is never started,
//! and once started it sleeps on a condition variable with no timeout whenever the three
//! conditions do not all hold. No timer runs while the module is off.
//!
//! **The jump becomes *show this pane* (`show_in_panes`).** A session linked to a pane is
//! shown in the grid instead of raising an outside window: from the canvas-only view the
//! window switches to the split view **for this run only** — the stored view is the
//! person's choice and a jump does not rewrite it — the panes page brings that pane's tab
//! forward, restores a zoom that hides it, marks the pane and puts the keyboard in its
//! terminal. A session not linked answers `linked: false`, and the canvas runs the jump it
//! always ran. The canvas gains the power to make the grid visible and to have it show and
//! focus a pane it names **by session**; it still cannot open, write to, read, resize or
//! close a terminal, and it never learns a terminal's id.

use std::path::Path;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use nazar_shell::link::{Badge, Link, RawSession, Session, badges, link, read_sessions};
use nazar_shell::panes::tab_folder;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, EventTarget, Manager, Webview};

use crate::panes::{Terminals, process_created_ms, process_snapshot};
use crate::switches::{self, CHANGED_EVENT, Switches};
use crate::webviews::PANES;

/// How often the link is checked again while the module is on, a pane is open and a
/// session is known. One process snapshot and a handful of `OpenProcess` calls per pass;
/// N-WP27 measured the pass (PROJECT.md §8).
pub const RECHECK: Duration = Duration::from_secs(2);

/// The links and what they were computed from.
#[derive(Default)]
pub struct Linker {
    inner: Mutex<Inner>,
    wake: Condvar,
}

#[derive(Default)]
struct Inner {
    /// The canvas's live, local sessions, as last sent.
    sessions: Vec<Session>,
    links: Vec<Link>,
    badges: Vec<Badge>,
    /// Something changed since the last pass.
    dirty: bool,
    /// Whether the worker thread exists.
    worker: bool,
    /// N-WP26s: the shell is quitting; the worker ends and none is started again.
    stopping: bool,
    /// The last pane the canvas asked to be shown, for the panes page.
    reveal: Option<Reveal>,
    serial: u64,
}

/// A request to the panes page: show this terminal. The serial tells a new request from
/// one the page already handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reveal {
    terminal: u32,
    serial: u64,
}

/// One session as the canvas sends it. Everything the canvas could get wrong is read
/// tolerantly here and checked in `nazar_shell::link::read_sessions`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionIn {
    id: String,
    provider: String,
    #[serde(default)]
    pid: Option<f64>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    started_at: Option<f64>,
    #[serde(default)]
    host: Option<String>,
}

impl SessionIn {
    fn raw(self) -> RawSession {
        let pid = self
            .pid
            .filter(|pid| pid.is_finite() && pid.fract() == 0.0 && *pid >= 1.0)
            .filter(|pid| *pid <= f64::from(u32::MAX))
            // Checked above: a whole number from 1 to u32::MAX.
            .map(|pid| pid as u64);
        RawSession {
            id: self.id,
            provider: self.provider,
            pid,
            name: self.name,
            state: self.state,
            cwd: self.cwd,
            started_at: self.started_at,
            host: self.host,
        }
    }
}

/// One linked pane, as the panes page draws its title bar.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaneLinkOut {
    terminal: u32,
    name: String,
    provider: &'static str,
    state: &'static str,
    count: usize,
}

/// What `show_in_panes` answers.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    /// Whether the session is linked to a pane, which is then shown.
    linked: bool,
    /// Whether the window went from the canvas alone to the split view to show it.
    view_changed: bool,
}

fn module_on(app: &AppHandle) -> bool {
    app.try_state::<Switches>()
        .is_some_and(|switches| switches.runtime().enabled)
}

/// N-WP26s: the most sessions a list may carry before it is refused outright rather than
/// cut. `read_sessions` keeps at most `MAX_SESSIONS`; a list several times longer is not a
/// canvas's, and is not walked.
const MAX_SESSIONS_SENT: usize = 4 * nazar_shell::link::MAX_SESSIONS;

/* ------------------------------------------------------------------ *
 * The canvas's two commands
 * ------------------------------------------------------------------ */

/// The canvas's live, local sessions, sent whenever what the panes need of them changes.
#[tauri::command]
pub fn set_sessions(
    app: AppHandle,
    webview: Webview,
    sessions: Vec<SessionIn>,
) -> Result<(), String> {
    switches::from_canvas(&webview)?;
    if sessions.len() > MAX_SESSIONS_SENT {
        return Err(format!(
            "{} sessions is more than a canvas sends",
            sessions.len()
        ));
    }
    let kept = read_sessions(sessions.into_iter().map(SessionIn::raw));
    let linker = app.state::<Linker>();
    {
        let mut inner = linker
            .inner
            .lock()
            .map_err(|_| "the links are locked".to_owned())?;
        if inner.sessions == kept {
            return Ok(());
        }
        inner.sessions = kept;
    }
    poke(&app);
    Ok(())
}

/// *Show this pane*: the jump, for a session linked to a pane. Not linked — the module is
/// off, the session is not in a pane, or nobody can tell which — answers `linked: false`
/// and changes nothing.
#[tauri::command]
pub async fn show_in_panes(
    app: AppHandle,
    webview: Webview,
    session: String,
) -> Result<Shown, String> {
    switches::from_canvas(&webview)?;
    let missed = Shown {
        linked: false,
        view_changed: false,
    };
    if !module_on(&app) || session.chars().count() > nazar_shell::link::MAX_ID {
        return Ok(missed);
    }
    // The answer is the machine's now, not the last pass's. N-WP26s: a pass takes a process
    // snapshot and can look at folders, so it runs on a blocking thread, not on the threads
    // every terminal's commands share.
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || recompute(&handle))
        .await
        .map_err(|error| error.to_string())?;
    let linker = app.state::<Linker>();
    let terminal = {
        let inner = linker
            .inner
            .lock()
            .map_err(|_| "the links are locked".to_owned())?;
        inner
            .links
            .iter()
            .find(|link| link.session == session)
            .map(|link| link.terminal)
    };
    let Some(terminal) = terminal else {
        return Ok(missed);
    };
    let view_changed = switches::show_grid(&app)?;
    if let Ok(mut inner) = linker.inner.lock() {
        inner.serial += 1;
        inner.reveal = Some(Reveal {
            terminal,
            serial: inner.serial,
        });
    }
    let _ = app.emit_to(EventTarget::webview(PANES), CHANGED_EVENT, ());
    crate::webviews::focus_panes(&app);
    if cfg!(debug_assertions) {
        eprintln!(
            "nazar-desktop: show this pane: terminal {terminal}{}",
            if view_changed {
                "; the split view shown for this run"
            } else {
                ""
            }
        );
    }
    Ok(Shown {
        linked: true,
        view_changed,
    })
}

/* ------------------------------------------------------------------ *
 * What the panes page reads
 * ------------------------------------------------------------------ */

/// The linked panes and the last *show this pane*, for `pane_context`.
pub fn for_page(app: &AppHandle) -> (Vec<PaneLinkOut>, Option<Reveal>) {
    let Some(linker) = app.try_state::<Linker>() else {
        return (Vec::new(), None);
    };
    let Ok(inner) = linker.inner.lock() else {
        return (Vec::new(), None);
    };
    let links = inner
        .badges
        .iter()
        .map(|badge| PaneLinkOut {
            terminal: badge.terminal,
            name: badge.name.clone(),
            provider: badge.provider.as_str(),
            state: badge.activity.as_str(),
            count: badge.count,
        })
        .collect();
    (links, inner.reveal)
}

/* ------------------------------------------------------------------ *
 * The worker
 * ------------------------------------------------------------------ */

/// Something the link depends on changed: recompute soon. Starts the worker the first time
/// the module is on.
pub fn poke(app: &AppHandle) {
    let Some(linker) = app.try_state::<Linker>() else {
        return;
    };
    let Ok(mut inner) = linker.inner.lock() else {
        return;
    };
    inner.dirty = true;
    if !inner.worker && !inner.stopping && module_on(app) {
        let handle = app.clone();
        inner.worker = std::thread::Builder::new()
            .name("nazar-links".into())
            .spawn(move || work(&handle))
            .is_ok();
    }
    linker.wake.notify_all();
}

/// The module went off: everything the canvas told the shell is forgotten.
pub fn forget(app: &AppHandle) {
    if let Some(linker) = app.try_state::<Linker>()
        && let Ok(mut inner) = linker.inner.lock()
    {
        inner.sessions.clear();
        inner.links.clear();
        inner.badges.clear();
        inner.reveal = None;
    }
}

/// N-WP26s: the shell is quitting. The worker wakes, sees it and ends, and is never started
/// again; a pass already running finishes on its own copy of the inputs and holds no lock
/// the window's thread waits on.
pub fn shut_down(app: &AppHandle) {
    if let Some(linker) = app.try_state::<Linker>() {
        if let Ok(mut inner) = linker.inner.lock() {
            inner.stopping = true;
        }
        linker.wake.notify_all();
    }
}

/// Whether the slow timer should run: the module on, a pane open, a session known.
fn timer_wanted(app: &AppHandle, inner: &Inner) -> bool {
    !inner.sessions.is_empty()
        && module_on(app)
        && app
            .try_state::<Terminals>()
            .is_some_and(|terminals| terminals.count() > 0)
}

fn work(app: &AppHandle) {
    let linker = app.state::<Linker>();
    loop {
        {
            let Ok(mut inner) = linker.inner.lock() else {
                return;
            };
            while !inner.dirty && !inner.stopping {
                if timer_wanted(app, &inner) {
                    let Ok((next, waited)) = linker.wake.wait_timeout(inner, RECHECK) else {
                        return;
                    };
                    inner = next;
                    if waited.timed_out() {
                        inner.dirty = true;
                    }
                } else {
                    inner = match linker.wake.wait(inner) {
                        Ok(next) => next,
                        Err(_) => return,
                    };
                }
            }
            if inner.stopping {
                inner.worker = false;
                return;
            }
            inner.dirty = false;
        }
        recompute(app);
    }
}

/// N-WP28: what closing `terminals` would end, from a snapshot taken now — the links the
/// sessions the canvas sent give, and any agent process under a pane no card accounts for
/// (`nazar_shell::link::would_end`). Blocking: call it off the window's thread.
pub fn ending(app: &AppHandle, terminals: &[u32]) -> Vec<nazar_shell::link::PaneAgents> {
    let sessions = app
        .try_state::<Linker>()
        .and_then(|linker| linker.inner.lock().ok().map(|inner| inner.sessions.clone()))
        .unwrap_or_default();
    let shells = app
        .try_state::<Terminals>()
        .map(|terminals| terminals.shells())
        .unwrap_or_default();
    if shells.is_empty() || terminals.is_empty() {
        return Vec::new();
    }
    let started = Instant::now();
    let table = process_snapshot();
    let home = app.path().home_dir().ok();
    let folder_of = |cwd: &str| {
        let folder = tab_folder(cwd, home.as_deref(), &Path::is_dir);
        if folder.fell_back { None } else { folder.path }
    };
    let links = if sessions.is_empty() {
        Vec::new()
    } else {
        link(&sessions, &shells, &table, &process_created_ms, &folder_of)
    };
    let ends = nazar_shell::link::would_end(
        terminals,
        &links,
        &sessions,
        &shells,
        &table,
        &process_created_ms,
    );
    if cfg!(debug_assertions) {
        // Counts and a duration only.
        eprintln!(
            "nazar-desktop: what ends: {} terminal(s) asked, {} with an agent, {} agent(s); {} µs",
            terminals.len(),
            ends.len(),
            ends.iter().map(|pane| pane.agents.len()).sum::<usize>(),
            started.elapsed().as_micros()
        );
    }
    ends
}

/// One pass: the panes' shells, one snapshot, the link, and the page told when what it
/// draws changed.
fn recompute(app: &AppHandle) {
    let Some(linker) = app.try_state::<Linker>() else {
        return;
    };
    let sessions = match linker.inner.lock() {
        Ok(inner) => inner.sessions.clone(),
        Err(_) => return,
    };
    let shells = app
        .try_state::<Terminals>()
        .map(|terminals| terminals.shells())
        .unwrap_or_default();
    let started = Instant::now();
    let links = if shells.is_empty() || sessions.is_empty() {
        Vec::new()
    } else {
        let table = process_snapshot();
        let snapped = started.elapsed();
        let home = app.path().home_dir().ok();
        // A card's redacted folder, turned back into one the way a tab's root is; a cut, a
        // masked or a missing one is no folder, and links nothing.
        let folder_of = |cwd: &str| {
            let folder = tab_folder(cwd, home.as_deref(), &Path::is_dir);
            if folder.fell_back { None } else { folder.path }
        };
        let links = link(&sessions, &shells, &table, &process_created_ms, &folder_of);
        if cfg!(debug_assertions) {
            // Counts and durations only: never a name, an id or a folder.
            eprintln!(
                "nazar-desktop: link pass: {} terminal(s), {} session(s), {} linked, {} processes; snapshot {} µs, pass {} µs",
                shells.len(),
                sessions.len(),
                links.len(),
                table.len(),
                snapped.as_micros(),
                started.elapsed().as_micros()
            );
        }
        links
    };
    let shown = badges(&links, &sessions);
    let changed = match linker.inner.lock() {
        Ok(mut inner) => {
            let changed = inner.badges != shown;
            inner.links = links;
            inner.badges = shown;
            changed
        }
        Err(_) => false,
    };
    if changed {
        let _ = app.emit_to(EventTarget::webview(PANES), CHANGED_EVENT, ());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pid_is_read_only_as_a_whole_number_a_process_can_have() {
        let read = |pid: Option<f64>| {
            SessionIn {
                id: "s".into(),
                provider: "claude".into(),
                pid,
                name: String::new(),
                state: String::new(),
                cwd: None,
                started_at: None,
                host: None,
            }
            .raw()
            .pid
        };
        assert_eq!(read(Some(4242.0)), Some(4242));
        for odd in [
            None,
            Some(0.0),
            Some(-3.0),
            Some(1.5),
            Some(f64::NAN),
            Some(f64::INFINITY),
            Some(f64::from(u32::MAX) + 1.0),
        ] {
            assert_eq!(read(odd), None, "{odd:?}");
        }
    }

    #[test]
    fn the_two_link_commands_are_declared_registered_and_granted_to_the_canvas_alone() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let build = std::fs::read_to_string(dir.join("build.rs")).expect("build.rs");
        let main = std::fs::read_to_string(dir.join("src").join("main.rs")).expect("main.rs");
        for command in ["set_sessions", "show_in_panes"] {
            assert!(
                build.contains(&format!("\"{command}\"")),
                "build.rs: {command}"
            );
            assert!(
                main.contains(&format!("links::{command}")),
                "main.rs: {command}"
            );
            assert!(
                !command.starts_with("pane_"),
                "a canvas command is never named like a terminal command"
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

    #[test]
    fn the_console_never_carries_a_name_or_an_id() {
        // The two debug prints in this file say counts, durations and a terminal number.
        // A print that took a session's name, id or folder would put the person's words on
        // a console somebody can copy into a bug report.
        let source = std::fs::read_to_string(
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("src")
                .join("links.rs"),
        )
        .expect("links.rs");
        let code = source.split("#[cfg(test)]").next().unwrap_or_default();
        for print in code.split("eprintln!(").skip(1) {
            let call = print.split(");").next().unwrap_or_default();
            for forbidden in [".name", ".id", "cwd", "session)", "sessions["] {
                assert!(
                    !call.contains(forbidden),
                    "a debug print names {forbidden}: {call}"
                );
            }
        }
    }
}
