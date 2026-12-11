//! Nazar's desktop shell.
//!
//! A window, a tray icon, and one thing a browser tab cannot do: jump from a session card
//! to the terminal running that session. Everything else — the canvas, the readers, the
//! history panel — is the same code `npx @xfurqan0/nazar` runs, started here as a child
//! process and reached over the loopback address.
//!
//! ```text
//!   nazar-desktop.exe
//!     ├─ tray icon (bead)  Open · Refresh · Quit
//!     ├─ window            boot page → http://127.0.0.1:<free>/  (the canvas)
//!     └─ node <resources>/server/bin/nazar.mjs --no-open --port <free>
//! ```
//!
//! **Why the canvas is served rather than embedded.** Browser mode is first-class and
//! stays that way: `npx @xfurqan0/nazar` is the install-free entry point and the one most
//! people will ever use. Embedding a copy of the canvas in the application would give two
//! builds of one page, and every fix would have to land twice. So there is one canvas,
//! served by one server, and the shell is a window around it. The seam costs one thing —
//! the canvas is a *remote* origin as far as Tauri is concerned, which is why
//! `capabilities/canvas.json` exists and says so at length.
//!
//! **Why there is no bundled Node.** Claude Code is a Node program. A machine with no Node
//! has no Claude Code sessions, and a monitor with nothing to monitor has no user. The
//! check in [`node`] is the whole contingency, and when it fails the window says what is
//! missing instead of staying empty. `README.md` makes the same argument to the reader.
//!
//! **What it writes.** One file, `%APPDATA%\nazar\desktop.json`, holding the shell's own
//! settings: the start-with-Windows switch, the loopback port the canvas is served on, the
//! switches the settings panel offers (`config.rs` lists them), and since N-WP28 the
//! terminals' arrangement per tab with each terminal's folder (`remember.rs`). The promise
//! that Nazar writes nothing is about *your* machine's Claude Code data — no hooks, no
//! settings edits, no copies of transcripts — and `test/no-writes.test.ts` still gates the
//! whole of the shipped JavaScript. A desktop application that could not remember whether
//! you asked it to start with Windows would be a worse application, and one that forgot
//! your canvas every launch was a worse application, which is what the port is for
//! (N-WP9; `config.rs` has the reasoning).
//!
//! **What it can start (N-WP24, N-WP26).** The panes module (`docs/PANES.md`) opens real
//! terminals in the same window as the canvas, in a webview of their own (`webviews.rs`,
//! `panes.rs`). It is the first thing in this application that launches a process the user
//! asked for, so on Windows it has a switch of its own in the canvas's settings, **off on
//! install** (`switches.rs`), and with it off nothing of the module exists. Two more
//! switches, also off on install, start `claude` or `codex` in every new terminal. Since
//! N-WP27 a session's card and the pane it runs in are linked (`links.rs`): the pane wears
//! the card's name and state, and the jump shows a linked pane instead of raising a window.
//! Since N-WP28 the arrangement comes back after a restart as plain shells, and closing a
//! pane or quitting asks first when it would end an agent (`remember.rs`, `ending.rs`).
//! A debug
//! build's `--panes` and `--panes-alone` turn the module on for one run without writing
//! anything, for the acceptance scripts; a release build ignores both.

// A shell with a tray icon has no console. Kept in debug builds so `--jump` and `--version`
// can print, which is what the live check on a development machine uses.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod boot;
mod config;
// N-WP28: what ends, and asking first. Off Windows no pane exists, so nothing ever asks.
#[cfg_attr(not(windows), allow(dead_code))]
mod ending;
mod icon;

// N-WP19a. Both of these compile on all three platforms and only Windows *runs* the half
// of them that jumps: `jump.rs` is a stub off Windows, and `titles.rs` — the session's own
// names, read off disk — exists for rung (b) of the ladder and has no other caller. That
// leaves the macOS and Linux builds with a page of `dead_code`, and the two ways out are
// both worse than the allow. Putting the modules behind `#[cfg(windows)]` would stop them
// compiling on the platforms the port has to land on, which is exactly the drift the
// three-OS CI exists to catch; deleting them would delete the port's starting point. So
// they are built everywhere, checked everywhere, and the lint is silenced only where the
// caller is absent — Windows, where clippy runs with `-D warnings`, still sees all of it.
#[cfg_attr(not(windows), allow(dead_code))]
mod jump;
// N-WP27: card and pane, linked. Off Windows no pane exists, so nothing is ever linked.
#[cfg_attr(not(windows), allow(dead_code))]
mod links;
mod node;
mod panes;
// N-WP28: what is remembered. Off Windows the module is never on, so nothing is.
#[cfg_attr(not(windows), allow(dead_code))]
mod remember;
mod server;
mod strings;
// N-WP26. Off Windows the module is never on, so its state is built and never driven.
#[cfg_attr(not(windows), allow(dead_code))]
mod switches;
#[cfg_attr(not(windows), allow(dead_code))]
mod titles;
mod tray;
mod webviews;

use std::sync::Mutex;

use nazar_shell::views::PaneView;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, RunEvent, WindowEvent};
use tauri_plugin_autostart::ManagerExt;

use boot::{BootState, phase};
use config::Config;
use jump::JumpOutcome;
use server::ServerHandle;

/// Version of this build, from `Cargo.toml`.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The event the boot page listens for.
const BOOT_EVENT: &str = "boot-state";

/// What the startup entry passes back, and what a user can pass by hand: open no window.
const HIDDEN_FLAG: &str = "--hidden";

/// N-WP24: turn the terminals module on for this run, the two webviews side by side.
/// **Debug builds only** — see [`panes_override`].
const PANES_FLAG: &str = "--panes";

/// N-WP25: the same, with the grid over the whole window and the canvas hidden — N-WP26's
/// grid view. **Debug builds only**, like `--panes`, which it implies.
const PANES_ALONE_FLAG: &str = "--panes-alone";

/// N-WP28: sent to a running debug build by a second launch, it asks it to quit as the
/// tray's Quit does — the question included. **Debug builds only**, for the acceptance,
/// which sends no input to any window and so cannot open the tray's menu.
const QUIT_FLAG: &str = "--quit";

/// The lines `--help` adds in a debug build, where `--panes` exists.
const HELP_DEBUG: &str = "
Debug builds only:
  --panes          Turn the terminals module on for this run, beside the canvas, without
                   writing the setting. A release build has the switch in the settings.
  --panes-alone    The same, with the grid over the whole window (the grid view).
  --quit           Ask the running copy to quit, as the tray's Quit does.
";

const HELP: &str = "nazar-desktop - the Nazar canvas in a window and in the tray

Usage:
  nazar-desktop [--hidden]
  nazar-desktop --jump <pid>
  nazar-desktop --version

Options:
  --hidden         Start in the tray without opening the window. This is what the
                   \"start with Windows\" entry passes.
  --jump <pid>     Run the jump ladder against one process id, print what it found as
                   JSON, and exit. No window, no tray, no server.
  -h, --help       Show this help
  -v, --version    Print the version

The canvas itself is the same one \"npx @xfurqan0/nazar\" serves. This application starts
it on a free port on 127.0.0.1 and shows it; it installs nothing into Claude Code.
";

/// Everything the application shares between the boot thread, the commands and the tray.
struct Shell {
    boot: Mutex<BootState>,
    server: Mutex<Option<ServerHandle>>,
    config: Mutex<Config>,
}

/// What the canvas asks for, once, to decide whether to offer the jump.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ShellInfo {
    /// Always true when this answers at all: the canvas is running inside the shell.
    shell: bool,
    /// The shell's version, which is the package's version.
    version: String,
    /// `windows`, `macos` or `linux`.
    platform: String,
    /// Whether [`jump`] can do anything on this platform.
    jump_supported: bool,
    /// N-WP-L7: the one word that says *why* it cannot, when there is one — `wayland`,
    /// `x11`, or absent. One field rather than a sentence, because the sentence the user
    /// reads comes out of the canvas's `strings.json` like every other sentence; see
    /// [`jump::blocker`].
    jump_blocker: Option<&'static str>,
    /// N-WP26: whether this platform has the terminals module. The canvas shows its
    /// switches only where it does — Windows, until N-WP29.
    panes_supported: bool,
}

/// N-WP26: read or change the settings from anywhere that holds the application. `None`
/// before the shell's state exists or when its lock is poisoned.
pub(crate) fn with_config<T>(app: &AppHandle, change: impl FnOnce(&mut Config) -> T) -> Option<T> {
    let shell = app.try_state::<Shell>()?;
    let mut config = shell.config.lock().ok()?;
    Some(change(&mut config))
}

fn main() {
    // First of all, before any library has had a chance to load anything.
    restrict_dll_search();

    // Handled before anything is built: neither of these may open a window, touch the
    // tray, or leave a process behind.
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if handled_on_the_command_line(&arguments) {
        return;
    }
    let hidden = arguments.iter().any(|argument| argument == HIDDEN_FLAG);
    let panes_flag = panes_override(&arguments);

    let application = tauri::Builder::default()
        // First, as the plugin requires. A second launch does not start a second server:
        // it shows the first one's window and leaves.
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            // N-WP28: a debug build's `--quit`, for the acceptance; a release build shows
            // its window whatever the second launch said.
            if cfg!(debug_assertions) && argv.iter().any(|argument| argument == QUIT_FLAG) {
                ending::request_quit(app);
                return;
            }
            show_main_window(app);
        }))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            // What Windows passes back when it starts us at login. It means "the tray,
            // and no window", and it is the difference between a shell that starts
            // quietly and one that greets you with a canvas every time you log in.
            Some(vec![HIDDEN_FLAG]),
        ))
        .invoke_handler(tauri::generate_handler![
            boot_state,
            shell_info,
            jump_to_session,
            get_autostart,
            set_autostart,
            get_task_text_off,
            set_task_text_off,
            get_remotes,
            set_remotes,
            open_download_page,
            switches::get_panes,
            switches::set_panes,
            switches::set_tabs,
            links::set_sessions,
            links::show_in_panes,
            panes::pane_open,
            panes::pane_write,
            panes::pane_write_bytes,
            panes::pane_resize,
            panes::pane_ack,
            panes::pane_close,
            panes::pane_context,
            panes::pane_set_view,
            remember::pane_restore,
            remember::pane_arrange,
            ending::pane_answer
        ])
        .setup(move |app| {
            let handle = app.handle().clone();

            let config = Config::load();
            // N-WP26: the module as this run starts it — the setting, or a debug build's flag.
            let runtime = switches::Runtime::at_start(&config.panes, panes_flag);
            app.manage(Shell {
                boot: Mutex::new(BootState::starting(VERSION)),
                server: Mutex::new(None),
                config: Mutex::new(config),
            });
            // Managed whether or not the panes page exists, so the pane commands always
            // have their state; without the page there is no webview they are granted to.
            app.manage(panes::Terminals::default());
            app.manage(switches::Switches::new(runtime));
            // N-WP27: the links, in memory only; its worker starts with the module.
            app.manage(links::Linker::default());
            // N-WP26s: the canvas server's port, which the canvas's webview and commands are
            // held to exactly. None until the server is up.
            app.manage(webviews::CanvasOrigin::default());
            // N-WP28: what this page has brought back, and the quit question.
            app.manage(remember::Memory::default());
            app.manage(ending::Ending::default());

            // The window used to come from `tauri.conf.json` by itself; it is declared there
            // still, with `"create": false`, and built here so that its webviews can carry
            // the labels the capabilities are granted by.
            webviews::build(app, runtime)?;

            tray::install(app.handle())?;
            reconcile_autostart(app.handle());

            if !hidden {
                show_main_window(app.handle());
            }

            // Everything slow happens here rather than on the main thread: the version
            // check spawns a process, the server takes a moment to bind, and a window
            // that is not painting while it waits is a window that looks broken.
            std::thread::spawn(move || boot_up(&handle));
            Ok(())
        })
        .on_window_event(|window, event| match event {
            // The close button hides. The way out is Quit, in the tray menu, and the
            // module note in `tray.rs` is the argument for that trade.
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                let _ = window.hide();
            }
            // The bead is drawn for one scale factor; moving to a display with another
            // one makes that drawing wrong.
            WindowEvent::ScaleFactorChanged { .. } => tray::refresh_icon(window.app_handle()),
            _ => {}
        })
        .build(tauri::generate_context!())
        .expect("nazar-desktop could not start");

    application.run(|app, event| {
        if matches!(event, RunEvent::Exit) {
            exit_work(app);
        }
    });
}

/// A debug build's override of the module's switch for one run: `--panes` side by side,
/// `--panes-alone` the grid alone. `None` — the setting decides — otherwise, and always in
/// a release build.
///
/// **Why they are kept, and kept debug-only.** Since N-WP26 the module has a switch of its
/// own in the settings, off on install, and that is the only way an installed copy turns it
/// on. The flags remain for the acceptance scripts, which start a build with a throwaway
/// home and want the module on without a setting written first; nothing an installed copy
/// can be started with reaches them. A flag rather than an environment variable, because a
/// variable would be inherited by every shell the panes start and by the canvas server.
fn panes_override(arguments: &[String]) -> Option<PaneView> {
    if !cfg!(debug_assertions) {
        return None;
    }
    if arguments
        .iter()
        .any(|argument| argument == PANES_ALONE_FLAG)
    {
        Some(PaneView::Grid)
    } else if arguments.iter().any(|argument| argument == PANES_FLAG) {
        Some(PaneView::Split)
    } else {
        None
    }
}

/// Keep libraries loaded by bare name out of the current directory and `PATH`.
///
/// **The library this is for.** portable-pty prefers a side-loaded `conpty.dll` to the
/// ConPTY in kernel32 and loads it with `LoadLibraryW("conpty.dll")` — a bare name. There
/// is no `conpty.dll` in System32, so the default search goes on to the current directory
/// and then every folder on `PATH` (N-WP22), and the first `conpty.dll` found there would
/// run inside this process with every terminal's input and output passing through it. A
/// shortcut, a startup entry or a terminal can start Nazar in any folder at all.
///
/// `LOAD_LIBRARY_SEARCH_DEFAULT_DIRS` is the application's own folder, System32 and folders
/// added with `AddDllDirectory` — none are added. So portable-pty finds no `conpty.dll`
/// and uses kernel32's `CreatePseudoConsole`, which is what N-WP22 measured; and a
/// `conpty.dll` installed beside `nazar-desktop.exe` on purpose would still be used, by
/// somebody who can already replace the executable. WebView2 is unaffected: its loader is
/// linked in, and it loads the runtime by full path. Process-wide and for the life of the
/// process, which is why it is the first line of `main`.
#[cfg(windows)]
fn restrict_dll_search() {
    use windows::Win32::System::LibraryLoader::{
        LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, SetDefaultDllDirectories,
    };
    // SAFETY: one documented flag; the call only changes how this process searches.
    if let Err(error) = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_DEFAULT_DIRS) } {
        eprintln!("nazar-desktop: could not restrict the DLL search path: {error}");
    }
}

#[cfg(not(windows))]
fn restrict_dll_search() {}

/// `--help`, `--version` and `--jump`, none of which starts an application.
///
/// Returns whether the command line was handled here. In a release build the binary is a
/// GUI subsystem executable with no console, so these print into the void unless their
/// output is redirected — which is exactly what `docs/PROJECT.md` records, and why the
/// live check uses the debug build.
fn handled_on_the_command_line(arguments: &[String]) -> bool {
    if arguments.iter().any(|a| a == "-h" || a == "--help") {
        print!("{HELP}");
        if cfg!(debug_assertions) {
            print!("{HELP_DEBUG}");
        }
        return true;
    }
    if arguments.iter().any(|a| a == "-v" || a == "--version") {
        println!("{VERSION}");
        return true;
    }

    let Some(index) = arguments.iter().position(|a| a == "--jump") else {
        return false;
    };
    let target = arguments
        .get(index + 1)
        .and_then(|raw| raw.parse::<u32>().ok());
    let Some(pid) = target else {
        eprintln!("nazar-desktop: --jump needs a process id, for example --jump 15592");
        return true;
    };

    match jump::jump(pid) {
        Ok(outcome) => println!(
            "{}",
            serde_json::to_string_pretty(&outcome).unwrap_or_else(|_| outcome.message.clone())
        ),
        Err(error) => eprintln!("nazar-desktop: {error}"),
    }
    true
}

/* ------------------------------------------------------------------ *
 * Starting up
 * ------------------------------------------------------------------ */

/// Check Node, start the server, and send the window to the canvas.
///
/// Runs on its own thread. Every step publishes what it is doing, so the window is never
/// silent about what it is waiting for.
fn boot_up(app: &AppHandle) {
    let entry = server::resolve_entry(app.path().resource_dir().ok().as_deref());

    publish(app, |state| {
        state.moved_to(
            phase::CHECKING_NODE,
            "looking for a Node runtime on this machine",
        )
    });

    let check = node::check();
    if !check.is_usable() {
        // Best effort, and it usually produces nothing: a machine with no usable Node
        // cannot run `nazar doctor` either. Trying costs one failed spawn and sometimes
        // answers, because "too old" is not the same as "absent".
        let report = entry.as_deref().and_then(node::doctor);
        let (phase, detail) = describe(&check);
        publish(app, |state| {
            state
                .moved_to(phase, detail.clone())
                .with_doctor(report.clone())
        });
        show_main_window(app);
        return;
    }

    let Some(entry) = entry else {
        publish(app, |state| {
            state.moved_to(
                phase::SERVER_FAILED,
                "the packaged canvas server is missing from this installation",
            )
        });
        show_main_window(app);
        return;
    };

    // The path is in the sentence on purpose. A server that will not start is nearly
    // always a server that was looked for in the wrong place, and "starting the canvas"
    // on its own leaves the one fact that would explain it out of the only screen the
    // user has.
    let entry_shown = entry.display().to_string();
    publish(app, |state| {
        state.moved_to(
            phase::STARTING_SERVER,
            format!("starting {entry_shown} on 127.0.0.1"),
        )
    });

    // N-WP9: the port the canvas came up on last time. Reusing it is what keeps the
    // arrangement, the tabs, the notes and the card names, all of which the browser
    // stores per origin and an origin includes the port. `config.rs` argues it in full.
    let stored = app
        .try_state::<Shell>()
        .and_then(|shell| shell.config.lock().ok().and_then(|config| config.port));

    // N-WP15a: recording mode, read from the same file and passed to the child as
    // `--no-task-text`. Absent settings mean "the browser decides", which is what
    // every machine that has never touched the switch gets.
    let task_text = app
        .try_state::<Shell>()
        .and_then(|shell| {
            shell
                .config
                .lock()
                .ok()
                .map(|config| config.task_text_allowed())
        })
        .unwrap_or(true);

    // N-WP17a: the ssh aliases, from the same file and passed as `--remote a,b`. Empty
    // on every machine that has not typed one, and an empty list spawns nothing.
    let remotes = app
        .try_state::<Shell>()
        .and_then(|shell| shell.config.lock().ok().map(|config| config.remotes()))
        .unwrap_or_default();

    match server::start(&entry, stored, task_text, &remotes) {
        Ok(handle) => {
            let url = handle.url.clone();
            let port = handle.port;
            let adopted = handle.adopted;
            if let Some(shell) = app.try_state::<Shell>() {
                if let Ok(mut slot) = shell.server.lock() {
                    *slot = Some(handle);
                }
                // Written only when the number actually changed, so the settings file's
                // modification time keeps meaning "a setting changed".
                if let Ok(mut config) = shell.config.lock() {
                    let _ = config.remember_port(port);
                }
            }
            publish(app, |state| {
                state
                    .moved_to(
                        phase::READY,
                        if adopted {
                            format!("the canvas was already up on 127.0.0.1:{port}")
                        } else {
                            format!("the canvas is up on 127.0.0.1:{port}")
                        },
                    )
                    .with_url(&url)
            });
            go_to_canvas(app, port);
        }
        Err(error) => {
            let report = node::doctor(&entry);
            publish(app, |state| {
                state
                    .moved_to(phase::SERVER_FAILED, error.clone())
                    .with_doctor(report.clone())
            });
            show_main_window(app);
        }
    }
}

/// Turn a failed Node check into a phase and a sentence.
fn describe(check: &nazar_shell::node::NodeCheck) -> (&'static str, String) {
    use nazar_shell::node::{MINIMUM_MAJOR, NodeCheck};
    match check {
        NodeCheck::Missing => (
            phase::NODE_MISSING,
            "\"node --version\" could not be run at all".to_owned(),
        ),
        NodeCheck::TooOld(version) => (
            phase::NODE_TOO_OLD,
            format!(
                "this machine has Node {version}; Nazar's server needs {MINIMUM_MAJOR} or newer"
            ),
        ),
        NodeCheck::Unreadable(text) => (
            phase::NODE_UNREADABLE,
            if text.is_empty() {
                "\"node --version\" printed nothing".to_owned()
            } else {
                format!("\"node --version\" printed: {text}")
            },
        ),
        // Never reached: the caller checks `is_usable` first. A wrong phase here would be
        // a lie on screen, so it says the honest thing rather than a plausible one.
        NodeCheck::Ok(_) => (phase::CHECKING_NODE, String::new()),
    }
}

/// Replace the boot state and tell the page.
fn publish(app: &AppHandle, change: impl FnOnce(&BootState) -> BootState) {
    let Some(shell) = app.try_state::<Shell>() else {
        return;
    };
    let next = {
        let Ok(mut state) = shell.boot.lock() else {
            return;
        };
        *state = change(&state);
        state.clone()
    };
    let _ = app.emit(BOOT_EVENT, next);
}

/// Point the webview at the canvas on `port`.
///
/// Done here rather than from the boot page: the URL is already known on this side, and a
/// page that navigated itself would be trusting an address that arrived over IPC.
///
/// N-WP26s: the port is recorded first, because the canvas's webview may navigate to the
/// canvas server's exact origin and nowhere else, and its commands answer only a page there.
/// The address is built from the port, so the rule and the navigation agree on the host.
fn go_to_canvas(app: &AppHandle, port: u16) {
    webviews::set_canvas_port(app, Some(port));
    let Some(canvas) = webviews::canvas(app) else {
        return;
    };
    match tauri::Url::parse(&webviews::canvas_url(port)) {
        Ok(parsed) => {
            let _ = canvas.navigate(parsed);
        }
        Err(error) => {
            publish(app, |state| {
                state.moved_to(
                    phase::SERVER_FAILED,
                    format!("the server announced an address that cannot be opened: {error}"),
                )
            });
        }
    }
}

/* ------------------------------------------------------------------ *
 * Window and lifetime
 * ------------------------------------------------------------------ */

/// Show the window, un-minimise it, and put it in front.
pub fn show_main_window(app: &AppHandle) {
    let Some(window) = webviews::main_window(app) else {
        return;
    };
    let hidden = !window.is_visible().unwrap_or(true);
    let _ = window.show();
    if window.is_minimized().unwrap_or(false) {
        let _ = window.unminimize();
    }
    let _ = window.set_focus();
    // N-WP28: a grid that was in the tray is on screen now, which is when the panes page
    // brings a tab's arrangement back; it hears it by asking again.
    if hidden {
        switches::notify(app);
    }
}

/// Reload whatever the window is showing.
pub fn reload_main_window(app: &AppHandle) {
    let Some(canvas) = webviews::canvas(app) else {
        return;
    };
    // The canvas is a remote page, so `location.reload()` is the reload that keeps the
    // address. Re-navigating would work too and would lose the scroll position. Only the
    // canvas: reloading the panes page would end its terminals (`webviews.rs`).
    let _ = canvas.eval("window.location.reload()");
    show_main_window(app);
}

/// Stop the child server, if one is running.
fn stop_server(app: &AppHandle) {
    // N-WP26s: from here no page is the canvas until a server is up again.
    webviews::set_canvas_port(app, None);
    if let Some(shell) = app.try_state::<Shell>()
        && let Ok(mut slot) = shell.server.lock()
        && let Some(mut handle) = slot.take()
    {
        handle.stop();
    }
}

/// N-WP15a: stop the child server and start another one with the current settings.
///
/// The one thing in this application that changes the *server's* command line while it is
/// running, and it exists because recording mode has to be a flag rather than a filter —
/// see `set_task_text_off`. Everything it needs is already here: `boot_up` resolves the
/// entry, `server::start` picks the port, and the stored port is reused when it is free,
/// so the webview usually comes back to the same origin and the user's arrangement with
/// it.
///
/// An **adopted** server is not ours to stop, and `server::start` will not adopt one while
/// recording mode is on, so the pair is consistent: turning the mode on always ends with
/// a server this shell started and knows the flags of.
fn restart_server(app: &AppHandle) -> Result<(), String> {
    let entry = server::resolve_entry(app.path().resource_dir().ok().as_deref())
        .ok_or_else(|| "the packaged canvas server is missing from this installation".to_owned())?;

    stop_server(app);

    let Some(shell) = app.try_state::<Shell>() else {
        return Err("the shell is not ready".to_owned());
    };
    let (stored, task_text, remotes) = {
        let config = shell
            .config
            .lock()
            .map_err(|_| "the settings are locked".to_owned())?;
        (config.port, config.task_text_allowed(), config.remotes())
    };

    let handle = server::start(&entry, stored, task_text, &remotes)?;
    let port = handle.port;
    if let Ok(mut slot) = shell.server.lock() {
        *slot = Some(handle);
    }
    if let Ok(mut config) = shell.config.lock() {
        let _ = config.remember_port(port);
    }
    // N-WP26s: the canvas's allowed origin follows the port, which a restart may change.
    go_to_canvas(app, port);
    Ok(())
}

/// Quit: the server first, then the process. N-WP28: the tray's Quit goes through
/// `ending::request_quit` first, which asks before it ends an agent and comes here when
/// nothing would end or the person said to.
pub fn shut_down(app: &AppHandle) {
    stop_server(app);
    app.exit(0);
    // N-WP28: the exit is a request the window's event loop acts on, and measured, it acted
    // on it 0.5 to 18.7 s later — tao (0.35) leaves its loop only at the first paint after the
    // request, and with terminals on the page that paint can wait. A quit the person
    // confirmed must not sit there with their agents still running, so after a grace the
    // same exit work is done here and the process ends.
    let handle = app.clone();
    let _ = std::thread::Builder::new()
        .name("nazar-exit".into())
        .spawn(move || {
            std::thread::sleep(EXIT_GRACE);
            if EXITING.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            if cfg!(debug_assertions) {
                eprintln!(
                    "nazar-desktop: the event loop had not ended {} ms after the quit; ending here",
                    EXIT_GRACE.as_millis()
                );
            }
            exit_work(&handle);
            handle.cleanup_before_exit();
            std::process::exit(0);
        });
}

/// How long the event loop is given to end by itself after a quit (N-WP28).
const EXIT_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// Set by whichever of the two exit paths gets there first, so the work is done once.
static EXITING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What ends with the application, in order: the server, the link worker, a write the
/// arrangement still owes, and the terminals. Once, whichever path calls it first.
fn exit_work(app: &AppHandle) {
    if EXITING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    // The child server goes before this process does. On Windows the job object in
    // `server.rs` would take it anyway, but a shell that relied on that would be relying on
    // a safety net for its ordinary path.
    stop_server(app);
    // N-WP26s: the link worker stops before the terminals it reads go.
    links::shut_down(app);
    // N-WP28: the arrangement as it was last proposed, should a write have failed. The
    // terminals ending below change nothing in it.
    remember::flush(app);
    // The terminals too, and for the same reason.
    panes::shut_down(app);
}

/// Make the settings file agree with what Windows will actually do.
///
/// The registry entry is the truth — a user who removed it by hand has said something
/// louder than a JSON file has — so when the two disagree the file is corrected.
fn reconcile_autostart(app: &AppHandle) {
    let Ok(enabled) = app.autolaunch().is_enabled() else {
        return;
    };
    let Some(shell) = app.try_state::<Shell>() else {
        return;
    };
    let Ok(mut config) = shell.config.lock() else {
        return;
    };
    if config.autostart != enabled {
        config.autostart = enabled;
        let _ = config.save();
    }
}

/* ------------------------------------------------------------------ *
 * Commands
 * ------------------------------------------------------------------ */

/// The current boot state, for a page that loaded after the answer was known.
#[tauri::command]
fn boot_state(shell: tauri::State<'_, Shell>) -> BootState {
    shell
        .boot
        .lock()
        .map(|state| state.clone())
        .unwrap_or_else(|_| BootState::starting(VERSION))
}

/// What the canvas needs to know about the thing hosting it.
///
/// **N-WP26s: every canvas command asks [`webviews::from_canvas_page`] first** — the calling
/// webview is the canvas's and the page in it is on the canvas server's exact origin. The
/// capability matches any port on 127.0.0.1, so this is the lock that keeps another local
/// server's page off these commands even if it were ever shown in the canvas's webview.
#[tauri::command]
fn shell_info(webview: tauri::Webview) -> Result<ShellInfo, String> {
    webviews::from_canvas_page(&webview)?;
    Ok(ShellInfo {
        shell: true,
        version: VERSION.to_owned(),
        platform: std::env::consts::OS.to_owned(),
        jump_supported: jump::supported(),
        jump_blocker: jump::blocker(),
        panes_supported: switches::SUPPORTED,
    })
}

/// Bring the terminal running the session with this pid to the front.
#[tauri::command]
fn jump_to_session(webview: tauri::Webview, pid: u32) -> Result<JumpOutcome, String> {
    webviews::from_canvas_page(&webview)?;
    jump::jump(pid)
}

/// Whether Windows starts Nazar at login.
#[tauri::command]
fn get_autostart(app: AppHandle, webview: tauri::Webview) -> Result<bool, String> {
    webviews::from_canvas_page(&webview)?;
    app.autolaunch()
        .is_enabled()
        .map_err(|error| error.to_string())
}

/// Turn the startup entry on or off, and remember the choice.
///
/// The registry write is what matters; the settings file is a record of intent, so a
/// failure to write it is reported but does not undo the switch.
#[tauri::command]
fn set_autostart(app: AppHandle, webview: tauri::Webview, enabled: bool) -> Result<bool, String> {
    webviews::from_canvas_page(&webview)?;
    let launcher = app.autolaunch();
    if enabled {
        launcher.enable().map_err(|error| error.to_string())?;
    } else {
        launcher.disable().map_err(|error| error.to_string())?;
    }

    let now = launcher.is_enabled().map_err(|error| error.to_string())?;
    if let Some(shell) = app.try_state::<Shell>()
        && let Ok(mut config) = shell.config.lock()
    {
        config.autostart = now;
        let _ = config.save();
    }
    Ok(now)
}

/// N-WP15a: is this machine in recording mode?
///
/// `true` means the child server was started with `--no-task-text`. The canvas asks once,
/// when the settings panel is built, so the switch is painted from the machine's own
/// answer rather than from a value the page remembered.
#[tauri::command]
fn get_task_text_off(
    webview: tauri::Webview,
    shell: tauri::State<'_, Shell>,
) -> Result<bool, String> {
    webviews::from_canvas_page(&webview)?;
    Ok(shell
        .config
        .lock()
        .map(|config| !config.task_text_allowed())
        .unwrap_or(false))
}

/// Turn recording mode on or off, and restart the canvas server so it takes effect.
///
/// Answers with the state it actually reached, not the one it was asked for — the same
/// contract [`set_autostart`] keeps, and here it matters more: a restart can fail, and a
/// switch claiming task text is off while a server that reads it is still running would
/// be the one lie this feature must never tell. So the setting is written, the server is
/// restarted, and **a failed restart puts the setting back** before answering.
///
/// The window is re-pointed at whatever URL came back. It is nearly always the same one —
/// `plan_port` reuses the stored port when it is free, which is what keeps the browser's
/// arrangement — but a restart that had to take a different port would otherwise leave
/// the webview showing a dead address.
#[tauri::command]
fn set_task_text_off(app: AppHandle, webview: tauri::Webview, off: bool) -> Result<bool, String> {
    webviews::from_canvas_page(&webview)?;
    let Some(shell) = app.try_state::<Shell>() else {
        return Err("the shell is not ready".to_owned());
    };

    {
        let mut config = shell
            .config
            .lock()
            .map_err(|_| "the settings are locked".to_owned())?;
        config.set_task_text_allowed(!off)?;
    }

    match restart_server(&app) {
        Ok(()) => Ok(off),
        Err(error) => {
            // Put the file back, so the switch and the running server agree again.
            if let Ok(mut config) = shell.config.lock() {
                let _ = config.set_task_text_allowed(off);
            }
            Err(error)
        }
    }
}

/// N-WP17a: the ssh aliases this machine is reading, in the order they were typed.
///
/// Asked once, when the settings panel is built, so the field is filled from the file
/// rather than from anything the page remembered.
#[tauri::command]
fn get_remotes(
    webview: tauri::Webview,
    shell: tauri::State<'_, Shell>,
) -> Result<Vec<String>, String> {
    webviews::from_canvas_page(&webview)?;
    Ok(shell
        .config
        .lock()
        .map(|config| config.remotes())
        .unwrap_or_default())
}

/// Replace the list and restart the canvas server so it takes effect.
///
/// The same contract as [`set_task_text_off`], and it is the same feature underneath:
/// the hosts are a flag on the child's command line, so changing them is a restart, and
/// a restart that fails puts the file back before answering. It returns the list it
/// actually reached — validated and de-duplicated — so a field that was typed loosely is
/// repainted with what the machine is really doing.
#[tauri::command]
fn set_remotes(
    app: AppHandle,
    webview: tauri::Webview,
    aliases: Vec<String>,
) -> Result<Vec<String>, String> {
    webviews::from_canvas_page(&webview)?;
    let Some(shell) = app.try_state::<Shell>() else {
        return Err("the shell is not ready".to_owned());
    };

    let before = {
        let mut config = shell
            .config
            .lock()
            .map_err(|_| "the settings are locked".to_owned())?;
        let before = config.remotes();
        config.set_remotes(&aliases)?;
        before
    };

    match restart_server(&app) {
        Ok(()) => Ok(shell
            .config
            .lock()
            .map(|config| config.remotes())
            .unwrap_or_default()),
        Err(error) => {
            if let Ok(mut config) = shell.config.lock() {
                let _ = config.set_remotes(&before);
            }
            Err(error)
        }
    }
}

/// Open the Node download page in the machine's browser.
#[tauri::command]
fn open_download_page() -> Result<(), String> {
    node::open_download_page()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(arguments: &[&str]) -> Option<PaneView> {
        panes_override(
            &arguments
                .iter()
                .map(|a| (*a).to_owned())
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn the_panes_flags_override_the_switch_in_a_debug_build_only() {
        // Tests are a debug build, so both flags are honoured here; in a release build
        // `cfg!(debug_assertions)` is false and every one of these is `None`.
        let debug = cfg!(debug_assertions);
        let when = |view: PaneView| debug.then_some(view);
        assert_eq!(layout(&[]), None);
        assert_eq!(layout(&["--hidden"]), None);
        assert_eq!(layout(&["--panes"]), when(PaneView::Split));
        assert_eq!(layout(&["--panes-alone"]), when(PaneView::Grid));
        assert_eq!(
            layout(&["--panes", "--panes-alone"]),
            when(PaneView::Grid),
            "alone implies the page"
        );
        assert_eq!(
            layout(&["--panes=1", "panes"]),
            None,
            "only the exact flags"
        );
    }

    #[test]
    fn help_names_the_panes_flags_only_in_its_debug_part() {
        assert!(!HELP.contains(PANES_FLAG));
        assert!(HELP_DEBUG.contains(PANES_FLAG) && HELP_DEBUG.contains(PANES_ALONE_FLAG));
    }
}
