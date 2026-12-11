//! What ends, and asking first (N-WP28).
//!
//! ```text
//!   panes ── pane_close {id | ids, confirmed?} ──▶ would anything end? ── no ──▶ closed
//!                                                         │ yes, and not confirmed
//!                                                         ▼
//!                                       {closed: false, ask: the question} ──▶ the page asks
//!   tray Quit ──▶ request_quit ──▶ would anything end? ── no ──▶ quit
//!                                         │ yes
//!                                         ▼
//!        the window and the grid forward ──▶ pane_context {ask} ──▶ the page asks
//!        pane_answer {serial, "shown" | "end" | "keep"} ──▶ quit, or nothing ends
//! ```
//!
//! **Who decides.** Whether closing a pane, a tab's worth of panes, or quitting would end an
//! agent is decided here, from the process tree and the sessions the canvas sent
//! (`nazar_shell::link::would_end`), and never by the page. The page only draws the question
//! and says what the person answered. A pane with no agent closes as it always did, with no
//! question.
//!
//! **What the question names.** Every agent that would end: its provider and its card's
//! name, or for an agent process no card is linked to, its provider alone. The sentences come
//! from the canvas's locale files, in the machine's language like the tray's (`i18n.rs`).
//!
//! **What a quit does when the page cannot ask** is `nazar_shell::quit`'s rule: a question
//! not drawn within five seconds is called off and nothing ends; a second Quit within a
//! minute of that quits. The window's close button still hides to the tray and asks nothing,
//! and an operating system's shutdown or logoff never comes through here.

use std::sync::Mutex;
use std::time::Instant;

use nazar_shell::link::{PaneAgents, Provider};
use nazar_shell::quit::{QuitGate, SHOW_WITHIN, Step};
use serde::Serialize;
use tauri::{AppHandle, Manager, Webview};

use crate::i18n::shell_catalog;
use crate::panes::Terminals;

/// A question for the panes page. Every sentence in it is already in the person's language.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    /// For a quit, the serial `pane_answer` names; 0 for a close, which is answered by
    /// closing again.
    pub serial: u64,
    /// `close` or `quit`.
    pub kind: &'static str,
    /// What is about to happen.
    pub title: String,
    /// One line per agent that would end.
    pub agents: Vec<String>,
    /// The button that ends them.
    pub end: String,
    /// The button that ends nothing, which has the keyboard first.
    pub keep: String,
}

/// The one quit question there can be, and the rule for it.
#[derive(Default)]
pub struct Ending {
    gate: Mutex<QuitGate>,
    question: Mutex<Option<Question>>,
}

fn provider(provider: Provider) -> &'static str {
    match provider {
        Provider::Claude => "Claude Code",
        Provider::Codex => "Codex",
    }
}

/// One line per agent, in the order `would_end` found them.
fn lines(ends: &[PaneAgents]) -> Vec<String> {
    let strings = shell_catalog();
    ends.iter()
        .flat_map(|pane| pane.agents.iter())
        .map(|agent| match agent.name.as_deref() {
            Some(name) if !name.trim().is_empty() => strings.format(
                "panes.ask.agent",
                &[("agent", provider(agent.provider)), ("name", name)],
            ),
            Some(_) => provider(agent.provider).to_owned(),
            None => strings.format(
                "panes.ask.agentNoCard",
                &[("agent", provider(agent.provider))],
            ),
        })
        .collect()
}

/// The question closing `panes` panes asks, naming what would end.
#[must_use]
pub fn close_question(ends: &[PaneAgents], panes: usize) -> Question {
    let strings = shell_catalog();
    Question {
        serial: 0,
        kind: "close",
        title: if panes > 1 {
            strings.text("panes.ask.closeMany")
        } else {
            strings.text("panes.ask.closeOne")
        },
        agents: lines(ends),
        end: strings.text("panes.ask.closeEnd"),
        keep: strings.text("panes.ask.keep"),
    }
}

fn quit_question(ends: &[PaneAgents], serial: u64) -> Question {
    let strings = shell_catalog();
    Question {
        serial,
        kind: "quit",
        title: strings.text("panes.ask.quit"),
        agents: lines(ends),
        end: strings.text("panes.ask.quitEnd"),
        keep: strings.text("panes.ask.keep"),
    }
}

/// The quit question out, for `pane_context`.
#[must_use]
pub fn for_page(app: &AppHandle) -> Option<Question> {
    app.try_state::<Ending>()
        .and_then(|ending| ending.question.lock().ok().and_then(|q| q.clone()))
}

/// Whether a quit is being asked: nothing is brought back while one is.
#[must_use]
pub fn asking_to_quit(app: &AppHandle) -> bool {
    for_page(app).is_some()
}

fn set_question(app: &AppHandle, question: Option<Question>) {
    if let Some(ending) = app.try_state::<Ending>()
        && let Ok(mut slot) = ending.question.lock()
    {
        *slot = question;
    }
    crate::switches::notify(app);
}

/// The window, the grid and the keyboard forward, for a question about to be asked.
fn bring_forward(app: &AppHandle) {
    crate::show_main_window(app);
    let _ = crate::switches::show_grid(app);
    crate::switches::notify(app);
    crate::webviews::focus_panes(app);
}

/// Quit, as the tray's Quit asks it — and any other way the person asks the application to
/// end. Off the window's thread: deciding takes a process snapshot.
pub fn request_quit(app: &AppHandle) {
    let handle = app.clone();
    let spawned = std::thread::Builder::new()
        .name("nazar-quit".into())
        .spawn(move || {
            let ids = handle
                .try_state::<Terminals>()
                .map(|terminals| terminals.ids())
                .unwrap_or_default();
            let ends = if ids.is_empty() || !crate::switches::module_on(&handle) {
                Vec::new()
            } else {
                crate::links::ending(&handle, &ids)
            };
            let step = match handle.try_state::<Ending>() {
                Some(ending) => match ending.gate.lock() {
                    Ok(mut gate) => gate.request(Instant::now(), !ends.is_empty()),
                    Err(_) => Step::Now,
                },
                None => Step::Now,
            };
            match step {
                Step::Now => crate::shut_down(&handle),
                Step::Asking(_) => bring_forward(&handle),
                Step::Ask(serial) => {
                    if cfg!(debug_assertions) {
                        eprintln!(
                            "nazar-desktop: quitting would end {} agent(s); asking",
                            ends.iter().map(|pane| pane.agents.len()).sum::<usize>()
                        );
                    }
                    set_question(&handle, Some(quit_question(&ends, serial)));
                    bring_forward(&handle);
                    std::thread::sleep(SHOW_WITHIN);
                    let called_off = handle
                        .try_state::<Ending>()
                        .and_then(|ending| ending.gate.lock().ok().map(|mut gate| gate.expire(Instant::now())))
                        .unwrap_or(false);
                    if called_off {
                        set_question(&handle, None);
                        eprintln!(
                            "nazar-desktop: the panes page did not show the quit question; nothing was ended, and a second Quit within a minute quits"
                        );
                    }
                }
            }
        });
    if spawned.is_err() {
        // No thread to decide on: the safe answer is the one that ends nothing.
        eprintln!("nazar-desktop: the quit could not be decided; nothing was ended");
    }
}

/// N-WP28: the page's answer to the quit question — `shown` once it is on screen, then `end`
/// or `keep`. An answer to a question that is no longer out does nothing.
#[tauri::command]
pub fn pane_answer(
    app: AppHandle,
    webview: Webview,
    serial: u64,
    answer: String,
) -> Result<bool, String> {
    crate::panes::from_panes(&webview)?;
    let ending = app.state::<Ending>();
    let mut gate = ending
        .gate
        .lock()
        .map_err(|_| "the question is locked".to_owned())?;
    match answer.as_str() {
        "shown" => Ok(gate.shown(serial)),
        "end" | "keep" => {
            let decided = gate.answer(serial, answer == "end");
            drop(gate);
            match decided {
                Some(true) => {
                    if cfg!(debug_assertions) {
                        eprintln!("nazar-desktop: the quit was confirmed");
                    }
                    let handle = app.clone();
                    // Answered first, so the page hears back; then the server and the process.
                    std::thread::spawn(move || crate::shut_down(&handle));
                    Ok(true)
                }
                Some(false) => {
                    if cfg!(debug_assertions) {
                        eprintln!("nazar-desktop: the quit was cancelled; nothing ended");
                    }
                    set_question(&app, None);
                    Ok(true)
                }
                None => Ok(false),
            }
        }
        _ => Err(format!("no answer {answer:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nazar_shell::link::Agent;

    #[test]
    fn the_question_names_each_agent_by_provider_and_card() {
        let ends = [
            PaneAgents {
                terminal: 1,
                agents: vec![Agent {
                    provider: Provider::Claude,
                    name: Some("my card".into()),
                }],
            },
            PaneAgents {
                terminal: 2,
                agents: vec![Agent {
                    provider: Provider::Codex,
                    name: None,
                }],
            },
        ];
        let question = close_question(&ends, 2);
        assert_eq!(question.kind, "close");
        assert_eq!(question.agents.len(), 2);
        assert!(
            question.agents[0].contains("Claude Code") && question.agents[0].contains("my card")
        );
        assert!(question.agents[1].contains("Codex"));
        for line in [&question.title, &question.end, &question.keep] {
            assert!(!line.starts_with("panes."), "an untranslated key: {line}");
        }
        assert_ne!(
            close_question(&ends, 1).title,
            question.title,
            "one pane, or several"
        );
    }
}
