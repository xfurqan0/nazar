//! Terminals for the panes module (N-WP24): open one in a folder, write to it, resize it,
//! close it — and nothing it starts outlives the shell.
//!
//! ```text
//!   panes page ── pane_open {tab, cols, rows, generation, channel} ──▶ {id, fellBack}
//!              ── pane_write {id, data} / pane_write_bytes {id, data: [u8]}
//!              ── pane_resize {id, cols, rows} / pane_close {id}
//!              ── pane_ack {id, bytes}                       (N-WP25: parsed by xterm.js)
//!              ── pane_context / pane_set_view {view}        (N-WP26: the tabs, the view)
//!
//!   ConPTY ──read 64 KiB──▶ reader thread ──▶ buffer ──▶ sender thread ──"base64"…──▶ Channel
//!            ▲ waits while ACK_WINDOW is unacknowledged   (at most one batch per FRAME while busy,
//!                                                          each in messages of ≤ 6,000 bytes)
//!   page ──pane_write──▶ InputQueue ──its own thread──▶ ConPTY's input    (N-WP26s: in order)
//!   shell ──exit──▶ waiter thread ──▶ ClosePseudoConsole ──▶ EOF ──▶ {"exit": code} ──▶ Channel
//! ```
//!
//! **Output never leaves the panes webview (N-WP26s).** A channel message Tauri 2.11 judges
//! too large to hand to the page directly waits in one queue the whole application shares,
//! and any webview can fetch from it by number — the canvas's included. So every output
//! message is a JSON string of base64 under Tauri's limit for direct delivery
//! (`nazar_shell::panes::output_messages`), and no terminal byte ever enters that queue.
//!
//! **Back-pressure (N-WP25).** The page acknowledges every byte once xterm.js has parsed it,
//! and a terminal's reader stops reading while `nazar_shell::panes::ACK_WINDOW` or more is
//! unacknowledged. ConPTY's pipe then fills and the program writing to it blocks, which is what a real
//! terminal does to a program that writes faster than it can be drawn. Without it, twelve
//! terminals flooding at once left the screen more than a second behind the shells, and
//! falling further, and a quiet terminal's echo queued behind them (`docs/PROJECT.md` §8).
//!
//! **Bytes from the page (N-WP25).** `pane_write` takes a string, which is what keys, pastes
//! and a terminal's answers are. xterm.js's mouse reports in the X10 encoding are bytes,
//! one of them above 0x7f for any column past 95, and a string would send that byte as its
//! two-byte UTF-8 encoding; `pane_write_bytes` takes them as they are.
//!
//! Everything this file *decides* — ids, the folder, the shell, the pacing, the size — is
//! in `nazar_shell::panes`, where it is tested on three operating systems. What is here is
//! the half that needs a pseudo-terminal and a kernel.
//!
//! **One `Channel` per terminal.** Tauri's events are for small JSON payloads; a channel is
//! an ordered stream, and N-WP22 measured one keeping up with ConPTY's own speed (with raw
//! bytes; N-WP26s moved it to base64 strings and measured again, `docs/PROJECT.md` §8). The bytes go from here to the panes page and nowhere else: never to the
//! canvas, never into the data engine, never parsed (`docs/PANES.md`, "What it
//! inherits"). The last message on a channel is `{"exit": <code or null>}`, sent after
//! the last byte, so the page can tell a terminal that ended from one that is quiet.
//!
//! **Who may call these.** The webview labelled `panes`, on the application's own origin
//! (`capabilities/panes.json`). Each command checks the label again — the access-control
//! list is the lock and this is the second one, for the day a capability file is edited
//! carelessly. The test at the bottom of this file is the third: it reads every
//! capability and fails if a pane command is granted anywhere else, by window, or to a
//! remote origin.
//!
//! **Platforms.** Windows only, like the jump: ConPTY and a job object are what N-WP22
//! measured. Everywhere else every command answers with a sentence and spawns nothing;
//! N-WP29 is the port.

use nazar_shell::panes::{OPEN_FAILED, working_directory};
use nazar_shell::views::PaneView;
use serde::Serialize;
use serde_json::json;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Manager, State, Webview};

use crate::switches;
use crate::webviews::PANES;

pub use platform::{Terminals, process_created_ms, process_snapshot};

/// The second lock: a command that arrived from any webview but the panes page is refused
/// here even if a capability file was edited to let it through. N-WP28's three commands
/// (`remember.rs`, `ending.rs`) ask it too.
pub(crate) fn from_panes(webview: &Webview) -> Result<(), String> {
    if webview.label() == PANES {
        Ok(())
    } else {
        Err(format!(
            "terminals are opened only by the panes page, not by \"{}\"",
            webview.label()
        ))
    }
}

/// What `pane_open` answers.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Opened {
    /// The terminal's id.
    id: u32,
    /// True when the tab's folder could not be found and the terminal opened at home.
    fell_back: bool,
}

/// Open a terminal for canvas tab `tab` at `cols` × `rows`, streaming its output to
/// `channel`, and answer with its id.
///
/// **The shell decides the folder (N-WP26)**: a project tab's, from the root the canvas
/// told it (`switches.rs`), or home for All, a manual tab, a tab nobody told it about and a
/// root that does not lead to a folder — and the answer says when it fell back. The page
/// names a tab, never a folder. `cwd` is a **debug build's** way to name one anyway, kept for
/// N-WP24's acceptance; a release build refuses it.
///
/// And the agent switches: with `claude` or `codex` on, the shell starts that program first.
///
/// **N-WP26s.** `generation` is the one `pane_context` gave this page: a request a page made
/// before it reloaded — or before the module went off and on — opens nothing. The module off
/// opens nothing either. The folder is looked at and the shell spawned on a blocking thread,
/// never on the threads every terminal's commands share. And whatever goes wrong, the page
/// is told a fixed sentence: a spawn's own error can carry the folder.
///
/// **N-WP28: `slot`** is a terminal a restore handed this page (`remember.rs`): it opens in
/// the folder the shell stored for it — at home, saying so, when that folder has gone — as a
/// **plain shell whatever the agent switch says**, and nothing is typed into it. A slot is
/// taken once, by the page it was handed to.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn pane_open(
    app: AppHandle,
    webview: Webview,
    tab: Option<String>,
    cwd: Option<String>,
    slot: Option<u32>,
    cols: u16,
    rows: u16,
    generation: u64,
    channel: Channel<InvokeResponseBody>,
) -> Result<Opened, String> {
    from_panes(&webview)?;
    if !switches::module_on(&app) {
        return Err("the terminals are switched off".into());
    }
    if cwd.is_some() && !cfg!(debug_assertions) {
        return Err("a terminal opens in its tab's folder, which the shell decides".into());
    }
    if cwd.is_some() && slot.is_some() {
        return Err("a restored terminal opens where it was".into());
    }
    let restored = match slot {
        Some(slot) => Some(crate::remember::take_slot(&app, generation, slot)?),
        None => None,
    };
    // N-WP28: a restored terminal never starts an agent, whatever the switch says.
    let agent = if restored.is_some() {
        None
    } else {
        switches::agent_command(&app)
    };
    let tab = match &restored {
        Some((tab, _)) => tab.clone(),
        None => tab
            .as_deref()
            .map(str::trim)
            .filter(|tab| !tab.is_empty())
            .unwrap_or(switches::ALL_TAB)
            .chars()
            .take(nazar_shell::arrangement::MAX_TAB_ID)
            .collect(),
    };
    if restored.is_none() {
        crate::remember::opened_into(&app, generation, &tab);
    }
    let handle = app.clone();
    let opened = tauri::async_runtime::spawn_blocking(move || {
        let folder = match (restored, cwd) {
            (Some((_, folder)), _) => folder,
            (None, Some(cwd)) => working_directory(
                &cwd,
                handle.path().home_dir().ok().as_deref(),
                &std::path::Path::is_dir,
            ),
            (None, None) => switches::folder_for(&handle, Some(&tab)),
        };
        let terminals = handle.state::<Terminals>();
        terminals.open(
            &handle,
            generation,
            &tab,
            &folder,
            agent.as_deref(),
            cols,
            rows,
            &channel,
        )
    })
    .await
    .map_err(|_| OPEN_FAILED.to_owned())??;
    // N-WP27: a new shell can be what a known session runs under.
    crate::links::poke(&app);
    // N-WP26s: a folder found or missing now may not have been when the tabs arrived.
    switches::look_at_folders(&app);
    Ok(opened)
}

/// N-WP26: the tabs, the view and the agent switch, as the panes page draws them.
///
/// N-WP26s: asynchronous, so it never runs on the window's own thread; it reads what the
/// shell already knows and looks at no disk (`switches::context`).
#[tauri::command]
pub async fn pane_context(
    app: AppHandle,
    webview: Webview,
) -> Result<switches::PaneContext, String> {
    from_panes(&webview)?;
    Ok(switches::context(&app))
}

/// N-WP26: the grid page's own view control.
#[tauri::command]
pub async fn pane_set_view(
    app: AppHandle,
    webview: Webview,
    view: String,
) -> Result<switches::PaneContext, String> {
    from_panes(&webview)?;
    let view = PaneView::parse(&view).ok_or_else(|| format!("no view {view:?}"))?;
    switches::change(&app, None, None, Some(view))?;
    Ok(switches::context(&app))
}

/// Type into a terminal: keys, a paste, or the terminal's answer to a query.
///
/// N-WP26s: queued behind everything typed before it and written by the terminal's own
/// thread (`nazar_shell::panes::InputQueue`), so a program that stops reading its input
/// blocks nothing but its own terminal's typing.
#[tauri::command]
pub async fn pane_write(
    webview: Webview,
    terminals: State<'_, Terminals>,
    id: u32,
    data: String,
) -> Result<(), String> {
    from_panes(&webview)?;
    terminals.write(id, data.as_bytes())
}

/// Type bytes into a terminal as they are: xterm.js's `onBinary`, the mouse reports.
#[tauri::command]
pub async fn pane_write_bytes(
    webview: Webview,
    terminals: State<'_, Terminals>,
    id: u32,
    data: Vec<u8>,
) -> Result<(), String> {
    from_panes(&webview)?;
    terminals.write(id, &data)
}

/// The page has parsed `bytes` more of a terminal's output; its reader may read that much
/// more.
#[tauri::command]
pub async fn pane_ack(
    webview: Webview,
    terminals: State<'_, Terminals>,
    id: u32,
    bytes: u64,
) -> Result<(), String> {
    from_panes(&webview)?;
    terminals.ack(id, bytes)
}

/// Give a terminal a new size. The page sends it once a resize has settled.
#[tauri::command]
pub async fn pane_resize(
    app: AppHandle,
    webview: Webview,
    id: u32,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    from_panes(&webview)?;
    // N-WP26s: off the shared threads, like everything that waits on ConPTY.
    tauri::async_runtime::spawn_blocking(move || app.state::<Terminals>().resize(id, cols, rows))
        .await
        .map_err(|error| error.to_string())?
}

/// What `pane_close` answers (N-WP28).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Closing {
    /// Whether the terminals were closed.
    closed: bool,
    /// When they were not: the question to ask first, naming every agent that would end.
    ask: Option<crate::ending::Question>,
}

/// Close a terminal — `id` — or several at once — `ids`, a tab's worth: each shell and
/// everything it started end.
///
/// **N-WP28: an agent is never ended without a question.** Unless `confirmed`, the shell
/// first looks at what would end (`ending.rs`, from the process tree and the canvas's
/// sessions); when that is anything, nothing is closed and the answer carries the question,
/// naming every agent once. The page asks it, and closes again with `confirmed` only when
/// the person says to. A pane with no agent closes at once, with no question — as it always
/// did. An id that is not open is refused as before.
#[tauri::command]
pub async fn pane_close(
    app: AppHandle,
    webview: Webview,
    id: Option<u32>,
    ids: Option<Vec<u32>>,
    confirmed: Option<bool>,
) -> Result<Closing, String> {
    from_panes(&webview)?;
    let mut asked: Vec<u32> = ids.unwrap_or_default();
    if asked.len() > nazar_shell::panes::MAX_TERMINALS {
        return Err(format!(
            "{} terminals is more than are ever open",
            asked.len()
        ));
    }
    asked.extend(id);
    asked.sort_unstable();
    asked.dedup();
    let Some(&first) = asked.first() else {
        return Err("no terminal was named".into());
    };
    // N-WP26s: ending a job and closing a pseudo-console can wait; not on the shared threads.
    // N-WP28: neither can a process snapshot.
    let handle = app.clone();
    let closing = tauri::async_runtime::spawn_blocking(move || {
        let terminals = handle.state::<Terminals>();
        let open: Vec<u32> = asked
            .into_iter()
            .filter(|id| terminals.is_open(*id))
            .collect();
        if open.is_empty() {
            return Err(format!("no terminal {first}"));
        }
        if confirmed != Some(true) {
            let ends = crate::links::ending(&handle, &open);
            if !ends.is_empty() {
                return Ok(Closing {
                    closed: false,
                    ask: Some(crate::ending::close_question(&ends, open.len())),
                });
            }
        }
        for id in open {
            let _ = terminals.close(id);
        }
        Ok(Closing {
            closed: true,
            ask: None,
        })
    })
    .await
    .map_err(|error| error.to_string())?;
    // N-WP27: whatever ran in it is linked to nothing now.
    crate::links::poke(&app);
    closing
}

/// End every terminal: the panes page reloaded, or the shell is quitting.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn close_all(app: &AppHandle) {
    if let Some(terminals) = app.try_state::<Terminals>() {
        terminals.close_all();
    }
    crate::links::poke(app);
}

/// End every terminal and every process any of them started, before the process exits.
/// The job object would do it a moment later anyway; a shell that relied on that would be
/// relying on a safety net for its ordinary path, which is what `main.rs` says about the
/// server too.
pub fn shut_down(app: &AppHandle) {
    if let Some(terminals) = app.try_state::<Terminals>() {
        terminals.shut_down();
    }
}

/// The shape of the last message on a terminal's channel.
#[cfg_attr(not(windows), allow(dead_code))]
fn exit_message(code: Option<u32>) -> InvokeResponseBody {
    InvokeResponseBody::Json(json!({ "exit": code }).to_string())
}

/* ------------------------------------------------------------------ *
 * Windows: ConPTY, the pump, and the job objects
 * ------------------------------------------------------------------ */

#[cfg(windows)]
mod platform {
    use std::collections::BTreeMap;
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Instant;

    use nazar_shell::arrangement::Recorded;
    use nazar_shell::link::{PaneShell, filetime_to_unix_ms};
    use nazar_shell::panes::{
        ACK_WINDOW, Credit, FRAME, InputQueue, Launch, OPEN_FAILED, Pacer, READ_BUFFER,
        TerminalTable, WorkingDirectory, open_with_fallback, output_messages, pty_size,
        windows_shell, with_agent,
    };
    use nazar_shell::proc::{ProcessRow, ProcessTable, descendants};
    use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
    use tauri::ipc::{Channel, InvokeResponseBody};
    use tauri::{AppHandle, Manager};
    use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
    };
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    use windows::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
        PROCESS_TERMINATE,
    };

    use super::{Opened, exit_message};

    fn err(error: impl std::fmt::Display) -> String {
        error.to_string()
    }

    /// A debug build's pause between a shell starting and its terminal joining the table, so
    /// the acceptance can reload the page in that gap (N-WP26s). **Read only by a debug
    /// build**; a release build never looks at it.
    const OPEN_DELAY_VAR: &str = "NAZAR_PANES_OPEN_DELAY_MS";

    fn open_delay() -> Option<std::time::Duration> {
        if !cfg!(debug_assertions) {
            return None;
        }
        let ms: u64 = std::env::var(OPEN_DELAY_VAR).ok()?.trim().parse().ok()?;
        Some(std::time::Duration::from_millis(ms.min(30_000)))
    }

    /// Every terminal, and the one job object all of them are in.
    #[derive(Default)]
    pub struct Terminals {
        table: Mutex<TerminalTable<Arc<Terminal>>>,
        /// Created with the first terminal and kept until the process ends. Its handle is
        /// the guarantee: when `nazar-desktop.exe` ends however it ends — Quit, a crash,
        /// `taskkill /F` — the kernel closes the handle and the job takes every process in
        /// it along.
        job: Mutex<Option<Job>>,
    }

    /// One open terminal.
    struct Terminal {
        /// `None` once the shell has exited. Dropping it is `ClosePseudoConsole`, which is
        /// what ends the reader with an end-of-file.
        master: Mutex<Option<Box<dyn MasterPty + Send>>>,
        /// N-WP26s: what is typed, queued and written by a thread of this terminal's own.
        input: InputQueue,
        killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
        /// This terminal's own job, nested inside [`Terminals::job`]: what closing one
        /// pane terminates, without touching the others.
        tree: Job,
        /// The reader's credit (N-WP25): what it has read that the page has not parsed.
        flow: Arc<Flow>,
        id: u32,
        /// N-WP27: the shell as it was spawned — its pid, its creation time and the folder
        /// it was opened in — which is what a session is linked to (`links.rs`). The
        /// creation time is what tells this shell from a later process given its pid.
        shell: Option<PaneShell>,
        /// N-WP28: what the arrangement stores for it — the canvas tab it was opened for,
        /// and the folder its shell was started in, as this shell resolved it then.
        recorded: Recorded,
    }

    /// One terminal's back-pressure: the credit, and the reader waiting on it.
    struct Flow {
        credit: Mutex<Credit>,
        ready: Condvar,
        /// Everything the reader read, and how long it waited for the page in all, in µs —
        /// what a debug build prints when the terminal closes.
        read: AtomicU64,
        waited_us: AtomicU64,
    }

    impl Flow {
        fn new() -> Arc<Flow> {
            Arc::new(Flow {
                credit: Mutex::new(Credit::new(ACK_WINDOW)),
                ready: Condvar::new(),
                read: AtomicU64::new(0),
                waited_us: AtomicU64::new(0),
            })
        }

        /// Block until the window has room, or the terminal is closing.
        fn wait_for_room(&self) {
            let Ok(mut credit) = self.credit.lock() else {
                return;
            };
            if credit.may_read() {
                return;
            }
            let started = Instant::now();
            while !credit.may_read() {
                credit = match self.ready.wait(credit) {
                    Ok(credit) => credit,
                    Err(_) => return,
                };
            }
            let waited = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
            self.waited_us.fetch_add(waited, Ordering::Relaxed);
        }

        fn read(&self, bytes: usize) {
            self.read
                .fetch_add(u64::try_from(bytes).unwrap_or(u64::MAX), Ordering::Relaxed);
            if let Ok(mut credit) = self.credit.lock() {
                credit.read(bytes);
            }
        }

        fn ack(&self, bytes: u64) {
            if let Ok(mut credit) = self.credit.lock() {
                credit.ack(bytes);
            }
            self.ready.notify_all();
        }

        fn close(&self) {
            if let Ok(mut credit) = self.credit.lock() {
                credit.close();
            }
            self.ready.notify_all();
        }

        fn high_water(&self) -> u64 {
            self.credit.lock().map(|c| c.high_water()).unwrap_or(0)
        }
    }

    impl Terminal {
        /// End the shell and everything it started, then the pseudo-console.
        fn end(&self) {
            // A reader waiting for the page is let go first, so it runs on to the
            // end-of-file that closing the pseudo-console gives it and exits.
            self.flow.close();
            if cfg!(debug_assertions) {
                eprintln!(
                    "nazar-desktop: terminal {} closed: {} bytes read, at most {} unacknowledged, the reader waited {} ms for the page",
                    self.id,
                    self.flow.read.load(Ordering::Relaxed),
                    self.flow.high_water(),
                    self.flow.waited_us.load(Ordering::Relaxed) / 1000
                );
            }
            self.tree.terminate();
            if let Ok(mut killer) = self.killer.lock() {
                let _ = killer.kill();
            }
            self.input.close();
            let master = self.master.lock().ok().and_then(|mut slot| slot.take());
            drop(master);
        }
    }

    impl Terminals {
        /// Terminals open or opening — what the module's switch asks before it goes off.
        pub fn count(&self) -> usize {
            self.table.lock().map(|table| table.len()).unwrap_or(0)
        }

        /// N-WP27: every open terminal's shell, for the link (`links.rs`).
        pub fn shells(&self) -> Vec<PaneShell> {
            let Ok(table) = self.table.lock() else {
                return Vec::new();
            };
            table
                .open()
                .filter_map(|(_, terminal)| terminal.shell.clone())
                .collect()
        }

        /// N-WP26s: the generation a page must name to open a terminal (`pane_context`).
        pub fn generation(&self) -> u64 {
            self.table
                .lock()
                .map(|table| table.generation())
                .unwrap_or(u64::MAX)
        }

        /// N-WP28: every open terminal's tab and folder, as the shell recorded them, for the
        /// arrangement the page proposes (`remember.rs`).
        pub fn recorded(&self) -> BTreeMap<u32, Recorded> {
            let Ok(table) = self.table.lock() else {
                return BTreeMap::new();
            };
            table
                .open()
                .map(|(id, terminal)| (id, terminal.recorded.clone()))
                .collect()
        }

        /// N-WP28: every open terminal's id, for what a quit would end.
        pub fn ids(&self) -> Vec<u32> {
            self.table
                .lock()
                .map(|table| table.open().map(|(id, _)| id).collect())
                .unwrap_or_default()
        }

        /// Whether `id` is an open terminal.
        pub fn is_open(&self, id: u32) -> bool {
            self.table.lock().is_ok_and(|table| table.get(id).is_some())
        }

        #[allow(clippy::too_many_arguments)]
        pub fn open(
            &self,
            app: &AppHandle,
            generation: u64,
            tab: &str,
            folder: &WorkingDirectory,
            agent: Option<&str>,
            cols: u16,
            rows: u16,
            channel: &Channel<InvokeResponseBody>,
        ) -> Result<Opened, String> {
            let (cols, rows) = pty_size(cols, rows)?;
            let id = self
                .table
                .lock()
                .map_err(err)?
                .reserve(generation)
                .map_err(err)?;
            match self.spawn(app, id, tab, folder, agent, cols, rows, channel) {
                Ok((terminal, fell_back)) => {
                    if let Some(pause) = open_delay() {
                        eprintln!(
                            "nazar-desktop: terminal {id}: waiting {} ms before it joins the table",
                            pause.as_millis()
                        );
                        std::thread::sleep(pause);
                    }
                    let refused = self.table.lock().map_err(err)?.fill(id, terminal);
                    if let Err(terminal) = refused {
                        // Every terminal was closed while this one was opening — the page
                        // reloaded, or the module went off — and with them its reservation
                        // (N-WP26s). It is ended here, job and all, before anything else
                        // can reach it.
                        terminal.end();
                        if cfg!(debug_assertions) {
                            eprintln!(
                                "nazar-desktop: terminal {id} ended as it opened: its page has gone"
                            );
                        }
                        return Err("the panes page reloaded while the terminal opened".into());
                    }
                    Ok(Opened { id, fell_back })
                }
                Err(error) => {
                    if let Ok(mut table) = self.table.lock() {
                        table.release(id);
                    }
                    Err(error)
                }
            }
        }

        /// Spawn the shell, confine it and start its pump. Answers the terminal and whether
        /// it opened somewhere other than the folder asked for. **Every error is a fixed
        /// sentence**: what portable-pty says can carry the folder (N-WP26s).
        #[allow(clippy::too_many_arguments)]
        fn spawn(
            &self,
            app: &AppHandle,
            id: u32,
            tab: &str,
            folder: &WorkingDirectory,
            agent: Option<&str>,
            cols: u16,
            rows: u16,
            channel: &Channel<InvokeResponseBody>,
        ) -> Result<(Arc<Terminal>, bool), String> {
            let failed = |step: &str| {
                // What went wrong is not printed either: it can carry the folder.
                if cfg!(debug_assertions) {
                    eprintln!("nazar-desktop: terminal {id}: {step} failed");
                }
                OPEN_FAILED.to_owned()
            };
            let shell = windows_shell(
                std::env::var_os("PATH").as_deref(),
                std::env::var_os("ProgramFiles")
                    .map(PathBuf::from)
                    .as_deref(),
                system32().as_deref(),
                &Path::is_file,
            )
            .ok_or("no shell was found: not even cmd.exe in System32")?;
            // N-WP26: a switched-on agent is the shell's first command; with none, the shell
            // and nothing else.
            let launch = match agent {
                Some(command) => with_agent(shell, command),
                None => shell,
            };
            if cfg!(debug_assertions) {
                eprintln!(
                    "nazar-desktop: terminal {id} starts {}",
                    if agent.is_some() {
                        "a shell and an agent"
                    } else {
                        "a shell"
                    }
                );
            }

            let pair = native_pty_system()
                .openpty(PtySize {
                    rows,
                    cols,
                    pixel_width: 0,
                    pixel_height: 0,
                })
                .map_err(|_| failed("opening a pseudo-console"))?;

            // N-WP26s: a folder `is_dir` accepted can still refuse to be a process's current
            // directory — one longer than `CreateProcessW` takes, above all — and then the
            // shell opens at home and the page is told it fell back.
            let home = app.path().home_dir().ok().filter(|home| home.is_dir());
            let (mut child, at) = open_with_fallback(folder, home.as_deref(), |at| {
                pair.slave.spawn_command(command(&launch, at))
            })
            .map_err(|_| failed("starting the shell"))?;
            if at.fell_back {
                // The folder itself is not printed: a debug console is still a place a
                // path can be copied from into a bug report.
                eprintln!(
                    "nazar-desktop: terminal {id}: its folder was not found or would not open; opening at home"
                );
            }
            let spawned = Instant::now();
            let (tree, born) = match self.confine(child.as_ref(), spawned) {
                Ok(confined) => confined,
                Err(error) => {
                    // A terminal that cannot be put in the job could outlive the shell, and
                    // that is the one thing this module promises it will not do. So it is
                    // not run at all.
                    let _ = child.kill();
                    if cfg!(debug_assertions) {
                        eprintln!("nazar-desktop: terminal {id} could not be confined: {error}");
                    }
                    return Err("the terminal could not be confined, so it was ended".into());
                }
            };
            drop(pair.slave);

            let reader = pair
                .master
                .try_clone_reader()
                .map_err(|_| failed("reading the pseudo-console"))?;
            let writer = pair
                .master
                .take_writer()
                .map_err(|_| failed("writing to the pseudo-console"))?;
            let input = InputQueue::start(writer, format!("nazar-pane-{id}-input"))
                .map_err(|_| failed("starting the input thread"))?;
            let killer = child.clone_killer();
            let flow = Flow::new();
            // N-WP27: what a session is linked to. A shell whose creation time could not be
            // read is never linked, rather than linked on a pid alone.
            let shell = match (child.process_id(), born.and_then(filetime_to_unix_ms)) {
                (Some(pid), Some(created_ms)) => Some(PaneShell {
                    terminal: id,
                    pid,
                    created_ms,
                    folder: at.path.clone(),
                }),
                _ => None,
            };
            let recorded = Recorded {
                tab: tab.to_owned(),
                folder: at.path.as_deref().and_then(Path::to_str).map(str::to_owned),
            };
            let terminal = Arc::new(Terminal {
                master: Mutex::new(Some(pair.master)),
                input,
                killer: Mutex::new(killer),
                tree,
                flow: Arc::clone(&flow),
                id,
                shell,
                recorded,
            });

            let exit = Arc::new(Mutex::new(None::<u32>));
            pump(reader, channel.clone(), Arc::clone(&exit), flow);

            // The waiter. ConPTY keeps its output pipe open after the shell exits, until
            // the pseudo-console is closed; so the reader would wait for ever on a shell
            // that typed `exit`. This thread waits on the process instead, and closes the
            // pseudo-console when it ends, which is what lets the last bytes and then the
            // `exit` message reach the page. The terminal stays in the table: closing the
            // pane is still what ends whatever the shell left running in its job.
            {
                let terminal = Arc::clone(&terminal);
                let app = app.clone();
                std::thread::Builder::new()
                    .name(format!("nazar-pane-{id}-wait"))
                    .spawn(move || {
                        let code = child.wait().ok().map(|status| status.exit_code());
                        if let Ok(mut slot) = exit.lock() {
                            *slot = code;
                        }
                        let master = terminal.master.lock().ok().and_then(|mut slot| slot.take());
                        drop(master);
                        // N-WP27: a shell that exited links nothing any more.
                        crate::links::poke(&app);
                    })
                    .map_err(|_| failed("starting the waiter thread"))?;
            }
            Ok((terminal, at.fell_back))
        }

        /// Put a just-spawned shell in the job every terminal shares and in a job of its
        /// own, nested inside it.
        ///
        /// **The race, and its bound.** portable-pty starts the shell with `CreateProcessW`
        /// and no `CREATE_SUSPENDED`, and offers no way to ask for one or for a job
        /// attribute, so the shell is already running when it is assigned here. N-WP22
        /// measured that gap at 56–63 µs, against 63 ms before ConPTY's first byte and
        /// 450 ms before a prompt: a shell does not start a child in its first sixty
        /// microseconds unless something is badly wrong. Anything it did start in that gap
        /// is outside both jobs, so the sweep below looks for the shell's descendants and
        /// assigns them too — and found nothing in any N-WP22 run. What the sweep cannot
        /// see is a descendant whose parent has already exited inside the same sixty
        /// microseconds; closing that last gap would take a launcher that waits to be
        /// assigned before it starts the shell, which this package judged not worth a
        /// second executable (`docs/PROJECT.md` §8, 2026-10-29).
        ///
        /// **Why two jobs.** The shared one is the crash guarantee: one handle, kept for
        /// the life of the process, kill-on-close. The nested one is what closing a single
        /// pane terminates — a shell's tree includes processes whose parent has exited (a
        /// `start /b`, a `Start-Process`), which no walk of parent ids can find, but which
        /// are in the job all the same.
        /// Answers the shell's own job and its creation time, as `GetProcessTimes` gives it.
        fn confine(
            &self,
            child: &(dyn portable_pty::Child + Send + Sync),
            spawned: Instant,
        ) -> Result<(Job, Option<u64>), String> {
            // `as_raw_handle` is the handle `CreateProcessW` returned, so nothing is opened
            // by a pid that could have been reused in between.
            let handle = child
                .as_raw_handle()
                .ok_or("portable-pty exposed no process handle")?;
            let process = HANDLE(handle);

            let mut slot = self.job.lock().map_err(err)?;
            if slot.is_none() {
                *slot = Some(Job::kill_on_close()?);
            }
            let shared = slot.as_ref().ok_or("no job object")?;
            shared.assign(process)?;
            let tree = Job::kill_on_close()?;
            tree.assign(process)?;
            let gap = spawned.elapsed();

            let mut swept = 0usize;
            let shell_born = created(process);
            if let (Some(root), Some(born)) = (child.process_id(), shell_born) {
                for row in descendants(&snapshot(), root) {
                    if confine_stray(row.pid, born, shared, &tree) {
                        swept += 1;
                    }
                }
            }
            if cfg!(debug_assertions) {
                eprintln!(
                    "nazar-desktop: terminal pid {:?} confined {} µs after spawn; {swept} stray descendant(s) swept",
                    child.process_id(),
                    gap.as_micros()
                );
            }
            Ok((tree, shell_born))
        }

        /// Queue typed bytes behind everything typed before them; never waits for the
        /// program to read them (N-WP26s).
        pub fn write(&self, id: u32, data: &[u8]) -> Result<(), String> {
            self.get(id)?.input.send(data).map_err(err)
        }

        pub fn ack(&self, id: u32, bytes: u64) -> Result<(), String> {
            self.get(id)?.flow.ack(bytes);
            Ok(())
        }

        pub fn resize(&self, id: u32, cols: u16, rows: u16) -> Result<(), String> {
            let (cols, rows) = pty_size(cols, rows)?;
            let terminal = self.get(id)?;
            let master = terminal.master.lock().map_err(err)?;
            let Some(master) = master.as_ref() else {
                // The shell has exited; there is nothing left to resize.
                return Ok(());
            };
            master
                .resize(PtySize {
                    rows,
                    cols,
                    pixel_width: 0,
                    pixel_height: 0,
                })
                .map_err(err)?;
            // N-WP25's acceptance counts these: a gesture resizes each terminal it changed
            // exactly once, when it ends.
            if cfg!(debug_assertions) {
                eprintln!("nazar-desktop: terminal {id} resized to {cols}x{rows}");
            }
            Ok(())
        }

        pub fn close(&self, id: u32) -> Result<(), String> {
            let terminal = self
                .table
                .lock()
                .map_err(err)?
                .remove(id)
                .ok_or_else(|| format!("no terminal {id}"))?;
            terminal.end();
            Ok(())
        }

        pub fn close_all(&self) {
            let all = self
                .table
                .lock()
                .map(|mut table| table.drain())
                .unwrap_or_default();
            for (_, terminal) in all {
                terminal.end();
            }
        }

        pub fn shut_down(&self) {
            self.close_all();
            if let Ok(job) = self.job.lock() {
                if let Some(job) = job.as_ref() {
                    job.terminate();
                }
            }
        }

        fn get(&self, id: u32) -> Result<Arc<Terminal>, String> {
            self.table
                .lock()
                .map_err(err)?
                .get(id)
                .cloned()
                .ok_or_else(|| format!("no terminal {id}"))
        }
    }

    /// The command portable-pty spawns: the launch, in a folder.
    fn command(launch: &Launch, at: &WorkingDirectory) -> CommandBuilder {
        let mut command = CommandBuilder::new(&launch.program);
        command.args(&launch.args);
        for (key, value) in &launch.env {
            command.env(key, value);
        }
        if let Some(path) = &at.path {
            command.cwd(path);
        }
        command
    }

    /// The reader and the pacing sender for one terminal. The sender ends after the reader
    /// does, having sent what was left and then the `exit` message. The reader reads only
    /// while the page has room for more (`Flow`).
    fn pump(
        mut reader: Box<dyn Read + Send>,
        channel: Channel<InvokeResponseBody>,
        exit: Arc<Mutex<Option<u32>>>,
        flow: Arc<Flow>,
    ) {
        struct Shared {
            pending: Vec<u8>,
            closed: bool,
        }
        let shared = Arc::new((
            Mutex::new(Shared {
                pending: Vec::new(),
                closed: false,
            }),
            Condvar::new(),
        ));

        {
            let shared = Arc::clone(&shared);
            std::thread::spawn(move || {
                let mut buffer = vec![0u8; READ_BUFFER];
                loop {
                    flow.wait_for_room();
                    let read = match reader.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(read) => read,
                    };
                    flow.read(read);
                    if let Ok(mut state) = shared.0.lock() {
                        state.pending.extend_from_slice(&buffer[..read]);
                    }
                    shared.1.notify_one();
                }
                if let Ok(mut state) = shared.0.lock() {
                    state.closed = true;
                }
                shared.1.notify_one();
            });
        }

        std::thread::spawn(move || {
            let (lock, ready) = &*shared;
            let mut pacer = Pacer::new(FRAME);
            loop {
                let closed = {
                    let Ok(mut state) = lock.lock() else { return };
                    while state.pending.is_empty() && !state.closed {
                        state = match ready.wait(state) {
                            Ok(state) => state,
                            Err(_) => return,
                        };
                    }
                    state.pending.is_empty() && state.closed
                };
                if closed {
                    let code = exit.lock().ok().and_then(|code| *code);
                    let _ = channel.send(exit_message(code));
                    return;
                }
                let wait = pacer.wait(Instant::now());
                if !wait.is_zero() {
                    std::thread::sleep(wait);
                }
                let batch = match lock.lock() {
                    Ok(mut state) => std::mem::take(&mut state.pending),
                    Err(_) => return,
                };
                if batch.is_empty() {
                    continue;
                }
                // N-WP26s: as JSON strings small enough for Tauri to hand each straight to
                // the panes page (`output_messages`); a larger message would wait in a queue
                // any webview can fetch from. A page that has gone cannot be sent to; the
                // terminal is closed by the page-load hook in `webviews.rs` or by Quit, not
                // from here.
                for message in output_messages(&batch) {
                    if channel.send(InvokeResponseBody::Json(message)).is_err() {
                        return;
                    }
                }
                pacer.sent(Instant::now());
            }
        });
    }

    /* ---- the job object ---------------------------------------------- */

    /// A job object marked kill-on-close.
    ///
    /// Created with no security attributes, so its handle is **not inheritable** — and
    /// portable-pty passes `bInheritHandles = FALSE` to `CreateProcessW` anyway — so no
    /// child can hold a job open past this process's death.
    pub struct Job(HANDLE);

    // SAFETY: a job handle is a kernel handle, usable from any thread; the same argument
    // `server.rs` makes for the server's job.
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}

    impl Job {
        fn kill_on_close() -> Result<Job, String> {
            // SAFETY: an anonymous job with default security; the handle is owned by `Job`
            // from here on and closed in `Drop`.
            let job = Job(unsafe { CreateJobObjectW(None, None) }
                .map_err(|error| format!("CreateJobObjectW: {error}"))?);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: a fully initialised structure of the class named, outliving the call.
            unsafe {
                SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    std::ptr::from_ref(&limits).cast(),
                    u32::try_from(size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>())
                        .unwrap_or_default(),
                )
            }
            .map_err(|error| format!("SetInformationJobObject: {error}"))?;
            Ok(job)
        }

        fn assign(&self, process: HANDLE) -> Result<(), String> {
            // SAFETY: the caller's handle is live for the duration of the call.
            unsafe { AssignProcessToJobObject(self.0, process) }
                .map_err(|error| format!("AssignProcessToJobObject: {error}"))
        }

        fn contains(&self, process: HANDLE) -> Option<bool> {
            let mut inside = windows::core::BOOL(0);
            // SAFETY: both handles are live; `inside` outlives the call.
            unsafe { IsProcessInJob(process, Some(self.0), &mut inside) }.ok()?;
            Some(inside.as_bool())
        }

        fn terminate(&self) {
            // SAFETY: a live job handle owned by this value.
            unsafe {
                let _ = TerminateJobObject(self.0, 1);
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // Terminated first rather than left to kill-on-close: a nested job's processes
            // are also counted by its parent, and a pane's tree must end when the pane
            // does, not when the last reference to its job happens to go.
            self.terminate();
            // SAFETY: created in `kill_on_close`, closed exactly once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    /// Put a descendant that escaped the race into both jobs — **only if it is younger than
    /// the shell**. A process older than the shell that names the shell's pid as its parent
    /// is not its child: its real parent died and the id was reused. Putting it in the job
    /// would put somebody else's program on a list of things to kill.
    fn confine_stray(pid: u32, shell_born: u64, shared: &Job, tree: &Job) -> bool {
        // SAFETY: the handle is opened, used and closed here.
        unsafe {
            let Ok(process) = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA | PROCESS_TERMINATE,
                false,
                pid,
            ) else {
                return false;
            };
            let mut assigned = false;
            if created(process).is_some_and(|born| born >= shell_born)
                && tree.contains(process) == Some(false)
            {
                if shared.contains(process) == Some(false) {
                    let _ = shared.assign(process);
                }
                assigned = tree.assign(process).is_ok();
            }
            let _ = CloseHandle(process);
            assigned
        }
    }

    /// A process's creation time as one number, from a handle.
    fn created(process: HANDLE) -> Option<u64> {
        let (mut created, mut exited, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        // SAFETY: a live handle and four structures that outlive the call.
        unsafe { GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) }
            .ok()?;
        Some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
    }

    /// N-WP27: the machine's processes, for the link (`links.rs`).
    pub fn process_snapshot() -> ProcessTable {
        snapshot()
    }

    /// N-WP27: a process's creation time in milliseconds since 1970, opened by pid with the
    /// least access there is, or `None` when it is gone or cannot be asked. The link
    /// compares it with what it recorded or was told, which is what keeps a reused pid from
    /// linking anything.
    pub fn process_created_ms(pid: u32) -> Option<u64> {
        // SAFETY: the handle is opened, read and closed here.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let born = created(process);
            let _ = CloseHandle(process);
            born.and_then(filetime_to_unix_ms)
        }
    }

    /// Every process on the machine, as one picture — the same snapshot `jump.rs` takes.
    fn snapshot() -> ProcessTable {
        let mut rows = Vec::new();
        // SAFETY: a process snapshot with no target pid; the handle is closed below and
        // the entry is sized as the API requires.
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return ProcessTable::default();
            };
            let mut entry = PROCESSENTRY32W {
                dwSize: u32::try_from(size_of::<PROCESSENTRY32W>()).unwrap_or_default(),
                ..Default::default()
            };
            let mut more = Process32FirstW(snap, &mut entry).is_ok();
            while more {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|unit| *unit == 0)
                    .unwrap_or(entry.szExeFile.len());
                rows.push(ProcessRow::new(
                    entry.th32ProcessID,
                    entry.th32ParentProcessID,
                    String::from_utf16_lossy(&entry.szExeFile[..end]),
                ));
                more = Process32NextW(snap, &mut entry).is_ok();
            }
            let _ = CloseHandle(snap);
        }
        ProcessTable::from_rows(rows)
    }

    /// `System32`, from the API that says where it is rather than from `%SystemRoot%`,
    /// which anybody starting this process could have set.
    fn system32() -> Option<PathBuf> {
        let mut buffer = [0u16; 260];
        // SAFETY: the buffer is writable and its length is what is passed.
        let written = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
        (written > 0 && written < buffer.len())
            .then(|| PathBuf::from(String::from_utf16_lossy(&buffer[..written])))
    }
}

/* ------------------------------------------------------------------ *
 * Everywhere else
 * ------------------------------------------------------------------ */

#[cfg(not(windows))]
mod platform {
    use std::collections::BTreeMap;

    use nazar_shell::arrangement::Recorded;
    use nazar_shell::link::PaneShell;
    use nazar_shell::panes::WorkingDirectory;
    use nazar_shell::proc::ProcessTable;
    use tauri::AppHandle;
    use tauri::ipc::{Channel, InvokeResponseBody};

    /// The sentence every command answers with until N-WP29.
    const NOT_YET: &str = "terminals are not available on this platform yet";

    /// No terminals, so nothing to link: an empty table.
    pub fn process_snapshot() -> ProcessTable {
        ProcessTable::default()
    }

    /// Never asked here: there is no pane shell to compare with.
    pub fn process_created_ms(_pid: u32) -> Option<u64> {
        None
    }

    /// The stub: no table, no job, nothing spawned.
    #[derive(Default)]
    pub struct Terminals;

    impl Terminals {
        pub fn count(&self) -> usize {
            0
        }

        pub fn shells(&self) -> Vec<PaneShell> {
            Vec::new()
        }

        pub fn generation(&self) -> u64 {
            0
        }

        pub fn recorded(&self) -> BTreeMap<u32, Recorded> {
            BTreeMap::new()
        }

        pub fn ids(&self) -> Vec<u32> {
            Vec::new()
        }

        pub fn is_open(&self, _id: u32) -> bool {
            false
        }

        #[allow(clippy::too_many_arguments)]
        pub fn open(
            &self,
            _app: &AppHandle,
            _generation: u64,
            _tab: &str,
            _folder: &WorkingDirectory,
            _agent: Option<&str>,
            _cols: u16,
            _rows: u16,
            _channel: &Channel<InvokeResponseBody>,
        ) -> Result<super::Opened, String> {
            Err(NOT_YET.to_owned())
        }

        pub fn write(&self, _id: u32, _data: &[u8]) -> Result<(), String> {
            Err(NOT_YET.to_owned())
        }

        pub fn ack(&self, _id: u32, _bytes: u64) -> Result<(), String> {
            Err(NOT_YET.to_owned())
        }

        pub fn resize(&self, _id: u32, _cols: u16, _rows: u16) -> Result<(), String> {
            Err(NOT_YET.to_owned())
        }

        pub fn close(&self, _id: u32) -> Result<(), String> {
            Err(NOT_YET.to_owned())
        }

        pub fn close_all(&self) {}

        pub fn shut_down(&self) {}
    }
}

/* ------------------------------------------------------------------ *
 * The capability gate
 * ------------------------------------------------------------------ */

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::Value;

    /// The eight commands, as `build.rs` declares them, `main.rs` registers them and
    /// `capabilities/panes.json` grants them. N-WP25 added the bytes path for xterm.js's
    /// mouse reports and the acknowledgement the reader's credit waits on; N-WP26 the page's
    /// context — its tabs and the view — and its own view control; N-WP28 what is brought back
    /// (`remember.rs`), the arrangement the page proposes, and the answer to a quit's question
    /// (`ending.rs`).
    const COMMANDS: [&str; 11] = [
        "pane_open",
        "pane_write",
        "pane_resize",
        "pane_close",
        "pane_write_bytes",
        "pane_ack",
        "pane_context",
        "pane_set_view",
        "pane_restore",
        "pane_arrange",
        "pane_answer",
    ];

    /// Every TypeScript file of the grid page, as one text.
    fn page_sources() -> String {
        let dir = crate_file(&["..", "..", "packages", "panes", "web"]);
        let mut all = String::new();
        for entry in std::fs::read_dir(&dir).expect("packages/panes/web") {
            let path = entry.expect("a directory entry").path();
            if path.extension().and_then(|e| e.to_str()) == Some("ts") {
                all.push_str(&std::fs::read_to_string(&path).expect("readable"));
            }
        }
        all
    }

    /// The permission a pane command is granted by, as `tauri-build` names it.
    fn permission(command: &str) -> String {
        format!("allow-{}", command.replace('_', "-"))
    }

    fn crate_file(parts: &[&str]) -> std::path::PathBuf {
        let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        for part in parts {
            path.push(part);
        }
        path
    }

    /// Every capability the application can load: the files, and any written inline in
    /// `tauri.conf.json` or a platform's override of it.
    fn capabilities() -> Vec<(String, Value)> {
        let mut found = Vec::new();
        let dir = crate_file(&["capabilities"]);
        for entry in std::fs::read_dir(&dir).expect("capabilities/ beside this crate") {
            let path = entry.expect("a directory entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("readable");
            let value: Value = serde_json::from_str(&text).expect("valid JSON");
            found.push((path.display().to_string(), value));
        }
        for config in std::fs::read_dir(crate_file(&[])).expect("the crate directory") {
            let path = config.expect("a directory entry").path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !(name.starts_with("tauri.") && name.ends_with(".json")) {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("readable");
            let value: Value = serde_json::from_str(&text).expect("valid JSON");
            if let Some(list) = value
                .pointer("/app/security/capabilities")
                .and_then(Value::as_array)
            {
                for inline in list.iter().filter(|entry| entry.is_object()) {
                    found.push((format!("{} (inline)", path.display()), inline.clone()));
                }
            }
        }
        assert!(
            found.len() >= 2,
            "only {} capabilities were found",
            found.len()
        );
        found
    }

    fn grants(capability: &Value) -> Vec<String> {
        capability["permissions"]
            .as_array()
            .map(|list| {
                list.iter()
                    .map(|entry| match entry {
                        Value::String(name) => name.clone(),
                        // `{ "identifier": "allow-…", "allow": [...] }`, the scoped form.
                        other => other["identifier"].as_str().unwrap_or("").to_owned(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn names_a_pane_command(capability: &Value) -> bool {
        let pane: Vec<String> = COMMANDS.iter().map(|c| permission(c)).collect();
        grants(capability)
            .iter()
            .any(|granted| pane.contains(granted) || granted.starts_with("allow-pane-"))
    }

    /// N-WP24's security finding as a test: a pane command is granted by webview label, on
    /// the application's own origin, and never anywhere else.
    #[test]
    fn a_pane_command_is_granted_by_webview_label_only_and_never_to_a_remote_origin() {
        let mut granting = 0;
        for (file, capability) in capabilities() {
            if !names_a_pane_command(&capability) {
                continue;
            }
            granting += 1;
            assert!(
                capability.get("windows").is_none(),
                "{file} grants a pane command by window; a window-scoped grant reaches every \
                 webview in the window, the canvas's included (N-WP22)"
            );
            assert!(
                capability.get("remote").is_none(),
                "{file} grants a pane command to a remote origin"
            );
            let webviews: Vec<&str> = capability["webviews"]
                .as_array()
                .map(|list| list.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            assert_eq!(
                webviews,
                [PANES],
                "{file} must name exactly the panes webview, and nothing else"
            );
        }
        assert_eq!(
            granting, 1,
            "exactly one capability grants the pane commands"
        );
    }

    /// N-WP26s: each page holds exactly what it calls. `core:default` gave all three Tauri's
    /// tray, menu, window, webview, image, path, app and resource commands and the right to
    /// emit an event to any webview; each now holds listening, which it uses, and its own
    /// commands. A permission added later is a change to this list, on purpose.
    #[test]
    fn each_page_holds_exactly_the_permissions_it_uses() {
        let listen = ["core:event:allow-listen", "core:event:allow-unlisten"];
        let expected: [(&str, Vec<String>); 2] = [
            (
                "canvas",
                listen
                    .iter()
                    .copied()
                    .chain([
                        "allow-shell-info",
                        "allow-jump-to-session",
                        "allow-get-autostart",
                        "allow-set-autostart",
                        "allow-get-task-text-off",
                        "allow-set-task-text-off",
                        "allow-open-link",
                        "allow-state-subscribe",
                        "allow-state-next",
                        "allow-history-list",
                        "allow-history-ids",
                        "allow-history-open",
                        "allow-get-panes",
                        "allow-set-panes",
                        "allow-set-tabs",
                        "allow-set-sessions",
                        "allow-show-in-panes",
                    ])
                    .map(str::to_owned)
                    .collect(),
            ),
            (
                "panes",
                listen
                    .iter()
                    .map(|p| (*p).to_owned())
                    .chain(COMMANDS.iter().map(|c| permission(c)))
                    .collect(),
            ),
        ];
        let found = capabilities();
        assert_eq!(found.len(), expected.len(), "a capability nobody pinned");
        for (identifier, permissions) in expected {
            let (file, capability) = found
                .iter()
                .find(|(_, c)| c["identifier"] == identifier)
                .unwrap_or_else(|| panic!("no {identifier} capability"));
            let mut granted = grants(capability);
            let mut wanted = permissions.clone();
            granted.sort();
            wanted.sort();
            assert_eq!(granted, wanted, "{file}");
            assert!(
                granted
                    .iter()
                    .all(|p| !p.ends_with(":default") && !p.contains("emit")),
                "{file}"
            );
        }
        // Since the data engine moved in, every page is the application's own: no capability
        // reaches a remote origin, and each names exactly one webview.
        for (file, capability) in &found {
            assert!(
                capability.get("remote").is_none(),
                "{file} reaches a remote origin"
            );
            assert!(
                capability.get("windows").is_none(),
                "{file} grants by window"
            );
            assert_eq!(
                capability["webviews"].as_array().map(Vec::len),
                Some(1),
                "{file} names one webview"
            );
        }
    }

    #[test]
    fn the_canvas_never_lists_a_pane_command() {
        for (file, capability) in capabilities() {
            let canvas = capability["identifier"] == "canvas"
                || capability.get("remote").is_some()
                || capability["webviews"]
                    .as_array()
                    .is_some_and(|list| list.iter().any(|w| w == crate::webviews::CANVAS));
            if canvas {
                assert!(
                    !names_a_pane_command(&capability),
                    "{file} reaches the canvas and lists a pane command"
                );
            }
        }
    }

    #[test]
    fn every_pane_command_is_declared_granted_and_registered() {
        let build = std::fs::read_to_string(crate_file(&["build.rs"])).expect("build.rs");
        let main = std::fs::read_to_string(crate_file(&["src", "main.rs"])).expect("main.rs");
        let panes = capabilities()
            .into_iter()
            .find(|(_, capability)| capability["identifier"] == "panes")
            .expect("capabilities/panes.json");
        for command in COMMANDS {
            assert!(
                build.contains(&format!("\"{command}\"")),
                "build.rs does not declare {command}"
            );
            assert!(
                main.contains(&format!("::{command},")) || main.contains(&format!("::{command}\n")),
                "main.rs does not register {command}"
            );
            assert!(
                grants(&panes.1).contains(&permission(command)),
                "panes.json does not grant {command}"
            );
        }
    }

    #[test]
    fn no_hand_written_permission_set_names_a_pane_command() {
        // A permission set in `permissions/` could bundle a pane command under another
        // name, and a capability granting the set would then pass the two tests above.
        let dir = crate_file(&["permissions"]);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                // `autogenerated/` is tauri-build's, one file per command, from build.rs.
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            for command in COMMANDS {
                assert!(
                    !text.contains(command) && !text.contains(&permission(command)),
                    "{} bundles {command} into a permission set",
                    path.display()
                );
            }
        }
    }

    /// N-WP26s: the page reads output as the shell now sends it — base64 strings — and names
    /// its generation when it opens a terminal.
    #[test]
    fn the_page_reads_output_as_strings_and_names_its_generation() {
        let page = page_sources();
        assert!(page.contains("typeof message === 'string'"));
        assert!(page.contains("generation"));
    }

    #[test]
    fn the_exit_message_is_the_shape_the_page_reads() {
        for (code, expected) in [(Some(0), r#"{"exit":0}"#), (None, r#"{"exit":null}"#)] {
            match exit_message(code) {
                InvokeResponseBody::Json(text) => assert_eq!(text, expected),
                InvokeResponseBody::Raw(_) => panic!("the exit message is JSON, not bytes"),
            }
        }
        // The page is TypeScript in `packages/panes/web/`, bundled into `shell/vendor/`.
        let page = std::fs::read_to_string(crate_file(&[
            "..",
            "..",
            "packages",
            "panes",
            "web",
            "terminal.ts",
        ]))
        .expect("packages/panes/web/terminal.ts");
        assert!(
            page.contains("'exit' in message"),
            "the grid page does not read the exit message"
        );
    }

    #[test]
    fn the_page_calls_every_pane_command_by_the_name_it_is_granted_under() {
        // A command renamed on one side and not the other compiles, starts, and fails on
        // the first call with "not allowed" — exactly the failure build.rs describes.
        let page = page_sources();
        for command in COMMANDS {
            assert!(
                page.contains(&format!("'{command}'")),
                "the grid page never calls {command}"
            );
        }
    }
}
