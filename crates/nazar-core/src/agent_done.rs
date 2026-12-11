//! When is a subagent finished? The port of `packages/core/src/agent-done.ts`.
//!
//! Three signals, in this order of authority:
//!
//! 1. **`parent-result`** — the parent transcript carries the `Agent` tool's completed
//!    result for this launch. Immediate and authoritative.
//! 2. **`session-gone`** — the session that owned the agent is no longer running.
//! 3. **`quiet-turn`** — the agent's own transcript ends on an assistant line with no
//!    pending `tool_use`, and nothing has been appended for at least [`DONE_QUIET_MS`].
//!
//! **Silence alone is never `done`.** A quiet transcript with no signal is `unknown`.

use crate::js;
use crate::model::{AgentDoneSignal, AgentState};

/// How long a closing assistant turn must be quiet before it is accepted as the end.
pub const DONE_QUIET_MS: f64 = 60_000.0;

/// How long after its last write an agent still counts as running.
pub const DEFAULT_RUNNING_WINDOW_MS: f64 = 30_000.0;

/// Type of the last line read from an agent's own transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LastLineType {
    /// The model spoke last.
    Assistant,
    /// A tool result (or a person) spoke last.
    User,
}

/// Everything the verdict may depend on. No I/O, no clock of its own.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AgentDoneInput {
    /// The parent's completed result for this agent's launch has been seen.
    pub has_parent_result: bool,
    /// The owning session is no longer running.
    pub session_gone: bool,
    /// Type of the last line of the agent's own transcript.
    pub last_line_type: Option<LastLineType>,
    /// The last assistant line carried a `tool_use` whose result has not landed.
    pub pending_tool_use: bool,
    /// `mtimeMs` of the agent's transcript.
    pub last_write_at: Option<f64>,
    /// Timestamp of the last line inside the transcript.
    pub last_event_at: Option<f64>,
    /// Now, epoch ms.
    pub now: f64,
    /// Guard window. Defaults to [`DONE_QUIET_MS`].
    pub quiet_ms: Option<f64>,
    /// Defaults to [`DEFAULT_RUNNING_WINDOW_MS`].
    pub running_window_ms: Option<f64>,
}

/// One agent's verdict.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AgentDoneVerdict {
    /// Running, done or unknown.
    pub state: AgentState,
    /// Which signal produced `done`. `None` for every other state.
    pub signal: Option<AgentDoneSignal>,
    /// When the agent stopped: the last line's timestamp, else the file's mtime. Only on
    /// `done`, and absent when neither exists.
    pub ended_at: Option<f64>,
}

/// Decide one agent's state. Pure, total, conservative.
#[must_use]
pub fn agent_done_state(input: &AgentDoneInput) -> AgentDoneVerdict {
    let quiet_ms = input.quiet_ms.unwrap_or(DONE_QUIET_MS);
    let running_window_ms = input.running_window_ms.unwrap_or(DEFAULT_RUNNING_WINDOW_MS);
    let ended_at = input.last_event_at.or(input.last_write_at);
    let write_age_ms = input
        .last_write_at
        .map(|last_write_at| js::max_zero(input.now - last_write_at));

    let done = |signal: AgentDoneSignal| AgentDoneVerdict {
        state: AgentState::Done,
        signal: Some(signal),
        ended_at,
    };

    if input.has_parent_result {
        return done(AgentDoneSignal::ParentResult);
    }
    if input.session_gone {
        return done(AgentDoneSignal::SessionGone);
    }
    if input.last_line_type == Some(LastLineType::Assistant)
        && !input.pending_tool_use
        && write_age_ms.is_some_and(|age| age >= quiet_ms)
    {
        return done(AgentDoneSignal::QuietTurn);
    }
    let state = if write_age_ms.is_some_and(|age| age <= running_window_ms) {
        AgentState::Running
    } else {
        AgentState::Unknown
    };
    AgentDoneVerdict {
        state,
        signal: None,
        ended_at: None,
    }
}

#[cfg(test)]
mod tests {
    //! The ten pure tests of `packages/core/test/agent-done.test.ts`, under the same names.
    //! The other five go through `buildAgentTree` and belong to `agent_tree` (lane A).

    use super::*;

    const NOW: f64 = 1_788_800_000_000.0;

    fn quiet(ms: f64) -> AgentDoneInput {
        AgentDoneInput {
            last_line_type: Some(LastLineType::Assistant),
            pending_tool_use: false,
            last_write_at: Some(NOW - ms),
            last_event_at: Some(NOW - ms),
            now: NOW,
            ..AgentDoneInput::default()
        }
    }

    #[test]
    fn a_the_parent_tool_result_ends_an_agent_immediately_with_no_quiet_window() {
        let verdict = agent_done_state(&AgentDoneInput {
            has_parent_result: true,
            last_line_type: Some(LastLineType::Assistant),
            pending_tool_use: true,
            last_write_at: Some(NOW - 200.0),
            last_event_at: Some(NOW - 200.0),
            now: NOW,
            ..AgentDoneInput::default()
        });
        assert_eq!(verdict.state, AgentState::Done);
        assert_eq!(verdict.signal, Some(AgentDoneSignal::ParentResult));
        assert_eq!(verdict.ended_at, Some(NOW - 200.0));
    }

    #[test]
    fn b_a_closing_assistant_turn_is_done_only_once_the_guard_window_has_passed() {
        let just = agent_done_state(&quiet(DONE_QUIET_MS - 1.0));
        assert_eq!(just.state, AgentState::Unknown);
        assert_eq!(just.signal, None);

        let exactly = agent_done_state(&quiet(DONE_QUIET_MS));
        assert_eq!(exactly.state, AgentState::Done);
        assert_eq!(exactly.signal, Some(AgentDoneSignal::QuietTurn));
        assert_eq!(exactly.ended_at, Some(NOW - DONE_QUIET_MS));

        assert_eq!(
            agent_done_state(&quiet(DONE_QUIET_MS * 40.0)).state,
            AgentState::Done
        );
    }

    #[test]
    fn b_silence_alone_is_not_done_59_seconds_of_nothing_is_unknown() {
        for ms in [0.0, 1000.0, 29_000.0, 30_000.0, 45_000.0, 59_999.0] {
            assert_ne!(
                agent_done_state(&quiet(ms)).state,
                AgentState::Done,
                "{ms} ms of quiet must not read as done"
            );
        }
    }

    #[test]
    fn b_a_transcript_ending_on_a_tool_result_is_never_done_from_quiet_alone() {
        let verdict = agent_done_state(&AgentDoneInput {
            last_line_type: Some(LastLineType::User),
            last_write_at: Some(NOW - DONE_QUIET_MS * 10.0),
            now: NOW,
            ..AgentDoneInput::default()
        });
        assert_eq!(verdict.state, AgentState::Unknown);
        assert_eq!(verdict.signal, None);
    }

    #[test]
    fn b_an_unanswered_tool_call_keeps_an_agent_open_however_long_it_is_quiet() {
        let verdict = agent_done_state(&AgentDoneInput {
            last_line_type: Some(LastLineType::Assistant),
            pending_tool_use: true,
            last_write_at: Some(NOW - DONE_QUIET_MS * 10.0),
            now: NOW,
            ..AgentDoneInput::default()
        });
        assert_eq!(verdict.state, AgentState::Unknown);
    }

    #[test]
    fn c_a_gone_session_ends_every_agent_under_it_whatever_the_last_line_says() {
        let verdict = agent_done_state(&AgentDoneInput {
            session_gone: true,
            last_line_type: Some(LastLineType::User),
            pending_tool_use: true,
            last_write_at: Some(NOW - 500.0),
            last_event_at: Some(NOW - 700.0),
            now: NOW,
            ..AgentDoneInput::default()
        });
        assert_eq!(verdict.state, AgentState::Done);
        assert_eq!(verdict.signal, Some(AgentDoneSignal::SessionGone));
        assert_eq!(
            verdict.ended_at,
            Some(NOW - 700.0),
            "the transcript timestamp beats the file mtime"
        );
    }

    #[test]
    fn the_parent_result_outranks_a_gone_session_so_the_reason_shown_is_the_real_one() {
        let verdict = agent_done_state(&AgentDoneInput {
            has_parent_result: true,
            session_gone: true,
            last_write_at: Some(NOW - 500.0),
            now: NOW,
            ..AgentDoneInput::default()
        });
        assert_eq!(verdict.signal, Some(AgentDoneSignal::ParentResult));
    }

    #[test]
    fn a_warm_transcript_with_no_signal_is_running_a_cold_one_is_unknown() {
        let warm = agent_done_state(&AgentDoneInput {
            last_line_type: Some(LastLineType::User),
            last_write_at: Some(NOW - DEFAULT_RUNNING_WINDOW_MS),
            now: NOW,
            ..AgentDoneInput::default()
        });
        assert_eq!(warm.state, AgentState::Running);
        let cold = agent_done_state(&AgentDoneInput {
            last_line_type: Some(LastLineType::User),
            last_write_at: Some(NOW - DEFAULT_RUNNING_WINDOW_MS - 1.0),
            now: NOW,
            ..AgentDoneInput::default()
        });
        assert_eq!(cold.state, AgentState::Unknown);
    }

    #[test]
    fn an_agent_with_no_transcript_at_all_is_unknown_not_done_and_not_running() {
        let verdict = agent_done_state(&AgentDoneInput {
            now: NOW,
            ..AgentDoneInput::default()
        });
        assert_eq!(verdict.state, AgentState::Unknown);
        assert_eq!(verdict.ended_at, None);
    }

    #[test]
    fn a_clock_that_ran_backwards_does_not_produce_a_negative_age_or_a_done_agent() {
        let verdict = agent_done_state(&AgentDoneInput {
            last_line_type: Some(LastLineType::Assistant),
            pending_tool_use: false,
            last_write_at: Some(NOW + 60_000.0),
            now: NOW,
            ..AgentDoneInput::default()
        });
        assert_eq!(
            verdict.state,
            AgentState::Running,
            "a future write is age zero, which is warm"
        );
    }
}
