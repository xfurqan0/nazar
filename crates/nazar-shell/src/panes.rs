//! The decisions behind the panes module's terminals (N-WP24), with no pseudo-terminal in
//! sight.
//!
//! `apps/desktop/src/panes.rs` opens a ConPTY, spawns a shell into it, puts the shell in a
//! job object and streams its output to the panes page. Everything it has to *decide* on
//! the way is here, so it can be tested with made-up paths and made-up clocks on three
//! operating systems:
//!
//! * **which id a terminal gets** — [`TerminalTable`], ids that are never reused;
//! * **which folder it starts in** — [`working_directory`], an existing absolute folder or
//!   the home folder, and since N-WP26 [`tab_folder`], the folder a canvas tab's redacted
//!   root stands for;
//! * **which program it runs** — [`windows_shell`], `pwsh`, else Windows PowerShell, else
//!   `cmd`, each by full path, and [`with_agent`], the same shell starting an agent first;
//! * **how its output is paced** — [`Pacer`], at most one send per [`FRAME`] while busy;
//! * **when its reader stops** — [`Credit`], once [`ACK_WINDOW`] bytes are read and not yet
//!   parsed by the page (N-WP25);
//! * **whether a size is one** — [`pty_size`];
//! * **where each webview may go** — [`panes_may_navigate`] and [`canvas_may_navigate`].
//!
//! The module launches processes, which the monitor does not (`docs/PANES.md`), so none of
//! this is reachable from `packages/` or the npm package.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/* ------------------------------------------------------------------ *
 * The terminal table
 * ------------------------------------------------------------------ */

/// The most terminals the shell keeps open at once.
///
/// Twelve fit on one 1080p screen (N-WP23), and the All tab shows every tab's terminals at
/// once, so the number is several screens' worth. It is a bound and not a target: a page
/// with a bug in a loop must run out of terminals long before the machine runs out of
/// processes.
pub const MAX_TERMINALS: usize = 64;

/// Why a terminal could not be given an id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableError {
    /// [`MAX_TERMINALS`] are open or opening.
    Full,
    /// Four billion terminals have been opened in one run. Ids are never reused, so there
    /// is no next one.
    Exhausted,
}

impl std::fmt::Display for TableError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TableError::Full => write!(f, "{MAX_TERMINALS} terminals are already open"),
            TableError::Exhausted => write!(f, "no terminal id is left in this run"),
        }
    }
}

/// A slot is reserved before the shell is spawned and filled after, so two pages opening
/// terminals at once cannot both squeeze under the limit.
#[derive(Debug)]
enum Slot<T> {
    Opening,
    Open(T),
}

/// The open terminals, by id.
///
/// **Ids start at 1 and are never reused within a run.** A page that still holds the id of
/// a terminal it closed — a write in flight, a resize at drag end — must reach nothing,
/// never the terminal that happened to be opened next. So the counter only goes up, and a
/// closed id answers "no terminal" for the rest of the run.
#[derive(Debug)]
pub struct TerminalTable<T> {
    last: u32,
    slots: BTreeMap<u32, Slot<T>>,
}

impl<T> Default for TerminalTable<T> {
    fn default() -> Self {
        TerminalTable {
            last: 0,
            slots: BTreeMap::new(),
        }
    }
}

impl<T> TerminalTable<T> {
    /// Reserve the next id, counting it against [`MAX_TERMINALS`] until it is filled or
    /// released.
    pub fn reserve(&mut self) -> Result<u32, TableError> {
        if self.slots.len() >= MAX_TERMINALS {
            return Err(TableError::Full);
        }
        let id = self.last.checked_add(1).ok_or(TableError::Exhausted)?;
        self.last = id;
        self.slots.insert(id, Slot::Opening);
        Ok(id)
    }

    /// Put the opened terminal in its reserved slot. `value` comes back when `id` was not
    /// reserved, or was released meanwhile — the caller still owns it and must end it.
    pub fn fill(&mut self, id: u32, value: T) -> Result<(), T> {
        match self.slots.get_mut(&id) {
            Some(slot @ Slot::Opening) => {
                *slot = Slot::Open(value);
                Ok(())
            }
            _ => Err(value),
        }
    }

    /// Give up a reservation whose terminal never opened. An open terminal is left alone.
    pub fn release(&mut self, id: u32) {
        if matches!(self.slots.get(&id), Some(Slot::Opening)) {
            self.slots.remove(&id);
        }
    }

    /// An open terminal.
    #[must_use]
    pub fn get(&self, id: u32) -> Option<&T> {
        match self.slots.get(&id) {
            Some(Slot::Open(value)) => Some(value),
            _ => None,
        }
    }

    /// Take an open terminal out of the table. Its id is not handed out again.
    pub fn remove(&mut self, id: u32) -> Option<T> {
        match self.slots.get(&id) {
            Some(Slot::Open(_)) => match self.slots.remove(&id) {
                Some(Slot::Open(value)) => Some(value),
                _ => None,
            },
            _ => None,
        }
    }

    /// Every open terminal, taken out at once: a page that reloaded, or a shell quitting.
    /// Reservations stay; their opener finds its slot gone or not and acts on that.
    pub fn drain(&mut self) -> Vec<(u32, T)> {
        let open: Vec<u32> = self
            .slots
            .iter()
            .filter(|(_, slot)| matches!(slot, Slot::Open(_)))
            .map(|(id, _)| *id)
            .collect();
        open.into_iter()
            .filter_map(|id| self.remove(id).map(|value| (id, value)))
            .collect()
    }

    /// Every open terminal, by id in ascending order; a reservation is not one yet. N-WP27's
    /// link reads the shells through this.
    pub fn open(&self) -> impl Iterator<Item = (u32, &T)> + '_ {
        self.slots.iter().filter_map(|(id, slot)| match slot {
            Slot::Open(value) => Some((*id, value)),
            Slot::Opening => None,
        })
    }

    /// Open terminals and reservations together, which is what the limit counts.
    #[must_use]
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// Whether nothing is open or opening.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}

/* ------------------------------------------------------------------ *
 * Size
 * ------------------------------------------------------------------ */

/// The widest pseudo-terminal the shell opens. ConPTY takes its size as a pair of `i16`,
/// so anything past `i16::MAX` would wrap; a few thousand columns is already a screen no
/// font can fill.
pub const MAX_COLUMNS: u16 = 4096;

/// The tallest, for the same reason.
pub const MAX_ROWS: u16 = 2048;

/// Check a size the page asked for. Zero is refused rather than rounded up: a page that
/// measured a box of no size has a layout bug, and a terminal one column wide would hide it.
pub fn pty_size(cols: u16, rows: u16) -> Result<(u16, u16), String> {
    if cols == 0 || rows == 0 {
        return Err(format!(
            "a terminal of {cols} x {rows} has no room to draw in"
        ));
    }
    if cols > MAX_COLUMNS || rows > MAX_ROWS {
        return Err(format!(
            "{cols} x {rows} is larger than the {MAX_COLUMNS} x {MAX_ROWS} a terminal may be"
        ));
    }
    Ok((cols, rows))
}

/* ------------------------------------------------------------------ *
 * The working directory
 * ------------------------------------------------------------------ */

/// Where a terminal starts, and whether that is where it was asked to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkingDirectory {
    /// The folder, or `None` when neither the request nor the home folder is one — the
    /// spawn then leaves the choice to the operating system.
    pub path: Option<PathBuf>,
    /// True when the folder asked for was not used.
    pub fell_back: bool,
}

/// The folder a terminal starts in: the one asked for when it is an **absolute path to an
/// existing directory**, otherwise the home folder.
///
/// Absolute, because a relative path would be resolved against `nazar-desktop.exe`'s own
/// current directory, which is wherever the shortcut or the startup entry happened to
/// start it — a folder nobody chose. Existing, because ConPTY's `CreateProcessW` fails
/// outright on a folder that is not there, and a pane that does not open is worse than one
/// that opens at home. `is_dir` is handed in so the rule runs without a disk.
#[must_use]
pub fn working_directory(
    requested: &str,
    home: Option<&Path>,
    is_dir: &dyn Fn(&Path) -> bool,
) -> WorkingDirectory {
    let asked = requested.trim();
    if !asked.is_empty() {
        let path = Path::new(asked);
        if path.is_absolute() && is_dir(path) {
            return WorkingDirectory {
                path: Some(path.to_path_buf()),
                fell_back: false,
            };
        }
    }
    WorkingDirectory {
        path: home.filter(|home| is_dir(home)).map(Path::to_path_buf),
        fell_back: !asked.is_empty(),
    }
}

/// What the server writes in place of a credential (`packages/server/src/redact.ts`,
/// `SECRET_MASK`). A root carrying it is not a folder anybody has.
pub const REDACTION_MASK: &str = "[redacted]";

/// What the server ends a cut path with (`redact.ts`, after `REDACTION_HEAD` characters).
pub const TRUNCATION_MARK: char = '…';

/// The folder a canvas tab's root stands for (N-WP26).
///
/// **The root is the redacted one, on purpose.** A project tab's root is a session's
/// working directory as the wire carried it: the home folder collapsed to `~`, cut at 80
/// characters with an ellipsis, credentials masked. The unredacted path never reaches the
/// browser and this package does not change that, so the shell turns the redacted form
/// back into a folder where it can and says so where it cannot:
///
/// * `~` alone, or `~` and a separator, is the home folder and what follows it;
/// * a root that was cut (`…` at the end) or masked (`[redacted]`) is not a path any
///   more — part of it is missing — so it opens at home and **says it fell back**;
/// * anything else follows [`working_directory`]: an existing absolute folder, or home.
///
/// An empty root — the All tab, a manual tab — is home and is not a fall-back.
#[must_use]
pub fn tab_folder(
    root: &str,
    home: Option<&Path>,
    is_dir: &dyn Fn(&Path) -> bool,
) -> WorkingDirectory {
    let asked = root.trim();
    let at_home = || home.filter(|home| is_dir(home)).map(Path::to_path_buf);
    if asked.is_empty() {
        return WorkingDirectory {
            path: at_home(),
            fell_back: false,
        };
    }
    if asked.ends_with(TRUNCATION_MARK) || asked.contains(REDACTION_MASK) {
        return WorkingDirectory {
            path: at_home(),
            fell_back: true,
        };
    }
    // A network or device path (`\\server\share`, `\\?\…`, `//server`) is never looked at:
    // asking Windows whether `\\host\share` is a folder is an SMB connection to `host`, and
    // the root came from a page. A project tab's folder is on this machine's own disks.
    if asked.starts_with(r"\\")
        || asked.starts_with("//")
        || asked.starts_with(r"\/")
        || asked.starts_with(r"/\")
    {
        return WorkingDirectory {
            path: at_home(),
            fell_back: true,
        };
    }
    if let Some(rest) = asked.strip_prefix('~') {
        let under = rest.trim_start_matches(['/', '\\']);
        // `~user` is somebody else's home, which this shell does not look up.
        if rest.len() == under.len() && !rest.is_empty() {
            return WorkingDirectory {
                path: at_home(),
                fell_back: true,
            };
        }
        let Some(home) = home else {
            return WorkingDirectory {
                path: None,
                fell_back: true,
            };
        };
        let mut folder = home.to_path_buf();
        for part in under.split(['/', '\\']).filter(|part| !part.is_empty()) {
            folder.push(part);
        }
        if is_dir(&folder) {
            return WorkingDirectory {
                path: Some(folder),
                fell_back: false,
            };
        }
        return WorkingDirectory {
            path: at_home(),
            fell_back: true,
        };
    }
    working_directory(asked, home, is_dir)
}

/* ------------------------------------------------------------------ *
 * The shell
 * ------------------------------------------------------------------ */

/// Which shell a [`Launch`] starts. N-WP26 needs to know, because each one takes a command
/// to run differently: `-NoExit -Command` for the two PowerShells, `/K` for `cmd`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    /// PowerShell 7, `pwsh.exe`.
    Pwsh,
    /// Windows PowerShell 5.1, `powershell.exe`, which every Windows 10 and 11 has.
    WindowsPowerShell,
    /// `cmd.exe`.
    Cmd,
}

/// A program and its arguments, by full path.
///
/// **A struct and not a string**, so that N-WP26's switches — `claude` or `codex` in every
/// new terminal — add arguments to a launch rather than splicing text into a command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    /// What it is, for whoever adds a command to it later.
    pub kind: ShellKind,
    /// The executable, always absolute.
    pub program: PathBuf,
    /// Everything after it.
    pub args: Vec<String>,
    /// Variables set for it on top of the shell's own environment (N-WP26).
    pub env: Vec<(String, String)>,
}

/// Quote a command for PowerShell's `&` operator: one single-quoted string, with every
/// character PowerShell reads as a single quote doubled — the typographic ones included,
/// which it accepts as delimiters too.
fn powershell_quoted(command: &str) -> String {
    let mut out = String::with_capacity(command.len() + 2);
    out.push('\'');
    for c in command.chars() {
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
            out.push(c);
        }
        out.push(c);
    }
    out.push('\'');
    out
}

/// A shell that runs `command` first and **stays** when it exits (N-WP26's switches).
///
/// The agent is the shell's first command, not the terminal's program: when `claude` or
/// `codex` ends — or is not installed, which the shell then says in its own words — the
/// person is left at a prompt in the same folder rather than at a closed pane. The command
/// is a fixed name from [`crate::views::Agent::command`] and never text from a page.
///
/// * PowerShell 7 and Windows PowerShell: `-NoExit -Command & '<command>'`, resolved the
///   way the person typing it would have it resolved — and PowerShell does not look in the
///   current folder, so a `claude.cmd` sitting in a project cannot stand in for the real one.
/// * `cmd`: `/K <command>`. `cmd` *does* look in the current folder first, and the current
///   folder is the project's; every shell [`windows_shell`] describes carries
///   [`NO_CURRENT_FOLDER_SEARCH`], which turns that off.
#[must_use]
pub fn with_agent(shell: Launch, command: &str) -> Launch {
    let mut launch = shell;
    match launch.kind {
        ShellKind::Pwsh | ShellKind::WindowsPowerShell => {
            launch.args.push("-NoExit".to_owned());
            launch.args.push("-Command".to_owned());
            launch
                .args
                .push(format!("& {}", powershell_quoted(command)));
        }
        ShellKind::Cmd => {
            launch.args.push("/K".to_owned());
            launch.args.push(command.to_owned());
        }
    }
    if !launch
        .env
        .iter()
        .any(|(key, _)| key == NO_CURRENT_FOLDER_SEARCH.0)
    {
        launch.env.push(no_current_folder_search());
    }
    launch
}

/// The variable that keeps `cmd.exe` — and `CreateProcess` given a bare name — from looking
/// in the current folder for a program, and its value.
///
/// **Set for every terminal, whichever shell (N-WP26s).** PowerShell never searches the
/// current folder, but what it starts can: `claude` and `codex` installed by npm are `.cmd`
/// shims, a shim runs under `cmd.exe`, and the shim calls `node` by bare name — which
/// `cmd.exe` looks for in the current folder first. The current folder is the project's, so a
/// `node.cmd` committed to a repository would have run in place of Node. The variable is
/// inherited by everything the terminal starts, so the same holds for a `cmd` typed into a
/// PowerShell pane. A program in the current folder still runs when it is named as one
/// (`.\build.cmd`).
pub const NO_CURRENT_FOLDER_SEARCH: (&str, &str) = ("NoDefaultCurrentDirectoryInExePath", "1");

fn no_current_folder_search() -> (String, String) {
    (
        NO_CURRENT_FOLDER_SEARCH.0.to_owned(),
        NO_CURRENT_FOLDER_SEARCH.1.to_owned(),
    )
}

/// The shell a terminal runs on Windows: `pwsh` when it is installed, else Windows
/// PowerShell, else `cmd` — **always by full path**.
///
/// The full path is the point. `CreateProcessW` given a bare name searches the
/// application's folder and the *current directory* before `PATH`, and portable-pty's own
/// lookup joins each `PATH` entry to the name, so a relative entry like `.` means the
/// current directory too. A shell found that way could be any `pwsh.exe` that happened to
/// sit in whatever folder Nazar was started from. So:
///
/// 1. `pwsh.exe` in the first **absolute** `PATH` entry that has it — what the user's own
///    terminal would run;
/// 2. `pwsh.exe` where its installer puts it, `<Program Files>\PowerShell\7`, for a
///    machine whose `PATH` does not say;
/// 3. `powershell.exe` and then `cmd.exe` from `System32`, which the caller reads from
///    `GetSystemDirectoryW` and not from an environment variable anybody could set.
///
/// `None` only when even `cmd.exe` is missing, which is a machine with bigger problems.
#[must_use]
pub fn windows_shell(
    path_var: Option<&OsStr>,
    program_files: Option<&Path>,
    system32: Option<&Path>,
    is_file: &dyn Fn(&Path) -> bool,
) -> Option<Launch> {
    let pwsh = |program: PathBuf| Launch {
        kind: ShellKind::Pwsh,
        program,
        args: vec!["-NoLogo".to_owned()],
        env: vec![no_current_folder_search()],
    };

    if let Some(path_var) = path_var {
        for entry in std::env::split_paths(path_var) {
            if !is_absolute_folder(&entry) {
                continue;
            }
            let candidate = entry.join("pwsh.exe");
            if is_file(&candidate) {
                return Some(pwsh(candidate));
            }
        }
    }

    if let Some(program_files) = program_files.filter(|dir| is_absolute_folder(dir)) {
        let candidate = program_files.join("PowerShell").join("7").join("pwsh.exe");
        if is_file(&candidate) {
            return Some(pwsh(candidate));
        }
    }

    let system32 = system32.filter(|dir| is_absolute_folder(dir))?;
    let windows_powershell = system32
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    if is_file(&windows_powershell) {
        return Some(Launch {
            kind: ShellKind::WindowsPowerShell,
            program: windows_powershell,
            args: vec!["-NoLogo".to_owned()],
            env: vec![no_current_folder_search()],
        });
    }
    let cmd = system32.join("cmd.exe");
    is_file(&cmd).then(|| Launch {
        kind: ShellKind::Cmd,
        program: cmd,
        args: Vec::new(),
        env: vec![no_current_folder_search()],
    })
}

/// An absolute path, judged as Windows judges one whatever this test runs on: `C:\x` and
/// `\\server\share` are, `C:x`, `\x` and `x` are not.
fn is_absolute_folder(path: &Path) -> bool {
    if path.is_absolute() {
        return true;
    }
    let text = path.to_string_lossy();
    let bytes = text.as_bytes();
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');
    drive || text.starts_with(r"\\")
}

/* ------------------------------------------------------------------ *
 * Pacing the output
 * ------------------------------------------------------------------ */

/// The longest a read waits to be sent while the terminal is busy.
///
/// N-WP22 measured it: 79,015 ConPTY reads during a 10 MB flood went out as 537 sends,
/// the page parsed each before the next arrived, and a keystroke's echo still reached the
/// page in 2 ms because a quiet line sends at once.
pub const FRAME: Duration = Duration::from_millis(8);

/// The size of one read from ConPTY. ConPTY hands over at most what it has rendered, so a
/// larger buffer does not make a read wait for more.
pub const READ_BUFFER: usize = 64 * 1024;

/// When the next batch of output may go to the page.
///
/// A send is one IPC message, so a flood that arrives as thousands of small reads must not
/// become thousands of messages. The pacer lets a send through at once when the line has
/// been quiet for a [`FRAME`] — an echo is never held back — and otherwise holds it until a
/// frame has passed since the last one, gathering everything that arrives meanwhile. Under
/// a flood that is at most `1 s / FRAME` messages a second, each as large as the flood
/// makes it.
#[derive(Debug, Clone)]
pub struct Pacer {
    frame: Duration,
    last: Option<Instant>,
}

impl Pacer {
    /// A pacer that has never sent.
    #[must_use]
    pub fn new(frame: Duration) -> Self {
        Pacer { frame, last: None }
    }

    /// How long to wait at `now` before sending what has gathered.
    #[must_use]
    pub fn wait(&self, now: Instant) -> Duration {
        match self.last {
            None => Duration::ZERO,
            Some(last) => self
                .frame
                .saturating_sub(now.saturating_duration_since(last)),
        }
    }

    /// Record a send at `now`.
    pub fn sent(&mut self, now: Instant) {
        self.last = Some(now);
    }
}

/* ------------------------------------------------------------------ *
 * Flow control
 * ------------------------------------------------------------------ */

/// How much of one terminal's output may be read from ConPTY and not yet acknowledged by
/// the page before the reader stops reading (N-WP25).
///
/// The page acknowledges bytes once xterm.js has parsed them (`pane_ack`). Without a limit
/// nothing slows a terminal the page cannot keep up with. N-WP25 measured twelve terminals
/// flooding for twelve seconds beside a thirteenth, quiet one, three runs each way, back to
/// back (`docs/PROJECT.md` §8). With the limit lifted the newest line on screen was 1.7 –
/// 2.6 s old (p95) and still falling behind, 2.0 – 8.5 MB sat in the page unparsed, and a
/// key typed into the quiet terminal took 0.9 – 2.8 s (p95) to come back. With this window:
/// 207 – 282 ms, 130 – 192 KB, and 114 – 192 ms, for 4.8 MB/s of output against 5.2 – 5.9.
/// A reader that has this much in flight waits, ConPTY's pipe fills, and the program
/// writing to it blocks — what a real terminal does when it cannot draw as fast as it is
/// written to.
///
/// Only this one size was measured; a larger window trades echo for throughput, and
/// changing it is a change to measure again.
pub const ACK_WINDOW: u64 = 64 * 1024;

/// One terminal's credit: what has been read and not yet acknowledged.
///
/// An acknowledgement larger than what is outstanding counts as all of it — so a page that
/// acknowledges too much, by a bug or on purpose, can never buy more than one window in
/// flight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credit {
    window: u64,
    unacked: u64,
    closed: bool,
    high_water: u64,
}

impl Credit {
    /// A terminal with nothing in flight.
    #[must_use]
    pub fn new(window: u64) -> Self {
        Credit {
            window,
            unacked: 0,
            closed: false,
            high_water: 0,
        }
    }

    /// Whether the reader may read again: there is room in the window, or the terminal is
    /// closing and the reader must run to its end-of-file.
    #[must_use]
    pub fn may_read(&self) -> bool {
        self.closed || self.unacked < self.window
    }

    /// `bytes` were read and are on their way to the page.
    pub fn read(&mut self, bytes: usize) {
        self.unacked = self
            .unacked
            .saturating_add(u64::try_from(bytes).unwrap_or(u64::MAX));
        self.high_water = self.high_water.max(self.unacked);
    }

    /// The page has parsed `bytes`.
    pub fn ack(&mut self, bytes: u64) {
        self.unacked = self.unacked.saturating_sub(bytes);
    }

    /// The terminal is ending: the reader is let go whatever is outstanding.
    pub fn close(&mut self) {
        self.closed = true;
    }

    /// Read and not yet acknowledged.
    #[must_use]
    pub fn unacked(&self) -> u64 {
        self.unacked
    }

    /// The most that was ever outstanding at once.
    #[must_use]
    pub fn high_water(&self) -> u64 {
        self.high_water
    }
}

/* ------------------------------------------------------------------ *
 * Where each webview may go
 * ------------------------------------------------------------------ */

/// Whether a URL is the application's own origin: `http://tauri.localhost` (or `https`)
/// on Windows, `tauri://localhost` on macOS and Linux.
#[must_use]
pub fn is_app_origin(scheme: &str, host: Option<&str>) -> bool {
    matches!(
        (scheme, host),
        ("http" | "https", Some("tauri.localhost")) | ("tauri", Some("localhost"))
    )
}

/// The panes page may only ever show the application's own pages.
///
/// The terminal commands are granted to the webview labelled `panes` and to the
/// application's origin (`capabilities/panes.json`, no `remote` block), so a remote page
/// in that webview would already be refused every one of them. This keeps such a page from
/// being shown there at all — belt and braces, and the braces cost one comparison.
#[must_use]
pub fn panes_may_navigate(scheme: &str, host: Option<&str>) -> bool {
    is_app_origin(scheme, host)
}

/// A URL as the navigation rules read it: its parts, parsed by the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UrlParts<'a> {
    /// Lower case, as a URL parser gives it.
    pub scheme: &'a str,
    /// As a URL parser gives it: an IPv6 address in brackets, an IPv4 one normalised.
    pub host: Option<&'a str>,
    /// The port, written or the scheme's default.
    pub port: Option<u16>,
    /// The path, `/` for none.
    pub path: &'a str,
    /// Whether the URL carries a user name or a password.
    pub has_credentials: bool,
}

/// The host the canvas server listens on and the canvas is shown from. Never `localhost`:
/// the shell navigates to the address it builds from the port, and a name is one more thing
/// that could resolve somewhere else.
pub const CANVAS_HOST: &str = "127.0.0.1";

/// Whether `url` is the canvas's origin **exactly**: `http://127.0.0.1:<port>`, where `port`
/// is the one the server this shell started or adopted is on now (N-WP26s). `None` — no
/// server, or one being restarted — is no origin at all.
#[must_use]
pub fn is_canvas_origin(url: &UrlParts<'_>, server_port: Option<u16>) -> bool {
    let Some(port) = server_port else {
        return false;
    };
    url.scheme == "http"
        && url.host == Some(CANVAS_HOST)
        && url.port == Some(port)
        && !url.has_credentials
}

/// The canvas's webview may show the boot page and the canvas the shell's own server serves,
/// and **nothing else** (N-WP26s).
///
/// Before, it could go anywhere but the application's other pages, and the capability that
/// gives the canvas its commands matches any port on the loopback address: another local
/// server's page loaded in this webview would have held every canvas command — turning the
/// module on, choosing the agent a new terminal starts, re-rooting a tab, restarting the
/// server. The canvas has no link that navigates its own webview (its links open with
/// `window.open`, which is not a navigation of this webview), so there is nothing to hand to
/// the system browser instead. A path on the canvas's own origin is any path: the canvas
/// reloads itself with a query to switch its demo mode.
///
/// N-WP22 measured why the application's own pages other than the boot page are refused
/// too: a page that lands there runs with whatever this webview is granted.
#[must_use]
pub fn canvas_may_navigate(url: &UrlParts<'_>, server_port: Option<u16>) -> bool {
    if is_app_origin(url.scheme, url.host) {
        // The application's origin has no port of its own: `tauri.localhost` with one is a
        // name Chromium resolves to the loopback address, not the application's pages.
        let default_port = matches!(
            (url.scheme, url.port),
            ("http", Some(80)) | ("https", Some(443)) | ("tauri", None)
        );
        return default_port
            && !url.has_credentials
            && matches!(url.path, "" | "/" | "/index.html");
    }
    is_canvas_origin(url, server_port)
}

#[cfg(test)]
mod tests {
    use super::*;

    /* ---- the table ---------------------------------------------------- */

    #[test]
    fn ids_start_at_one_and_are_never_handed_out_twice() {
        let mut table = TerminalTable::default();
        let a = table.reserve().expect("room");
        let b = table.reserve().expect("room");
        assert_eq!((a, b), (1, 2));
        table.fill(a, "a").expect("reserved");
        table.fill(b, "b").expect("reserved");

        assert_eq!(table.remove(a), Some("a"));
        let c = table.reserve().expect("room");
        assert_eq!(c, 3, "a closed terminal's id is not reused");
        assert_eq!(table.get(a), None, "and it reaches nothing afterwards");
        assert_eq!(table.remove(a), None, "closing it twice is a no-op");
    }

    #[test]
    fn a_reservation_counts_against_the_limit_before_it_is_filled() {
        let mut table: TerminalTable<u8> = TerminalTable::default();
        for _ in 0..MAX_TERMINALS {
            table.reserve().expect("room");
        }
        assert_eq!(table.reserve(), Err(TableError::Full));
        assert_eq!(table.len(), MAX_TERMINALS);

        table.release(1);
        assert!(
            table.reserve().is_ok(),
            "a released reservation frees its room"
        );
    }

    #[test]
    fn an_opening_terminal_cannot_be_reached_until_it_is_open() {
        let mut table = TerminalTable::default();
        let id = table.reserve().expect("room");
        assert_eq!(table.get(id), None);
        assert_eq!(
            table.remove(id),
            None,
            "a close in flight does not take the slot"
        );
        table.fill(id, 7).expect("reserved");
        assert_eq!(table.get(id), Some(&7));
        assert_eq!(
            table.fill(id, 8),
            Err(8),
            "an open slot is not filled twice"
        );
        table.release(id);
        assert_eq!(
            table.get(id),
            Some(&7),
            "release leaves an open terminal alone"
        );
    }

    #[test]
    fn a_slot_released_while_opening_hands_the_terminal_back_to_its_opener() {
        let mut table = TerminalTable::default();
        let id = table.reserve().expect("room");
        table.release(id);
        assert_eq!(table.fill(id, "orphan"), Err("orphan"));
        assert_eq!(table.fill(99, "never reserved"), Err("never reserved"));
    }

    #[test]
    fn the_open_terminals_are_listed_in_id_order_and_a_reservation_is_not_one() {
        let mut table = TerminalTable::default();
        let a = table.reserve().expect("room");
        let opening = table.reserve().expect("room");
        let c = table.reserve().expect("room");
        table.fill(c, 'c').expect("reserved");
        table.fill(a, 'a').expect("reserved");
        let listed: Vec<(u32, char)> = table.open().map(|(id, v)| (id, *v)).collect();
        assert_eq!(listed, [(a, 'a'), (c, 'c')]);
        table.fill(opening, 'b').expect("reserved");
        assert_eq!(table.open().count(), 3);
    }

    #[test]
    fn draining_takes_every_open_terminal_and_leaves_reservations() {
        let mut table = TerminalTable::default();
        let a = table.reserve().expect("room");
        let b = table.reserve().expect("room");
        let opening = table.reserve().expect("room");
        table.fill(a, 'a').expect("reserved");
        table.fill(b, 'b').expect("reserved");

        assert_eq!(table.drain(), vec![(a, 'a'), (b, 'b')]);
        assert_eq!(table.len(), 1, "the one still opening keeps its place");
        table.fill(opening, 'c').expect("still reserved");
        assert_eq!(table.drain(), vec![(opening, 'c')]);
        assert!(table.is_empty());
    }

    #[test]
    fn the_last_id_is_the_last_one() {
        let mut table: TerminalTable<()> = TerminalTable {
            last: u32::MAX - 1,
            slots: BTreeMap::new(),
        };
        assert_eq!(table.reserve(), Ok(u32::MAX));
        assert_eq!(table.reserve(), Err(TableError::Exhausted));
    }

    /* ---- size --------------------------------------------------------- */

    #[test]
    fn a_size_is_checked_and_never_rounded() {
        assert_eq!(pty_size(80, 24), Ok((80, 24)));
        assert_eq!(pty_size(MAX_COLUMNS, MAX_ROWS), Ok((MAX_COLUMNS, MAX_ROWS)));
        assert!(pty_size(0, 24).is_err());
        assert!(pty_size(80, 0).is_err());
        assert!(pty_size(MAX_COLUMNS + 1, 24).is_err());
        assert!(pty_size(80, MAX_ROWS + 1).is_err());
        // ConPTY's COORD is a pair of i16; the bound keeps every size inside it.
        assert!(i16::try_from(MAX_COLUMNS).is_ok() && i16::try_from(MAX_ROWS).is_ok());
    }

    /* ---- the working directory --------------------------------------- */

    fn absolute(parts: &[&str]) -> PathBuf {
        let mut path = if cfg!(windows) {
            PathBuf::from(r"C:\")
        } else {
            PathBuf::from("/")
        };
        for part in parts {
            path.push(part);
        }
        path
    }

    #[test]
    fn an_existing_absolute_folder_is_where_the_terminal_starts() {
        let project = absolute(&["work", "nazar"]);
        let home = absolute(&["Users", "someone"]);
        let dirs = [project.clone(), home.clone()];
        let is_dir = |path: &Path| dirs.iter().any(|dir| dir == path);

        let chosen = working_directory(&project.to_string_lossy(), Some(&home), &is_dir);
        assert_eq!(chosen.path.as_deref(), Some(project.as_path()));
        assert!(!chosen.fell_back);

        // Surrounding whitespace is a typing accident, not part of a folder's name.
        let padded = format!("  {}  ", project.to_string_lossy());
        assert_eq!(
            working_directory(&padded, Some(&home), &is_dir).path,
            Some(project)
        );
    }

    #[test]
    fn anything_else_falls_back_to_home_and_says_so() {
        let home = absolute(&["Users", "someone"]);
        let is_dir = |path: &Path| path == home.as_path();
        let missing = absolute(&["no", "such", "folder"]);

        for asked in [
            missing.to_string_lossy().into_owned(),
            "relative\\folder".to_owned(),
            "relative/folder".to_owned(),
            "..".to_owned(),
        ] {
            let chosen = working_directory(&asked, Some(&home), &is_dir);
            assert_eq!(chosen.path.as_deref(), Some(home.as_path()), "{asked}");
            assert!(chosen.fell_back, "{asked}");
        }

        // An empty request is not a fall-back: home is what it asks for.
        let empty = working_directory("  ", Some(&home), &is_dir);
        assert_eq!(empty.path.as_deref(), Some(home.as_path()));
        assert!(!empty.fell_back);
    }

    #[test]
    fn with_no_usable_home_the_choice_is_left_to_the_operating_system() {
        let is_dir = |_: &Path| false;
        let home = absolute(&["gone"]);
        assert_eq!(working_directory("", Some(&home), &is_dir).path, None);
        assert_eq!(working_directory("", None, &is_dir).path, None);
    }

    /* ---- a canvas tab's folder (N-WP26) ------------------------------ */

    #[test]
    fn a_tilde_root_is_the_home_folder_and_what_follows_it_whichever_separator() {
        let home = absolute(&["Users", "someone"]);
        let project = home.join("work").join("pane folder ü");
        let dirs = [home.clone(), project.clone()];
        let is_dir = |path: &Path| dirs.iter().any(|dir| dir == path);

        for root in [
            r"~\work\pane folder ü",
            "~/work/pane folder ü",
            r"~\work\\pane folder ü\",
            "  ~/work/pane folder ü  ",
        ] {
            let chosen = tab_folder(root, Some(&home), &is_dir);
            assert_eq!(chosen.path.as_deref(), Some(project.as_path()), "{root:?}");
            assert!(!chosen.fell_back, "{root:?}");
        }
        for root in ["~", r"~\", "~/"] {
            let chosen = tab_folder(root, Some(&home), &is_dir);
            assert_eq!(chosen.path.as_deref(), Some(home.as_path()), "{root:?}");
            assert!(!chosen.fell_back, "{root:?}");
        }
    }

    #[test]
    fn a_cut_a_masked_a_missing_or_a_relative_root_opens_at_home_and_says_so() {
        let home = absolute(&["Users", "someone"]);
        let project = home.join("work").join("nazar");
        let dirs = [home.clone(), project.clone()];
        let is_dir = |path: &Path| dirs.iter().any(|dir| dir == path);

        for root in [
            // Cut at 80 characters by the server: whatever followed is gone.
            r"~\work\nazar\a-folder-whose-name-was-long-enough-to-be-cut-by-the-server…",
            // Even when what is left would name a folder that exists.
            r"~\work\nazar…",
            r"~\work\[redacted]\nazar",
            r"~\work\no such folder",
            "~someone-else/work",
            r"work\nazar",
            "..",
        ] {
            let chosen = tab_folder(root, Some(&home), &is_dir);
            assert_eq!(chosen.path.as_deref(), Some(home.as_path()), "{root:?}");
            assert!(chosen.fell_back, "{root:?}");
        }
        let missing = absolute(&["no", "such", "folder"]);
        let chosen = tab_folder(&missing.to_string_lossy(), Some(&home), &is_dir);
        assert!(chosen.fell_back);
        assert_eq!(chosen.path.as_deref(), Some(home.as_path()));
    }

    #[test]
    fn a_network_or_device_root_is_never_looked_at() {
        let home = absolute(&["Users", "someone"]);
        let looked = std::cell::RefCell::new(Vec::<PathBuf>::new());
        let is_dir = |path: &Path| {
            looked.borrow_mut().push(path.to_path_buf());
            path == home.as_path()
        };
        for root in [
            r"\\server\share\proj",
            "//server/share/proj",
            r"\\?\C:\proj",
            r"\\.\pipe\x",
            r"\/server\share",
        ] {
            looked.borrow_mut().clear();
            let chosen = tab_folder(root, Some(&home), &is_dir);
            assert!(chosen.fell_back, "{root:?}");
            assert_eq!(chosen.path.as_deref(), Some(home.as_path()), "{root:?}");
            assert!(
                looked.borrow().iter().all(|path| path == &home),
                "{root:?} was looked at: {:?}",
                looked.borrow()
            );
        }
    }

    #[test]
    fn an_absolute_root_that_exists_is_used_as_it_is() {
        let home = absolute(&["Users", "someone"]);
        let elsewhere = absolute(&["src", "nazar"]);
        let dirs = [home.clone(), elsewhere.clone()];
        let is_dir = |path: &Path| dirs.iter().any(|dir| dir == path);
        let chosen = tab_folder(&elsewhere.to_string_lossy(), Some(&home), &is_dir);
        assert_eq!(chosen.path.as_deref(), Some(elsewhere.as_path()));
        assert!(!chosen.fell_back);
    }

    #[test]
    fn no_root_is_home_and_not_a_fall_back() {
        let home = absolute(&["Users", "someone"]);
        let is_dir = |path: &Path| path == home.as_path();
        for root in ["", "   "] {
            let chosen = tab_folder(root, Some(&home), &is_dir);
            assert_eq!(chosen.path.as_deref(), Some(home.as_path()));
            assert!(!chosen.fell_back);
        }
        let nowhere = tab_folder("~/work", None, &is_dir);
        assert_eq!(nowhere.path, None);
        assert!(nowhere.fell_back, "a tilde with no home to put under it");
    }

    /* ---- an agent before the shell (N-WP26) --------------------------- */

    fn shell(kind: ShellKind) -> Launch {
        Launch {
            kind,
            program: absolute(&["shell.exe"]),
            args: if kind == ShellKind::Cmd {
                Vec::new()
            } else {
                vec!["-NoLogo".to_owned()]
            },
            env: Vec::new(),
        }
    }

    #[test]
    fn a_powershell_runs_the_agent_first_and_stays_when_it_exits() {
        for kind in [ShellKind::Pwsh, ShellKind::WindowsPowerShell] {
            let launch = with_agent(shell(kind), "claude");
            assert_eq!(
                launch.program,
                absolute(&["shell.exe"]),
                "the shell is still the program"
            );
            assert_eq!(
                launch.args,
                ["-NoLogo", "-NoExit", "-Command", "& 'claude'"]
            );
            // N-WP26s: under PowerShell too. An npm `claude.cmd` shim runs under cmd.exe and
            // calls `node` by bare name, which cmd.exe looks for in the project's folder.
            assert_eq!(launch.env, [no_current_folder_search()]);
        }
    }

    #[test]
    fn cmd_runs_the_agent_with_k_and_never_from_the_current_folder() {
        let launch = with_agent(shell(ShellKind::Cmd), "codex");
        assert_eq!(launch.args, ["/K", "codex"]);
        assert_eq!(
            launch.env,
            [(
                "NoDefaultCurrentDirectoryInExePath".to_owned(),
                "1".to_owned()
            )]
        );
    }

    /// N-WP26s: every shell `windows_shell` describes keeps the current folder out of the
    /// search for a program named bare — with an agent or without one, whichever shell —
    /// and an agent added to it does not set it twice.
    #[test]
    fn every_shell_keeps_the_current_folder_out_of_the_program_search() {
        let system32 = Path::new(r"C:\Windows\System32");
        let program_files = Path::new(r"C:\Program Files");
        let pwsh = program_files.join("PowerShell").join("7").join("pwsh.exe");
        let powershell = system32
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        let cmd = system32.join("cmd.exe");
        for only in [pwsh, powershell, cmd] {
            let launch = windows_shell(None, Some(program_files), Some(system32), &|p: &Path| {
                p == only.as_path()
            })
            .expect("a shell");
            assert_eq!(launch.env, [no_current_folder_search()], "{only:?}");
            for agent in ["claude", "codex"] {
                let with = with_agent(launch.clone(), agent);
                assert_eq!(with.env, [no_current_folder_search()], "{only:?} {agent}");
            }
        }
        assert_eq!(
            NO_CURRENT_FOLDER_SEARCH,
            ("NoDefaultCurrentDirectoryInExePath", "1")
        );
    }

    #[test]
    fn a_command_with_quotes_in_it_stays_one_powershell_string() {
        let launch = with_agent(shell(ShellKind::Pwsh), "C:\\it's here\\a\u{2019}b.cmd");
        assert_eq!(
            launch.args.last().map(String::as_str),
            Some("& 'C:\\it''s here\\a\u{2019}\u{2019}b.cmd'")
        );
    }

    /* ---- the shell ---------------------------------------------------- */

    fn windows_paths(entries: &[&str]) -> std::ffi::OsString {
        // `split_paths` splits on `;` on Windows and `:` elsewhere, and a drive letter has a
        // colon in it, so the made-up PATH is joined the way this platform splits.
        std::env::join_paths(entries).expect("joinable")
    }

    #[test]
    fn pwsh_on_path_wins_and_comes_back_by_its_full_path() {
        if !cfg!(windows) {
            // A Windows PATH cannot be expressed on a platform whose separator is the colon
            // in `C:`; the rule is the same and is checked where its paths exist.
            return;
        }
        let path = windows_paths(&[r"C:\Tools", r"C:\Program Files\PowerShell\7"]);
        let pwsh = PathBuf::from(r"C:\Program Files\PowerShell\7\pwsh.exe");
        let files = [pwsh.clone(), PathBuf::from(r"C:\Windows\System32\cmd.exe")];
        let is_file = |p: &Path| files.iter().any(|f| f == p);

        let launch = windows_shell(
            Some(&path),
            None,
            Some(Path::new(r"C:\Windows\System32")),
            &is_file,
        )
        .expect("a shell");
        assert_eq!(launch.kind, ShellKind::Pwsh);
        assert_eq!(launch.program, pwsh);
        assert_eq!(launch.args, ["-NoLogo"]);
    }

    #[test]
    fn a_relative_path_entry_is_never_searched() {
        if !cfg!(windows) {
            return;
        }
        // `.` is the current directory, which is whatever folder Nazar was started from. A
        // pwsh.exe planted there must not be the shell every pane runs.
        let path = windows_paths(&[".", "bin", ""]);
        let is_file = |p: &Path| {
            p == Path::new(r".\pwsh.exe")
                || p == Path::new(r"bin\pwsh.exe")
                || p == Path::new("pwsh.exe")
                || p == Path::new(r"C:\Windows\System32\cmd.exe")
        };
        let launch = windows_shell(
            Some(&path),
            None,
            Some(Path::new(r"C:\Windows\System32")),
            &is_file,
        )
        .expect("a shell");
        assert_eq!(launch.kind, ShellKind::Cmd);
        assert_eq!(launch.program, Path::new(r"C:\Windows\System32\cmd.exe"));
    }

    #[test]
    fn without_pwsh_it_is_windows_powershell_then_cmd_from_system32() {
        // The expected paths are joined rather than spelled, so the rule is checked on a
        // runner whose separator is `/` as well.
        let system32 = Path::new(r"C:\Windows\System32");
        let program_files = Path::new(r"C:\Program Files");

        // pwsh where its installer puts it, with nothing on PATH.
        let installed = program_files.join("PowerShell").join("7").join("pwsh.exe");
        let only = |file: PathBuf| move |p: &Path| p == file.as_path();
        let launch = windows_shell(
            None,
            Some(program_files),
            Some(system32),
            &only(installed.clone()),
        )
        .expect("a shell");
        assert_eq!((launch.kind, launch.program), (ShellKind::Pwsh, installed));

        let powershell = system32
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        let cmd = system32.join("cmd.exe");
        let both = [powershell.clone(), cmd.clone()];
        let launch = windows_shell(None, Some(program_files), Some(system32), &|p: &Path| {
            both.iter().any(|f| f == p)
        })
        .expect("a shell");
        assert_eq!(launch.kind, ShellKind::WindowsPowerShell);
        assert_eq!(launch.program, powershell);
        assert_eq!(launch.args, ["-NoLogo"]);

        let launch = windows_shell(None, None, Some(system32), &only(cmd.clone())).expect("cmd");
        assert_eq!(launch.kind, ShellKind::Cmd);
        assert_eq!(launch.program, cmd);
        assert!(launch.args.is_empty());

        assert_eq!(
            windows_shell(None, None, Some(system32), &|_: &Path| false),
            None
        );
        assert_eq!(
            windows_shell(None, None, Some(Path::new("System32")), &|_: &Path| true),
            None,
            "a relative System32 is not System32"
        );
    }

    #[test]
    fn windows_absolute_paths_are_recognised_on_every_platform() {
        assert!(is_absolute_folder(Path::new(r"C:\Windows")));
        assert!(is_absolute_folder(Path::new("C:/Windows")));
        assert!(is_absolute_folder(Path::new(r"\\server\share")));
        assert!(!is_absolute_folder(Path::new(r"C:Windows")));
        assert!(!is_absolute_folder(Path::new("bin")));
        assert!(!is_absolute_folder(Path::new(".")));
        assert!(!is_absolute_folder(Path::new("")));
    }

    /* ---- pacing ------------------------------------------------------- */

    #[test]
    fn a_quiet_line_sends_at_once_and_a_busy_one_once_a_frame() {
        let start = Instant::now();
        let mut pacer = Pacer::new(FRAME);
        assert_eq!(
            pacer.wait(start),
            Duration::ZERO,
            "the first send is not held"
        );
        pacer.sent(start);

        let soon = start + Duration::from_millis(3);
        assert_eq!(
            pacer.wait(soon),
            Duration::from_millis(5),
            "the rest of the frame"
        );

        let later = start + FRAME;
        assert_eq!(pacer.wait(later), Duration::ZERO, "a frame later it goes");
        let quiet = start + Duration::from_secs(2);
        assert_eq!(
            pacer.wait(quiet),
            Duration::ZERO,
            "an echo after a pause is not held"
        );
    }

    #[test]
    fn a_clock_that_runs_backwards_does_not_hold_a_send_for_longer_than_a_frame() {
        let start = Instant::now() + Duration::from_secs(1);
        let mut pacer = Pacer::new(FRAME);
        pacer.sent(start);
        let earlier = start - Duration::from_millis(500);
        assert_eq!(pacer.wait(earlier), FRAME);
    }

    #[test]
    fn under_a_flood_the_sends_are_bounded_by_the_frame() {
        // One read every 100 microseconds for a second, sent whenever the pacer allows.
        let start = Instant::now();
        let mut pacer = Pacer::new(FRAME);
        let mut sends = 0u32;
        let mut now = start;
        let end = start + Duration::from_secs(1);
        while now < end {
            if pacer.wait(now).is_zero() {
                pacer.sent(now);
                sends += 1;
            }
            now += Duration::from_micros(100);
        }
        let ceiling = 1000 / u32::try_from(FRAME.as_millis()).expect("small") + 1;
        assert!(
            sends <= ceiling,
            "{sends} sends in a second, more than {ceiling}"
        );
        assert!(
            sends >= ceiling - 2,
            "{sends} sends: the pacer starved the page"
        );
    }

    /* ---- flow control ------------------------------------------------- */

    #[test]
    fn the_reader_stops_at_the_window_and_starts_again_when_the_page_catches_up() {
        let mut credit = Credit::new(1000);
        assert!(credit.may_read());
        credit.read(600);
        assert!(credit.may_read(), "600 of 1000 in flight");
        credit.read(600);
        assert!(
            !credit.may_read(),
            "a read may overshoot the window, and then it stops"
        );
        assert_eq!((credit.unacked(), credit.high_water()), (1200, 1200));
        credit.ack(200);
        assert!(
            !credit.may_read(),
            "a full window is a full window: 1000 of 1000 waits"
        );
        credit.ack(1);
        assert!(credit.may_read(), "999 of 1000 reads");
        credit.ack(1000);
        assert_eq!(credit.unacked(), 0);
        assert_eq!(credit.high_water(), 1200, "the high-water mark is kept");
    }

    #[test]
    fn an_acknowledgement_never_buys_more_than_one_window() {
        let mut credit = Credit::new(1000);
        credit.ack(u64::MAX);
        assert_eq!(credit.unacked(), 0);
        credit.read(999);
        assert!(credit.may_read());
        credit.read(1);
        assert!(
            !credit.may_read(),
            "an early over-acknowledgement is not banked"
        );
        credit.read(usize::MAX);
        assert_eq!(credit.unacked(), u64::MAX, "and nothing wraps");
    }

    #[test]
    fn a_closing_terminal_lets_its_reader_go() {
        let mut credit = Credit::new(10);
        credit.read(10_000);
        assert!(!credit.may_read());
        credit.close();
        assert!(
            credit.may_read(),
            "the reader runs on to its end-of-file and exits"
        );
    }

    #[test]
    fn the_window_is_the_one_n_wp25_measured() {
        // docs/PROJECT.md §8: changing it is a change to re-measure.
        assert_eq!(ACK_WINDOW, 64 * 1024);
        assert!(
            ACK_WINDOW >= READ_BUFFER as u64,
            "a window must hold a whole read"
        );
    }

    /* ---- navigation --------------------------------------------------- */

    #[test]
    fn the_app_origin_is_recognised_on_every_platform_and_nothing_else_is() {
        assert!(is_app_origin("http", Some("tauri.localhost")));
        assert!(is_app_origin("https", Some("tauri.localhost")));
        assert!(is_app_origin("tauri", Some("localhost")));
        assert!(!is_app_origin("http", Some("127.0.0.1")));
        assert!(!is_app_origin("http", Some("localhost")));
        assert!(!is_app_origin("http", Some("tauri.localhost.example.com")));
        assert!(!is_app_origin("file", None));
    }

    #[test]
    fn the_panes_webview_never_leaves_the_application() {
        assert!(panes_may_navigate("http", Some("tauri.localhost")));
        assert!(panes_may_navigate("tauri", Some("localhost")));
        assert!(!panes_may_navigate("http", Some("127.0.0.1")));
        assert!(!panes_may_navigate("https", Some("example.com")));
        assert!(!panes_may_navigate("about", None));
    }

    fn url<'a>(scheme: &'a str, host: &'a str, port: Option<u16>, path: &'a str) -> UrlParts<'a> {
        UrlParts {
            scheme,
            host: Some(host),
            port,
            path,
            has_credentials: false,
        }
    }

    #[test]
    fn the_canvas_webview_shows_the_boot_page_and_its_own_server_and_nothing_else() {
        let server = Some(50_139);
        // The boot page, on every platform's spelling of the application's origin.
        assert!(canvas_may_navigate(
            &url("http", "tauri.localhost", Some(80), "/"),
            server
        ));
        assert!(canvas_may_navigate(
            &url("https", "tauri.localhost", Some(443), "/index.html"),
            server
        ));
        assert!(canvas_may_navigate(
            &url("tauri", "localhost", None, "/"),
            server
        ));
        // The canvas, at any path on its own origin.
        assert!(canvas_may_navigate(
            &url("http", "127.0.0.1", server, "/"),
            server
        ));
        assert!(canvas_may_navigate(
            &url("http", "127.0.0.1", server, "/index.html"),
            server
        ));

        // N-WP26s: everything else.
        for (what, other) in [
            ("another port", url("http", "127.0.0.1", Some(50_140), "/")),
            ("the default port", url("http", "127.0.0.1", Some(80), "/")),
            ("localhost", url("http", "localhost", server, "/")),
            ("IPv6 loopback", url("http", "[::1]", server, "/")),
            ("https", url("https", "127.0.0.1", server, "/")),
            (
                "a name ending in the address",
                url("http", "127.0.0.1.evil", server, "/"),
            ),
            (
                "the web",
                url("https", "github.com", Some(443), "/xfurqan0/nazar"),
            ),
            (
                "the panes page",
                url("http", "tauri.localhost", Some(80), "/panes.html"),
            ),
            (
                "the panes page on macOS",
                url("tauri", "localhost", None, "/panes.html"),
            ),
            (
                "a shell asset",
                url("http", "tauri.localhost", Some(80), "/vendor/xterm.js"),
            ),
        ] {
            assert!(!canvas_may_navigate(&other, server), "{what}");
        }
        for scheme in ["file", "data", "javascript", "about", "blob"] {
            let odd = UrlParts {
                scheme,
                host: None,
                port: None,
                path: "x",
                has_credentials: false,
            };
            assert!(!canvas_may_navigate(&odd, server), "{scheme}:");
        }
        let with_user = UrlParts {
            has_credentials: true,
            ..url("http", "127.0.0.1", server, "/")
        };
        assert!(!canvas_may_navigate(&with_user, server), "credentials");

        // With no server — none yet, or one being restarted — only the boot page.
        assert!(!canvas_may_navigate(
            &url("http", "127.0.0.1", server, "/"),
            None
        ));
        assert!(canvas_may_navigate(
            &url("http", "tauri.localhost", Some(80), "/"),
            None
        ));
    }

    #[test]
    fn the_canvas_origin_is_exact() {
        let server = Some(4242);
        assert!(is_canvas_origin(
            &url("http", "127.0.0.1", server, "/x"),
            server
        ));
        assert!(!is_canvas_origin(
            &url("http", "127.0.0.1", Some(4243), "/"),
            server
        ));
        assert!(!is_canvas_origin(
            &url("http", "localhost", server, "/"),
            server
        ));
        assert!(!is_canvas_origin(
            &url("http", "tauri.localhost", Some(80), "/"),
            server
        ));
        assert!(!is_canvas_origin(
            &url("http", "127.0.0.1", server, "/"),
            None
        ));
    }
}
