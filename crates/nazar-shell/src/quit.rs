//! A quit that would end an agent asks first (N-WP28), and a page that cannot ask does not
//! keep the application from ever quitting.
//!
//! ```text
//!   tray Quit ──▶ request(anything ends?) ── no ──▶ Now: quit
//!                        │ yes
//!                        ▼
//!                 Ask(serial) ──▶ the panes page draws the question ──▶ shown(serial)
//!                        │                                             answer(serial, end?)
//!                        │ not shown within SHOW_WITHIN                   end ──▶ quit
//!                        ▼                                                keep ─▶ nothing ends
//!                 called off: nothing ends; a second Quit within INSIST_WITHIN quits
//! ```
//!
//! **Why the question is in the page.** The application has no dialog plugin, and adding one
//! for one question would be a second window toolkit to keep in step with the first. The
//! panes page is where the terminals are, so it is where they are named.
//!
//! **What happens when the page cannot ask.** A page that does not say it has drawn the
//! question within [`SHOW_WITHIN`] — crashed, still loading, frozen — calls the quit off:
//! **nothing ends**, because the default of the question itself is not to end anything, and a
//! quit nobody confirmed is not a confirmation. But a page that cannot ask must not make the
//! application impossible to leave, so a **second** Quit within [`INSIST_WITHIN`] of a
//! question that was never shown quits without asking: the person has asked twice, and the
//! only thing that could have asked them back is not answering.
//!
//! **What this never touches.** The operating system's shutdown or logoff: that path does not
//! come through here, and nothing in the shell holds it up.

use std::time::{Duration, Instant};

/// How long the panes page has to say it has drawn the question.
pub const SHOW_WITHIN: Duration = Duration::from_secs(5);

/// How soon after a question that was never shown a second Quit quits without asking.
pub const INSIST_WITHIN: Duration = Duration::from_secs(60);

/// What a request to quit does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Quit now: nothing would end, the person confirmed, or they asked twice while the page
    /// could not ask.
    Now,
    /// Ask, with this serial; the page compares it with the last one it drew.
    Ask(u64),
    /// A question is already out: bring it forward, and ask nothing new.
    Asking(u64),
}

#[derive(Debug, Clone, Copy)]
struct Pending {
    serial: u64,
    asked: Instant,
    shown: bool,
}

/// The state of the one quit question there can be.
#[derive(Debug, Default)]
pub struct QuitGate {
    serial: u64,
    pending: Option<Pending>,
    /// When the last question was called off because it was never shown.
    unshown: Option<Instant>,
}

impl QuitGate {
    /// The person asked to quit; `ends` is whether anything would end.
    pub fn request(&mut self, now: Instant, ends: bool) -> Step {
        self.expire(now);
        if !ends {
            self.pending = None;
            return Step::Now;
        }
        if let Some(pending) = self.pending {
            return Step::Asking(pending.serial);
        }
        if self
            .unshown
            .is_some_and(|at| now.saturating_duration_since(at) <= INSIST_WITHIN)
        {
            self.unshown = None;
            return Step::Now;
        }
        self.serial += 1;
        self.pending = Some(Pending {
            serial: self.serial,
            asked: now,
            shown: false,
        });
        Step::Ask(self.serial)
    }

    /// The page drew question `serial`. Answers whether it is the one out.
    pub fn shown(&mut self, serial: u64) -> bool {
        match &mut self.pending {
            Some(pending) if pending.serial == serial => {
                pending.shown = true;
                true
            }
            _ => false,
        }
    }

    /// The person answered question `serial`: `Some(true)` quit, `Some(false)` nothing ends,
    /// `None` it was not the question out — a stale page, or one called off.
    pub fn answer(&mut self, serial: u64, end: bool) -> Option<bool> {
        match self.pending {
            Some(pending) if pending.serial == serial => {
                self.pending = None;
                self.unshown = None;
                Some(end)
            }
            _ => None,
        }
    }

    /// Call off a question that was not drawn within [`SHOW_WITHIN`]. Answers whether one was.
    pub fn expire(&mut self, now: Instant) -> bool {
        match self.pending {
            Some(pending)
                if !pending.shown
                    && now.saturating_duration_since(pending.asked) >= SHOW_WITHIN =>
            {
                self.pending = None;
                self.unshown = Some(now);
                true
            }
            _ => false,
        }
    }

    /// The question out, if there is one.
    #[must_use]
    pub fn pending(&self) -> Option<u64> {
        self.pending.map(|pending| pending.serial)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_to_end_quits_at_once() {
        let mut gate = QuitGate::default();
        assert_eq!(gate.request(Instant::now(), false), Step::Now);
        assert_eq!(gate.pending(), None);
    }

    #[test]
    fn something_to_end_asks_and_the_answer_decides() {
        let mut gate = QuitGate::default();
        let t = Instant::now();
        let Step::Ask(first) = gate.request(t, true) else {
            panic!("asks");
        };
        assert_eq!(
            gate.request(t, true),
            Step::Asking(first),
            "one question at a time"
        );
        assert!(gate.shown(first));
        assert_eq!(gate.answer(first, false), Some(false), "keep: nothing ends");
        assert_eq!(gate.pending(), None);
        assert_eq!(
            gate.answer(first, true),
            None,
            "an answer to a question no longer out"
        );

        let Step::Ask(second) = gate.request(t, true) else {
            panic!("asks again");
        };
        assert!(second > first);
        assert!(!gate.shown(first), "a stale serial is not the question out");
        assert!(gate.shown(second));
        assert_eq!(gate.answer(second, true), Some(true));
    }

    #[test]
    fn a_question_the_page_never_drew_is_called_off_and_ends_nothing() {
        let mut gate = QuitGate::default();
        let t = Instant::now();
        let Step::Ask(serial) = gate.request(t, true) else {
            panic!("asks");
        };
        assert!(!gate.expire(t + SHOW_WITHIN / 2), "still in time");
        assert!(gate.expire(t + SHOW_WITHIN));
        assert_eq!(gate.pending(), None);
        assert_eq!(
            gate.answer(serial, true),
            None,
            "a late confirmation ends nothing"
        );
    }

    #[test]
    fn a_second_quit_after_a_question_nobody_could_see_quits() {
        let mut gate = QuitGate::default();
        let t = Instant::now();
        let _ = gate.request(t, true);
        let later = t + SHOW_WITHIN + Duration::from_secs(1);
        assert_eq!(gate.request(later, true), Step::Now, "asked twice");

        // Too long after, it asks again instead.
        let mut gate = QuitGate::default();
        let _ = gate.request(t, true);
        assert!(gate.expire(t + SHOW_WITHIN));
        let much_later = t + SHOW_WITHIN + INSIST_WITHIN + Duration::from_secs(1);
        assert!(matches!(gate.request(much_later, true), Step::Ask(_)));
    }

    #[test]
    fn a_shown_question_is_never_called_off_by_time() {
        let mut gate = QuitGate::default();
        let t = Instant::now();
        let Step::Ask(serial) = gate.request(t, true) else {
            panic!("asks");
        };
        assert!(gate.shown(serial));
        assert!(
            !gate.expire(t + Duration::from_secs(3600)),
            "the person may take their time"
        );
        assert_eq!(
            gate.request(t + Duration::from_secs(3600), true),
            Step::Asking(serial)
        );
    }
}
