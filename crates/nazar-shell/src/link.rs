//! Which terminal pane a session runs in (N-WP27), with no process handle in sight.
//!
//! ```text
//!   canvas ── set_sessions [{id, provider, pid, name, state, cwd?, startedAt?}] ──▶ read_sessions
//!   shell  ── the panes' shells + one process snapshot ──▶ link ──▶ badges ──▶ the panes page
//!                                         links + the process tree ─┴─▶ would_end (N-WP28)
//! ```
//!
//! The canvas knows the sessions and the shell knows the terminals; neither knows which
//! runs in which. Everything that decides it is here, over data somebody else collected —
//! a process table, a creation-time lookup, a folder resolver — so it is tested on three
//! operating systems with made-up processes, exactly like the jump's walk (`proc.rs`).
//!
//! **Claude: the process tree.** A Claude card carries its process id. The session runs in
//! a pane when that pane's shell is one of the process's ancestors, found by walking up
//! from the session ([`LINK_DEPTH`] steps at most) and taking the **nearest** shell, so a
//! pane opened inside another pane's tree is the one that wins. This is what links a
//! `claude` typed by hand into a plain shell: nothing has to have been started by Nazar.
//!
//! **Codex: folder and start time, and only one.** A Codex card has no process id
//! (`docs/pinned-internal-formats.md`). A process under a pane named like Codex
//! ([`is_codex_name`]) is matched to the Codex cards whose folder is the folder the pane was
//! opened in and whose start lies within [`CODEX_EARLY_MS`] before and [`CODEX_LATE_MS`]
//! after the process was created. The link exists only when the card matches exactly one
//! such process **and** that process matches exactly one card: an unknown link is a state,
//! not a guess.
//!
//! **Three things a pid cannot be trusted with**, each a check against creation times:
//!
//! 1. a pane's shell is still the process the pane spawned — its pid and the creation time
//!    recorded at spawn must both match, or the pane links nothing;
//! 2. a Claude session's process was created no later than [`CLAUDE_START_SLACK_MS`] after
//!    the session says it started — a session file left behind by a process that died, its
//!    pid since given to something inside a pane, would otherwise link that pane;
//! 3. along the walk, every parent is at least as old as its child — a parent id is just a
//!    number, and a process whose real parent died can name a pane's shell that was handed
//!    the same number later.
//!
//! **What is never linked**: a session read off another machine (`host` on the wire), a
//! session of a provider with neither a process nor a folder rule (Hermes), and — because
//! the canvas sends only its live state — anything from a history tree.
//!
//! **Metadata only.** A session is an id, a provider, a pid, the card's name, a state word,
//! and for Codex a redacted folder and a start time. No terminal byte is read here or
//! anywhere else to decide any of it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::panes::TRUNCATION_MARK;
use crate::proc::{ProcessTable, ancestors_within, descendants};

/// How far above a session the walk looks for a pane's shell. Twice the jump's
/// [`crate::proc::MAX_DEPTH`]: a program typed into a pane can sit behind `cmd /c`, a
/// `.cmd` shim, `npx` and a nested shell, which a terminal window never adds. Measured with
/// N-WP27's stand-in: a program typed into a pane's PowerShell is at depth 1, one started
/// through `cmd /c` at depth 2.
pub const LINK_DEPTH: usize = 16;

/// The most sessions the shell keeps from one list. The canvas has no limit; the shell's
/// memory does.
pub const MAX_SESSIONS: usize = 256;
/// The longest session id kept. Longer ones are dropped, not cut: a cut id is another id.
pub const MAX_ID: usize = 128;
/// The longest card name kept, in characters. The canvas's own limit is 48.
pub const MAX_NAME: usize = 120;
/// The longest folder kept. The server cuts a redacted path at 80 characters; a longer one
/// is kept as a cut one, which never links.
pub const MAX_CWD: usize = 1024;

/// How much later than its session's start a Claude process may have been created and
/// still be that session's process. Claude Code writes `startedAt` as it starts, so the
/// process is older than the stamp; the slack is for the two clocks being read a moment
/// apart, not for a different process.
pub const CLAUDE_START_SLACK_MS: u64 = 5_000;

/// How far before a Codex process's creation its card's start may lie. Codex cannot write
/// a timestamp before it exists; this is clock granularity. **Not measured** (N-WP27): no
/// real Codex was started for this package.
pub const CODEX_EARLY_MS: u64 = 5_000;

/// How far after a Codex process's creation its card's start may lie: the time Codex takes
/// to write its rollout's first line. **Not measured** (N-WP27) — chosen narrow on purpose,
/// so that a link is missed rather than drawn to the wrong pane; a Codex that opens a new
/// thread later (`/new`, or a first prompt typed minutes after starting, if Codex writes
/// the rollout only then) is not linked. The real offset is on the maintainer's checklist.
pub const CODEX_LATE_MS: u64 = 120_000;

/// FILETIME's epoch, 1601-01-01, as milliseconds before the Unix epoch.
const FILETIME_UNIX_MS: u64 = 11_644_473_600_000;

/// A process's creation time as Windows reports it (100 ns ticks since 1601) in the unit
/// the canvas's start times are in: milliseconds since 1970. `None` for a time before 1970.
#[must_use]
pub fn filetime_to_unix_ms(ticks: u64) -> Option<u64> {
    (ticks / 10_000).checked_sub(FILETIME_UNIX_MS)
}

/// Which agent a session is. Anything else is never linked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    /// Claude Code: linked by its process id.
    Claude,
    /// Codex: linked by folder and start time.
    Codex,
}

impl Provider {
    /// The wire's word, or `None` for a provider this module does not link.
    #[must_use]
    pub fn parse(word: &str) -> Option<Provider> {
        match word {
            "claude" => Some(Provider::Claude),
            "codex" => Some(Provider::Codex),
            _ => None,
        }
    }

    /// The word the panes page is told.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
        }
    }
}

/// What the card says the session is doing — the canvas's own answer
/// (`packages/ui/src/activity.ts`, `sessionActivity`), not one worked out here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    /// Waiting for the person: a permission prompt. The loudest state.
    Waiting,
    /// Working.
    Working,
    /// Alive and quiet.
    Idle,
    /// Finished.
    Done,
    /// Nobody said.
    Unknown,
}

impl Activity {
    /// The canvas's word; anything else is `Unknown`, never a guess at one of the others.
    #[must_use]
    pub fn parse(word: &str) -> Activity {
        match word {
            "waiting" => Activity::Waiting,
            "working" => Activity::Working,
            "idle" => Activity::Idle,
            "done" => Activity::Done,
            _ => Activity::Unknown,
        }
    }

    /// The word the panes page is told.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Activity::Waiting => "waiting",
            Activity::Working => "working",
            Activity::Idle => "idle",
            Activity::Done => "done",
            Activity::Unknown => "unknown",
        }
    }
}

/// One session as the canvas sent it, before anything is checked.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RawSession {
    /// The session's id.
    pub id: String,
    /// `claude`, `codex`, or anything else.
    pub provider: String,
    /// The process id the card carries; 0 or absent for Codex.
    pub pid: Option<u64>,
    /// The card's display name: the person's rename, or the folder's basename.
    pub name: String,
    /// The card's activity word.
    pub state: String,
    /// The redacted working folder, as the wire carried it.
    pub cwd: Option<String>,
    /// When the session started, in milliseconds since 1970.
    pub started_at: Option<f64>,
    /// The ssh alias of a session read off another machine.
    pub host: Option<String>,
}

/// One session the shell keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// The session's id.
    pub id: String,
    /// Which agent it is.
    pub provider: Provider,
    /// Its process id; 0 for Codex.
    pub pid: u32,
    /// The card's display name.
    pub name: String,
    /// What the card says it is doing.
    pub activity: Activity,
    /// The redacted folder, for Codex; empty for Claude.
    pub cwd: String,
    /// When it started, in milliseconds since 1970.
    pub started_at: Option<u64>,
}

/// Cut to `max` characters, on a character boundary.
fn bounded(value: &str, max: usize) -> String {
    value.trim().chars().take(max).collect()
}

/// The sessions worth keeping from what the canvas sent, bounded whatever it sent:
/// [`MAX_SESSIONS`] of them, each id at most [`MAX_ID`] characters and unique, each name at
/// most [`MAX_NAME`]. **Never kept**: a session with a `host` — another machine's, whose
/// pid and folder mean nothing here — a provider this module does not link, and a Claude
/// session without a usable pid.
#[must_use]
pub fn read_sessions(raw: impl IntoIterator<Item = RawSession>) -> Vec<Session> {
    let mut kept: Vec<Session> = Vec::new();
    for one in raw {
        if kept.len() >= MAX_SESSIONS {
            break;
        }
        if one
            .host
            .as_deref()
            .is_some_and(|host| !host.trim().is_empty())
        {
            continue;
        }
        let Some(provider) = Provider::parse(one.provider.trim()) else {
            continue;
        };
        let id = one.id.trim();
        if id.is_empty() || id.chars().count() > MAX_ID || kept.iter().any(|known| known.id == id) {
            continue;
        }
        let pid = match provider {
            Provider::Claude => match one.pid.and_then(|pid| u32::try_from(pid).ok()) {
                Some(pid) if pid > 0 => pid,
                _ => continue,
            },
            Provider::Codex => 0,
        };
        let cwd = match (provider, one.cwd.as_deref().map(str::trim)) {
            (Provider::Codex, Some(cwd)) if cwd.chars().count() > MAX_CWD => {
                TRUNCATION_MARK.to_string()
            }
            (Provider::Codex, Some(cwd)) => cwd.to_owned(),
            _ => String::new(),
        };
        let started_at = one
            .started_at
            .filter(|at| at.is_finite() && *at >= 0.0 && *at < 1e15)
            // Checked above: finite, non-negative, and far below u64's range.
            .map(|at| at as u64);
        kept.push(Session {
            id: id.to_owned(),
            provider,
            pid,
            name: bounded(&one.name, MAX_NAME),
            activity: Activity::parse(one.state.trim()),
            cwd,
            started_at,
        });
    }
    kept
}

/// One pane's shell, as the shell spawned it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneShell {
    /// The terminal's id, which the panes page knows it by.
    pub terminal: u32,
    /// The shell's process id.
    pub pid: u32,
    /// The shell's creation time, recorded at spawn, in milliseconds since 1970.
    pub created_ms: u64,
    /// The folder the terminal was opened in, when it had one.
    pub folder: Option<PathBuf>,
}

/// A session running in a pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// The session's id.
    pub session: String,
    /// The terminal it runs in.
    pub terminal: u32,
}

/// Whether a process's file name is Codex's: `codex.exe` — what the npm package's launcher
/// starts — or `codex`, and the older builds' `codex-x86_64-…` / `codex-aarch64-…` names.
/// **Not** Codex's helpers (`codex-command-runner.exe`, `codex-windows-sandbox-setup.exe`
/// and the like), and not `node.exe` running the launcher script. What it does not catch: a
/// Codex run inside WSL (the process is `wsl.exe`), a renamed copy, and Codex Desktop.
#[must_use]
pub fn is_codex_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    stem == "codex" || stem.starts_with("codex-x86_64-") || stem.starts_with("codex-aarch64-")
}

/// A folder as a list of its parts, compared without regard to separators or a trailing
/// one, and without regard to case on Windows, whose file system does not regard it either.
fn parts(path: &Path) -> Vec<String> {
    path.to_string_lossy()
        .split(['/', '\\'])
        .filter(|part| !part.is_empty() && *part != ".")
        .map(|part| {
            if cfg!(windows) {
                part.to_lowercase()
            } else {
                part.to_owned()
            }
        })
        .collect()
}

/// Whether two folders are the same folder, as far as their names say.
#[must_use]
pub fn same_folder(a: &Path, b: &Path) -> bool {
    let (a, b) = (parts(a), parts(b));
    !a.is_empty() && a == b
}

/// Whether a Codex card that started at `started` can belong to a process created at
/// `created`, both in milliseconds since 1970.
#[must_use]
pub fn codex_start_fits(started: u64, created: u64) -> bool {
    created.saturating_sub(CODEX_EARLY_MS) <= started && started <= created + CODEX_LATE_MS
}

/// Which sessions run in which panes.
///
/// `created_ms` answers a process's creation time from its pid, or `None` when the process
/// is gone or cannot be asked; `folder_of` turns a card's redacted folder into a folder on
/// this machine, or `None` when it cannot (`crate::panes::tab_folder`'s fall-back).
/// Every creation time is asked at most once per call.
#[must_use]
pub fn link(
    sessions: &[Session],
    shells: &[PaneShell],
    table: &ProcessTable,
    created_ms: &dyn Fn(u32) -> Option<u64>,
    folder_of: &dyn Fn(&str) -> Option<PathBuf>,
) -> Vec<Link> {
    let cache: RefCell<HashMap<u32, Option<u64>>> = RefCell::new(HashMap::new());
    let born = |pid: u32| -> Option<u64> {
        if let Some(known) = cache.borrow().get(&pid) {
            return *known;
        }
        let answer = created_ms(pid);
        cache.borrow_mut().insert(pid, answer);
        answer
    };

    // Rule 1: a pane whose shell is no longer the process it spawned links nothing.
    let live: HashMap<u32, &PaneShell> = shells
        .iter()
        .filter(|shell| born(shell.pid) == Some(shell.created_ms))
        .map(|shell| (shell.pid, shell))
        .collect();
    if live.is_empty() {
        return Vec::new();
    }

    let mut links = Vec::new();
    for session in sessions.iter().filter(|s| s.provider == Provider::Claude) {
        if let Some(terminal) = claude_pane(session, &live, table, &born) {
            links.push(Link {
                session: session.id.clone(),
                terminal,
            });
        }
    }
    links.extend(codex_links(sessions, &live, table, &born, folder_of));
    links
}

/// The pane a Claude session runs in: the nearest pane shell above its process.
fn claude_pane(
    session: &Session,
    live: &HashMap<u32, &PaneShell>,
    table: &ProcessTable,
    born: &dyn Fn(u32) -> Option<u64>,
) -> Option<u32> {
    let own = born(session.pid)?;
    // Rule 2: the process is the session's, not a later one wearing its number.
    if let Some(started) = session.started_at
        && own > started + CLAUDE_START_SLACK_MS
    {
        return None;
    }
    let mut child = own;
    for step in ancestors_within(table, session.pid, LINK_DEPTH)
        .iter()
        .skip(1)
    {
        let parent = born(step.row.pid)?;
        // Rule 3: a parent younger than its child is a reused number; the chain ends.
        if parent > child {
            return None;
        }
        if let Some(shell) = live.get(&step.row.pid) {
            return Some(shell.terminal);
        }
        child = parent;
    }
    None
}

/// A Codex process under a pane: the topmost one in its branch, so the helpers Codex
/// starts under itself are not counted again.
struct CodexProcess {
    born: u64,
    terminal: u32,
    folder: Option<PathBuf>,
}

fn codex_links(
    sessions: &[Session],
    live: &HashMap<u32, &PaneShell>,
    table: &ProcessTable,
    born: &dyn Fn(u32) -> Option<u64>,
    folder_of: &dyn Fn(&str) -> Option<PathBuf>,
) -> Vec<Link> {
    let cards: Vec<(&Session, PathBuf, u64)> = sessions
        .iter()
        .filter(|s| s.provider == Provider::Codex && !s.cwd.is_empty())
        .filter_map(|s| Some((s, folder_of(&s.cwd)?, s.started_at?)))
        .collect();
    if cards.is_empty() {
        return Vec::new();
    }

    let mut processes: Vec<CodexProcess> = Vec::new();
    for shell in live.values() {
        for row in descendants(table, shell.pid) {
            if !is_codex_name(&row.name) {
                continue;
            }
            // Younger than the shell, or it only names the shell's number (rule 3).
            let Some(created) = born(row.pid).filter(|created| *created >= shell.created_ms) else {
                continue;
            };
            let nested = ancestors_within(table, row.pid, LINK_DEPTH)
                .iter()
                .skip(1)
                .take_while(|step| step.row.pid != shell.pid)
                .any(|step| is_codex_name(&step.row.name));
            if nested {
                continue;
            }
            processes.push(CodexProcess {
                born: created,
                terminal: shell.terminal,
                folder: shell.folder.clone(),
            });
        }
    }

    let fits = |card: &(&Session, PathBuf, u64), process: &CodexProcess| {
        process
            .folder
            .as_deref()
            .is_some_and(|folder| same_folder(folder, &card.1))
            && codex_start_fits(card.2, process.born)
    };
    let mut links = Vec::new();
    for (index, card) in cards.iter().enumerate() {
        let mut candidates = processes
            .iter()
            .enumerate()
            .filter(|(_, process)| fits(card, process));
        let (Some((at, process)), None) = (candidates.next(), candidates.next()) else {
            continue;
        };
        let mut claimants = cards
            .iter()
            .enumerate()
            .filter(|(_, other)| fits(other, &processes[at]));
        if let (Some((only, _)), None) = (claimants.next(), claimants.next())
            && only == index
        {
            links.push(Link {
                session: card.0.id.clone(),
                terminal: process.terminal,
            });
        }
    }
    links
}

/// What a linked pane's title bar shows: one session, and how many there are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Badge {
    /// The terminal.
    pub terminal: u32,
    /// The session shown: the one waiting for the person, else the most recently started.
    pub session: String,
    /// Its card's name.
    pub name: String,
    /// Its provider.
    pub provider: Provider,
    /// What it is doing.
    pub activity: Activity,
    /// How many sessions are linked to the pane, the shown one included.
    pub count: usize,
}

/// The order sessions in one pane are named in: waiting first, then the most recently
/// started, then by id so the answer never flickers between two equals.
fn shown_first(a: &Session, b: &Session) -> std::cmp::Ordering {
    let waiting = |s: &Session| s.activity == Activity::Waiting;
    waiting(b)
        .cmp(&waiting(a))
        .then_with(|| b.started_at.cmp(&a.started_at))
        .then_with(|| a.id.cmp(&b.id))
}

fn by_terminal<'a>(links: &[Link], sessions: &'a [Session]) -> Vec<(u32, Vec<&'a Session>)> {
    let mut grouped: Vec<(u32, Vec<&Session>)> = Vec::new();
    for link in links {
        let Some(session) = sessions.iter().find(|s| s.id == link.session) else {
            continue;
        };
        match grouped
            .iter_mut()
            .find(|(terminal, _)| *terminal == link.terminal)
        {
            Some((_, list)) => list.push(session),
            None => grouped.push((link.terminal, vec![session])),
        }
    }
    for (_, list) in &mut grouped {
        list.sort_by(|a, b| shown_first(a, b));
    }
    grouped.sort_by_key(|(terminal, _)| *terminal);
    grouped
}

/// One badge per linked pane, in terminal order.
#[must_use]
pub fn badges(links: &[Link], sessions: &[Session]) -> Vec<Badge> {
    by_terminal(links, sessions)
        .into_iter()
        .filter_map(|(terminal, list)| {
            let first = list.first()?;
            Some(Badge {
                terminal,
                session: first.id.clone(),
                name: first.name.clone(),
                provider: first.provider,
                activity: first.activity,
                count: list.len(),
            })
        })
        .collect()
}

/// One agent a pane would end if it closed (N-WP28).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent {
    /// Which agent.
    pub provider: Provider,
    /// The card's name, for a session linked to the pane; `None` for an agent process found
    /// under the pane that no card on the canvas is linked to.
    pub name: Option<String>,
}

/// The agents a pane would end if it closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneAgents {
    /// The terminal.
    pub terminal: u32,
    /// Its agents: the live sessions linked to it, waiting first, then the newest, and then
    /// any agent process under it no card accounts for.
    pub agents: Vec<Agent>,
}

/// Which panes have live sessions linked to them, with their providers and names. A
/// finished session is not live.
#[must_use]
pub fn panes_with_agents(links: &[Link], sessions: &[Session]) -> Vec<PaneAgents> {
    by_terminal(links, sessions)
        .into_iter()
        .filter_map(|(terminal, list)| {
            let agents: Vec<Agent> = list
                .iter()
                .filter(|s| s.activity != Activity::Done)
                .map(|s| Agent {
                    provider: s.provider,
                    name: Some(s.name.clone()),
                })
                .collect();
            (!agents.is_empty()).then_some(PaneAgents { terminal, agents })
        })
        .collect()
}

/// Whether a process's file name is Claude Code's own executable: `claude.exe`, or `claude`
/// off Windows. An npm install runs `node.exe` under a `claude.cmd` shim, which no name tells
/// from any other Node program — that one is found only through its card.
#[must_use]
pub fn is_claude_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower) == "claude"
}

fn agent_named(name: &str) -> Option<Provider> {
    if is_claude_name(name) {
        Some(Provider::Claude)
    } else if is_codex_name(name) {
        Some(Provider::Codex)
    } else {
        None
    }
}

/// What closing `terminals` would end — the confirmation N-WP28 asks before it ends
/// anything, **decided here from the process tree and never by a page**.
///
/// Two sources, so neither has to be complete:
///
/// 1. **the links** ([`panes_with_agents`]): a live session linked to the pane, named by its
///    provider and its card's name;
/// 2. **the process tree**: a process named like Claude Code's or Codex's executable under
///    the pane's shell — the topmost of its kind in its branch, younger than the shell, the
///    shell still the one spawned — that the links do not already account for. It catches
///    an agent the canvas has no card for: one started a moment ago, or while the canvas
///    was not loaded. It is named by its provider alone.
///
/// A pane with neither ends nothing, and is not in the answer. `terminals` is the panes
/// asked about, in any order; the answer is in that order.
#[must_use]
pub fn would_end(
    terminals: &[u32],
    links: &[Link],
    sessions: &[Session],
    shells: &[PaneShell],
    table: &ProcessTable,
    created_ms: &dyn Fn(u32) -> Option<u64>,
) -> Vec<PaneAgents> {
    let linked = panes_with_agents(links, sessions);
    let mut answer = Vec::new();
    for &terminal in terminals {
        let mut agents: Vec<Agent> = linked
            .iter()
            .find(|pane| pane.terminal == terminal)
            .map(|pane| pane.agents.clone())
            .unwrap_or_default();
        if let Some(shell) = shells.iter().find(|shell| shell.terminal == terminal)
            && created_ms(shell.pid) == Some(shell.created_ms)
        {
            for provider in [Provider::Claude, Provider::Codex] {
                let running = descendants(table, shell.pid)
                    .into_iter()
                    .filter(|row| agent_named(&row.name) == Some(provider))
                    .filter(|row| {
                        created_ms(row.pid).is_some_and(|created| created >= shell.created_ms)
                    })
                    .filter(|row| {
                        // The topmost of its kind: Claude Code and Codex start helpers of
                        // their own name under themselves.
                        !ancestors_within(table, row.pid, LINK_DEPTH)
                            .iter()
                            .skip(1)
                            .take_while(|step| step.row.pid != shell.pid)
                            .any(|step| agent_named(&step.row.name) == Some(provider))
                    })
                    .count();
                let named = agents.iter().filter(|a| a.provider == provider).count();
                for _ in named..running {
                    agents.push(Agent {
                        provider,
                        name: None,
                    });
                }
            }
        }
        if !agents.is_empty() {
            answer.push(PaneAgents { terminal, agents });
        }
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::ProcessRow;

    /// One machine: the desktop shell, two pane shells, a Windows Terminal beside them.
    ///
    /// ```text
    ///   100 nazar-desktop.exe (t=1000)
    ///     200 pwsh.exe   pane 1 (t=2000)
    ///       210 claude.exe          (t=3000)   typed by hand
    ///       220 cmd.exe             (t=3100)
    ///         221 node.exe          (t=3200)   a claude.cmd shim
    ///       230 pwsh.exe            (t=3300)   a shell inside the pane
    ///     300 pwsh.exe   pane 2 (t=2500)
    ///       310 claude.exe          (t=4000)
    ///   900 WindowsTerminal.exe (t=500)
    ///     910 pwsh.exe              (t=600)
    ///       920 claude.exe          (t=700)    not in any pane
    /// ```
    fn machine() -> (ProcessTable, HashMap<u32, u64>) {
        let rows = [
            (100, 50, "nazar-desktop.exe", 1000),
            (200, 100, "pwsh.exe", 2000),
            (210, 200, "claude.exe", 3000),
            (220, 200, "cmd.exe", 3100),
            (221, 220, "node.exe", 3200),
            (230, 200, "pwsh.exe", 3300),
            (300, 100, "pwsh.exe", 2500),
            (310, 300, "claude.exe", 4000),
            (900, 60, "WindowsTerminal.exe", 500),
            (910, 900, "pwsh.exe", 600),
            (920, 910, "claude.exe", 700),
        ];
        let table = ProcessTable::from_rows(
            rows.iter()
                .map(|(pid, parent, name, _)| ProcessRow::new(*pid, *parent, *name)),
        );
        let times = rows.iter().map(|(pid, _, _, t)| (*pid, *t)).collect();
        (table, times)
    }

    fn shells() -> Vec<PaneShell> {
        vec![
            PaneShell {
                terminal: 1,
                pid: 200,
                created_ms: 2000,
                folder: Some(PathBuf::from("/home/u/proj")),
            },
            PaneShell {
                terminal: 2,
                pid: 300,
                created_ms: 2500,
                folder: Some(PathBuf::from("/home/u/other")),
            },
        ]
    }

    fn claude(id: &str, pid: u32, started_at: Option<u64>) -> Session {
        Session {
            id: id.to_owned(),
            provider: Provider::Claude,
            pid,
            name: format!("name-{id}"),
            activity: Activity::Idle,
            cwd: String::new(),
            started_at,
        }
    }

    fn codex(id: &str, cwd: &str, started_at: u64) -> Session {
        Session {
            id: id.to_owned(),
            provider: Provider::Codex,
            pid: 0,
            name: format!("name-{id}"),
            activity: Activity::Working,
            cwd: cwd.to_owned(),
            started_at: Some(started_at),
        }
    }

    fn run(sessions: &[Session], table: &ProcessTable, times: &HashMap<u32, u64>) -> Vec<Link> {
        run_with(sessions, &shells(), table, times)
    }

    fn run_with(
        sessions: &[Session],
        shells: &[PaneShell],
        table: &ProcessTable,
        times: &HashMap<u32, u64>,
    ) -> Vec<Link> {
        // `~` stands for /home/u, as the server's redaction writes it.
        let folder = |cwd: &str| -> Option<PathBuf> {
            if cwd.ends_with(TRUNCATION_MARK) {
                return None;
            }
            cwd.strip_prefix('~')
                .map(|rest| PathBuf::from(format!("/home/u{rest}")))
                .or_else(|| Some(PathBuf::from(cwd)))
        };
        link(
            sessions,
            shells,
            table,
            &|pid| times.get(&pid).copied(),
            &folder,
        )
    }

    fn pairs(links: &[Link]) -> Vec<(String, u32)> {
        let mut out: Vec<(String, u32)> = links
            .iter()
            .map(|link| (link.session.clone(), link.terminal))
            .collect();
        out.sort();
        out
    }

    #[test]
    fn a_claude_typed_by_hand_into_a_pane_is_linked_to_that_pane() {
        let (table, times) = machine();
        let links = run(&[claude("a", 210, Some(3000))], &table, &times);
        assert_eq!(pairs(&links), [("a".to_owned(), 1)]);
    }

    #[test]
    fn a_session_behind_a_shim_or_a_nested_shell_still_reaches_its_pane() {
        let (table, times) = machine();
        let links = run(
            &[claude("shim", 221, None), claude("other", 310, None)],
            &table,
            &times,
        );
        assert_eq!(
            pairs(&links),
            [("other".to_owned(), 2), ("shim".to_owned(), 1)],
            "each session links its own pane and not the other one"
        );
    }

    #[test]
    fn the_nearest_shell_wins_when_a_pane_is_opened_inside_another_s_tree() {
        let (mut table, mut times) = machine();
        // A second pane whose shell is (oddly) a descendant of the first pane's.
        table = ProcessTable::from_rows(
            table
                .pids()
                .filter_map(|pid| table.get(pid).cloned())
                .chain([ProcessRow::new(240, 230, "claude.exe")]),
        );
        times.insert(240, 3400);
        let mut panes = shells();
        panes.push(PaneShell {
            terminal: 3,
            pid: 230,
            created_ms: 3300,
            folder: None,
        });
        let links = run_with(&[claude("deep", 240, None)], &panes, &table, &times);
        assert_eq!(pairs(&links), [("deep".to_owned(), 3)]);
    }

    #[test]
    fn a_session_outside_every_pane_is_not_linked() {
        let (table, times) = machine();
        assert!(run(&[claude("outside", 920, Some(700))], &table, &times).is_empty());
    }

    #[test]
    fn a_session_whose_process_is_gone_is_not_linked() {
        let (table, times) = machine();
        assert!(run(&[claude("gone", 4242, None)], &table, &times).is_empty());
    }

    #[test]
    fn a_pane_whose_shell_is_another_process_now_links_nothing() {
        let (table, mut times) = machine();
        // The shell exited and its pid went to a process created later.
        times.insert(200, 9000);
        assert!(run(&[claude("a", 210, None)], &table, &times).is_empty());
    }

    #[test]
    fn a_session_file_left_behind_does_not_claim_a_process_younger_than_it() {
        let (table, mut times) = machine();
        times.insert(210, 100_000);
        // The session says it started at t=3000; process 210 was created at 100000, so it
        // is not that session's process — the pid was reused.
        assert!(run(&[claude("stale", 210, Some(3000))], &table, &times).is_empty());
        assert_eq!(
            pairs(&run(
                &[claude("fresh", 210, Some(100_000 - CLAUDE_START_SLACK_MS))],
                &table,
                &times
            )),
            [("fresh".to_owned(), 1)],
            "within the slack"
        );
    }

    #[test]
    fn a_parent_younger_than_its_child_ends_the_walk() {
        // 500 was started at t=100 by a process that died; pane 1's shell was later given
        // the dead parent's number.
        let table = ProcessTable::from_rows([
            ProcessRow::new(100, 50, "nazar-desktop.exe"),
            ProcessRow::new(200, 100, "pwsh.exe"),
            ProcessRow::new(500, 200, "claude.exe"),
        ]);
        let times = HashMap::from([(100, 10), (200, 2000), (500, 100)]);
        assert!(run(&[claude("orphan", 500, None)], &table, &times).is_empty());
    }

    #[test]
    fn a_remote_or_unknown_provider_session_is_never_kept_so_never_linked() {
        let raw = |id: &str, provider: &str, host: Option<&str>| RawSession {
            id: id.to_owned(),
            provider: provider.to_owned(),
            pid: Some(210),
            name: "n".to_owned(),
            state: "idle".to_owned(),
            cwd: None,
            started_at: None,
            host: host.map(str::to_owned),
        };
        let kept = read_sessions([
            raw("remote", "claude", Some("laptop")),
            raw("hermes", "hermes", None),
            raw("local", "claude", None),
            raw("local", "claude", None),
            raw("blank-host", "claude", Some("  ")),
        ]);
        let ids: Vec<&str> = kept.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            ids,
            ["local", "blank-host"],
            "remote and Hermes dropped, ids unique"
        );
        let (table, times) = machine();
        assert_eq!(
            pairs(&run(&kept[..1], &table, &times)),
            [("local".to_owned(), 1)]
        );
    }

    #[test]
    fn a_history_tree_never_reaches_the_link_because_the_canvas_sends_only_live_sessions() {
        // The canvas's projection (`packages/ui/src/pane-link.ts`) returns nothing while a
        // frozen tree is on screen and reads only the live state. What arrives here for a
        // history session is therefore nothing; an empty list links nothing.
        let (table, times) = machine();
        assert!(run(&read_sessions([]), &table, &times).is_empty());
    }

    #[test]
    fn what_the_canvas_sends_is_bounded_whatever_it_sends() {
        let many = (0..(MAX_SESSIONS + 40)).map(|n| RawSession {
            id: format!("s{n}"),
            provider: "codex".to_owned(),
            pid: None,
            name: "x".repeat(500),
            state: "busy-ish".to_owned(),
            cwd: Some("y".repeat(MAX_CWD + 5)),
            started_at: Some(f64::NAN),
            host: None,
        });
        let kept = read_sessions(many);
        assert_eq!(kept.len(), MAX_SESSIONS);
        assert!(kept.iter().all(|s| s.name.chars().count() == MAX_NAME));
        assert!(kept.iter().all(|s| s.cwd == TRUNCATION_MARK.to_string()));
        assert!(kept.iter().all(|s| s.started_at.is_none()));
        assert!(kept.iter().all(|s| s.activity == Activity::Unknown));
        let long = read_sessions([RawSession {
            id: "i".repeat(MAX_ID + 1),
            provider: "claude".to_owned(),
            pid: Some(1),
            ..RawSession::default()
        }]);
        assert!(long.is_empty(), "a long id is dropped, not cut");
        let bad_pid = read_sessions([RawSession {
            id: "c".to_owned(),
            provider: "claude".to_owned(),
            pid: Some(u64::from(u32::MAX) + 1),
            ..RawSession::default()
        }]);
        assert!(bad_pid.is_empty());
    }

    /* ---- Codex ------------------------------------------------------ */

    /// Pane 1 opened in /home/u/proj, with `codex.exe` (via node's launcher) started at
    /// t=10000, and its helpers below it.
    fn codex_machine() -> (ProcessTable, HashMap<u32, u64>) {
        let rows = [
            (100, 50, "nazar-desktop.exe", 1000),
            (200, 100, "pwsh.exe", 2000),
            (250, 200, "node.exe", 9990),
            (251, 250, "codex.exe", 10_000),
            (252, 251, "codex-command-runner.exe", 30_000),
            (253, 251, "codex.exe", 31_000),
            (300, 100, "pwsh.exe", 2500),
        ];
        let table = ProcessTable::from_rows(
            rows.iter()
                .map(|(pid, parent, name, _)| ProcessRow::new(*pid, *parent, *name)),
        );
        (
            table,
            rows.iter().map(|(pid, _, _, t)| (*pid, *t)).collect(),
        )
    }

    #[test]
    fn a_codex_in_a_pane_is_linked_by_folder_and_start_time_when_exactly_one_matches() {
        let (table, times) = codex_machine();
        let links = run(&[codex("x", "~/proj", 11_000)], &table, &times);
        assert_eq!(pairs(&links), [("x".to_owned(), 1)]);
    }

    #[test]
    fn two_matching_cards_link_neither() {
        let (table, times) = codex_machine();
        let links = run(
            &[codex("x", "~/proj", 11_000), codex("y", "~/proj", 12_000)],
            &table,
            &times,
        );
        assert!(links.is_empty(), "{links:?}");
    }

    #[test]
    fn a_wrong_folder_or_a_start_outside_the_window_links_nothing() {
        let (table, times) = codex_machine();
        assert!(run(&[codex("x", "~/other", 11_000)], &table, &times).is_empty());
        assert!(
            run(
                &[codex("late", "~/proj", 10_000 + CODEX_LATE_MS + 1)],
                &table,
                &times
            )
            .is_empty()
        );
        assert!(
            run(
                &[codex("early", "~/proj", 10_000 - CODEX_EARLY_MS - 1)],
                &table,
                &times
            )
            .is_empty()
        );
        assert_eq!(
            pairs(&run(
                &[codex("edge", "~/proj", 10_000 + CODEX_LATE_MS)],
                &table,
                &times
            )),
            [("edge".to_owned(), 1)]
        );
        assert!(
            run(&[codex("cut", "~/pro…", 11_000)], &table, &times).is_empty(),
            "a cut folder is no folder"
        );
    }

    #[test]
    fn two_codex_processes_in_one_pane_each_take_their_own_card() {
        let (mut table, mut times) = codex_machine();
        table = ProcessTable::from_rows(
            table
                .pids()
                .filter_map(|pid| table.get(pid).cloned())
                .chain([ProcessRow::new(260, 200, "codex.exe")]),
        );
        times.insert(260, 600_000);
        let links = run(
            &[
                codex("first", "~/proj", 10_500),
                codex("second", "~/proj", 600_500),
            ],
            &table,
            &times,
        );
        assert_eq!(
            pairs(&links),
            [("first".to_owned(), 1), ("second".to_owned(), 1)]
        );
    }

    #[test]
    fn a_codex_card_matching_processes_in_two_panes_links_neither() {
        let (mut table, mut times) = codex_machine();
        table = ProcessTable::from_rows(
            table
                .pids()
                .filter_map(|pid| table.get(pid).cloned())
                .chain([ProcessRow::new(310, 300, "codex.exe")]),
        );
        times.insert(310, 10_200);
        let mut panes = shells();
        panes[1].folder = Some(PathBuf::from("/home/u/proj"));
        let links = run_with(&[codex("x", "~/proj", 11_000)], &panes, &table, &times);
        assert!(links.is_empty(), "{links:?}");
    }

    #[test]
    fn the_name_rule_takes_codex_and_not_its_helpers_or_node() {
        for yes in [
            "codex.exe",
            "CODEX.EXE",
            "codex",
            "codex-x86_64-pc-windows-msvc.exe",
            "codex-aarch64-apple-darwin",
        ] {
            assert!(is_codex_name(yes), "{yes}");
        }
        for no in [
            "node.exe",
            "codex-command-runner.exe",
            "codex-windows-sandbox-setup.exe",
            "codex-code-mode-host.exe",
            "mycodex.exe",
            "codex.exe.bak",
            "",
        ] {
            assert!(!is_codex_name(no), "{no}");
        }
    }

    #[test]
    fn folders_compare_by_their_parts() {
        assert!(same_folder(
            Path::new("/home/u/proj/"),
            Path::new("/home/u/proj")
        ));
        assert!(same_folder(
            Path::new(r"C:\Users\u\proj"),
            Path::new("C:/Users/u/proj")
        ));
        assert!(!same_folder(
            Path::new("/home/u/proj"),
            Path::new("/home/u/proj2")
        ));
        assert!(!same_folder(Path::new(""), Path::new("")));
        if cfg!(windows) {
            assert!(same_folder(
                Path::new(r"C:\Users\U\Proj"),
                Path::new(r"c:\users\u\proj")
            ));
        }
    }

    #[test]
    fn a_filetime_becomes_unix_milliseconds() {
        // 2026-01-01T00:00:00Z is 1767225600000 ms after 1970.
        let ticks = (1_767_225_600_000 + FILETIME_UNIX_MS) * 10_000;
        assert_eq!(filetime_to_unix_ms(ticks), Some(1_767_225_600_000));
        assert_eq!(filetime_to_unix_ms(0), None);
    }

    /* ---- what a pane shows, and what N-WP28 will ask ---------------- */

    fn with(id: &str, activity: Activity, started_at: Option<u64>) -> Session {
        Session {
            activity,
            ..claude(id, 1, started_at)
        }
    }

    #[test]
    fn a_pane_shows_the_waiting_session_first_else_the_newest_and_counts_them() {
        let sessions = [
            with("old", Activity::Working, Some(10)),
            with("new", Activity::Idle, Some(20)),
            with("asks", Activity::Waiting, Some(5)),
            with("alone", Activity::Done, None),
        ];
        let links = [
            Link {
                session: "old".into(),
                terminal: 7,
            },
            Link {
                session: "new".into(),
                terminal: 7,
            },
            Link {
                session: "alone".into(),
                terminal: 3,
            },
        ];
        let shown = badges(&links, &sessions);
        assert_eq!(shown.len(), 2);
        assert_eq!(
            (shown[0].terminal, shown[0].session.as_str(), shown[0].count),
            (3, "alone", 1)
        );
        assert_eq!(
            (shown[1].terminal, shown[1].session.as_str(), shown[1].count),
            (7, "new", 2),
            "the most recently started"
        );
        let mut waiting = links.to_vec();
        waiting.push(Link {
            session: "asks".into(),
            terminal: 7,
        });
        let shown = badges(&waiting, &sessions);
        assert_eq!(
            (shown[1].session.as_str(), shown[1].activity, shown[1].count),
            ("asks", Activity::Waiting, 3),
            "waiting beats newest"
        );
        assert_eq!(shown[1].name, "name-asks");
    }

    #[test]
    fn closing_a_pane_can_name_the_live_agents_linked_to_it() {
        let sessions = [
            with("a", Activity::Working, Some(10)),
            with("b", Activity::Waiting, Some(5)),
            with("c", Activity::Done, Some(30)),
        ];
        let links = [
            Link {
                session: "a".into(),
                terminal: 2,
            },
            Link {
                session: "b".into(),
                terminal: 2,
            },
            Link {
                session: "c".into(),
                terminal: 4,
            },
            Link {
                session: "gone".into(),
                terminal: 5,
            },
        ];
        let named = |name: &str| Agent {
            provider: Provider::Claude,
            name: Some(name.to_owned()),
        };
        assert_eq!(
            panes_with_agents(&links, &sessions),
            [PaneAgents {
                terminal: 2,
                agents: vec![named("name-b"), named("name-a")],
            }],
            "a finished session and a session nobody knows name nothing"
        );
    }

    /* ---- N-WP28: what closing a pane or quitting would end ----------- */

    /// Two panes: one with a linked Claude, one with a `claude.exe` and a `codex.exe` nobody
    /// has a card for — Codex with a helper of its own name under it — and a plain pane.
    ///
    /// ```text
    ///   200 pwsh.exe   pane 1 (t=2000)
    ///     210 node.exe            (t=3000)   linked session "s1" (an npm Claude)
    ///   300 pwsh.exe   pane 2 (t=2500)
    ///     310 claude.exe          (t=4000)   no card
    ///     320 codex.exe           (t=4100)   no card
    ///       321 codex.exe         (t=4200)   its helper
    ///   400 pwsh.exe   pane 3 (t=2600)
    ///     410 ping.exe            (t=4300)
    ///   500 pwsh.exe   pane 4 (t=2700)
    ///     510 claude.exe          (t=100)    older than the shell: a reused parent id
    /// ```
    fn ending_machine() -> (ProcessTable, HashMap<u32, u64>, Vec<PaneShell>) {
        let rows = [
            (200, 1, "pwsh.exe", 2000),
            (210, 200, "node.exe", 3000),
            (300, 1, "pwsh.exe", 2500),
            (310, 300, "claude.exe", 4000),
            (320, 300, "codex.exe", 4100),
            (321, 320, "codex.exe", 4200),
            (400, 1, "pwsh.exe", 2600),
            (410, 400, "PING.EXE", 4300),
            (500, 1, "pwsh.exe", 2700),
            (510, 500, "claude.exe", 100),
        ];
        let table = ProcessTable::from_rows(
            rows.iter()
                .map(|(p, pp, n, _)| ProcessRow::new(*p, *pp, *n)),
        );
        let born = rows.iter().map(|(p, _, _, t)| (*p, *t)).collect();
        let shells = [
            (1, 200, 2000),
            (2, 300, 2500),
            (3, 400, 2600),
            (4, 500, 2700),
        ]
        .iter()
        .map(|(terminal, pid, created_ms)| PaneShell {
            terminal: *terminal,
            pid: *pid,
            created_ms: *created_ms,
            folder: None,
        })
        .collect();
        (table, born, shells)
    }

    #[test]
    fn closing_names_a_linked_card_and_an_agent_process_no_card_accounts_for() {
        let (table, born, shells) = ending_machine();
        let created = |pid: u32| born.get(&pid).copied();
        let sessions = [Session {
            name: "my card".into(),
            ..claude("s1", 210, Some(3000))
        }];
        let links = [Link {
            session: "s1".into(),
            terminal: 1,
        }];
        let ends = would_end(
            &[3, 2, 1, 4, 9],
            &links,
            &sessions,
            &shells,
            &table,
            &created,
        );
        assert_eq!(
            ends,
            [
                PaneAgents {
                    terminal: 2,
                    agents: vec![
                        Agent {
                            provider: Provider::Claude,
                            name: None
                        },
                        Agent {
                            provider: Provider::Codex,
                            name: None
                        },
                    ],
                },
                PaneAgents {
                    terminal: 1,
                    agents: vec![Agent {
                        provider: Provider::Claude,
                        name: Some("my card".into())
                    }],
                },
            ],
            "a plain pane, a reused parent id and a pane nobody has end nothing; Codex's helper is not a second Codex"
        );
    }

    #[test]
    fn a_linked_card_is_not_counted_twice_by_its_own_process() {
        let (table, born, shells) = ending_machine();
        let created = |pid: u32| born.get(&pid).copied();
        let sessions = [Session {
            name: "native".into(),
            ..claude("s2", 310, Some(4000))
        }];
        let links = [Link {
            session: "s2".into(),
            terminal: 2,
        }];
        let ends = would_end(&[2], &links, &sessions, &shells, &table, &created);
        assert_eq!(ends.len(), 1);
        assert_eq!(
            ends[0].agents,
            [
                Agent {
                    provider: Provider::Claude,
                    name: Some("native".into())
                },
                Agent {
                    provider: Provider::Codex,
                    name: None
                },
            ]
        );
    }

    #[test]
    fn a_pane_whose_shell_is_not_the_one_spawned_ends_only_what_is_linked() {
        let (table, born, mut shells) = ending_machine();
        let created = |pid: u32| born.get(&pid).copied();
        shells[1].created_ms = 1; // pane 2's pid now belongs to another process
        assert!(would_end(&[2], &[], &[], &shells, &table, &created).is_empty());
    }

    #[test]
    fn the_agent_names_are_the_executables_and_not_their_helpers() {
        for yes in ["claude.exe", "CLAUDE.EXE", "claude"] {
            assert!(is_claude_name(yes), "{yes}");
        }
        for no in ["claude-code.exe", "node.exe", "claudes.exe", "codex.exe"] {
            assert!(!is_claude_name(no), "{no}");
        }
    }

    #[test]
    fn the_words_read_back() {
        for activity in [
            Activity::Waiting,
            Activity::Working,
            Activity::Idle,
            Activity::Done,
            Activity::Unknown,
        ] {
            assert_eq!(Activity::parse(activity.as_str()), activity);
        }
        assert_eq!(Activity::parse("busy"), Activity::Unknown);
        for provider in [Provider::Claude, Provider::Codex] {
            assert_eq!(Provider::parse(provider.as_str()), Some(provider));
        }
        assert_eq!(Provider::parse("hermes"), None);
    }
}
