//! The decisions the desktop shell has to make, with no platform API in sight.
//!
//! Five questions, and none of them needs a window handle, a process handle or a running
//! Tauri application to answer:
//!
//! 1. **Is the Node on this machine new enough?** [`node`] parses what `node --version`
//!    printed and compares it with what the packaged server needs.
//! 2. **Which ancestor of a Claude Code process hosts its terminal?** [`proc`] walks a
//!    parent chain over a snapshot somebody else took, with a cycle guard and a depth
//!    bound, so a lying or recycled pid cannot spin.
//! 3. **Which of that process's windows should be raised?** [`rank`] scores the candidates
//!    by how the terminal emulators on Windows actually behave.
//! 4. **Which tab of that window is the session actually in?** [`tabs`] matches what the
//!    terminal is displaying against what Claude Code knows the session is called. It is
//!    also what disambiguates *windows*, because every Windows Terminal window on a
//!    machine belongs to one process and the walk in [`proc`] therefore cannot tell them
//!    apart.
//!
//! 5. **How does a terminal in the panes module start?** [`panes`] holds what N-WP24's
//!    terminals decide before anything is spawned: the id, the folder, the shell by full
//!    path, the pacing of their output, and where each webview may navigate. Since N-WP26
//!    also the folder a canvas tab's redacted root stands for, and how a switch puts an
//!    agent in front of the shell.
//! 6. **How is the window shared?** [`views`] holds N-WP26's view, agent and focus rules.
//! 7. **Which pane does a session run in?** [`link`] holds N-WP27's answer: the process
//!    tree for Claude, folder and start time for Codex, and what a linked pane shows — and
//!    since N-WP28, which agents closing a pane or quitting would end.
//! 8. **What is remembered, and how a quit asks first?** [`arrangement`] holds N-WP28's
//!    stored grid — the tree, its ratios and each terminal's folder, read as untrusted
//!    input — and [`quit`] the rule for a quit that has something to end.
//!
//! Keeping them here rather than in `apps/desktop` is not tidiness. It is what lets the
//! whole of the jump ladder's reasoning be tested with fake data — a hand-written process
//! table, a hand-written window list — on Windows, Ubuntu and macOS, on a runner with no
//! WebView2, no GTK and no display. `apps/desktop` is then the thin layer that fills those
//! structures in from `CreateToolhelp32Snapshot` and `EnumWindows` and does the one thing
//! that genuinely needs the operating system: raising the window.

#![forbid(unsafe_code)]

pub mod arrangement;
pub mod link;
pub mod node;
pub mod panes;
pub mod proc;
pub mod quit;
pub mod rank;
pub mod tabs;
pub mod views;
