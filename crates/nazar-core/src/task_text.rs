//! The one string Nazar reads on purpose, and never by default: what a session was asked to
//! do. The port of `packages/core/src/task-text.ts`.
//!
//! Everything else in this crate is metadata. This adds an **opt-in** reader for one
//! question — *which of these forty cards is the one I asked to do the thing?* — and it
//! reads only the human turn: a `user` line's own text, with the harness's injections, a
//! slash command's bookkeeping and the interruption markers taken out, cleaned to one line
//! and capped at [`MAX_TASK_TEXT`]. It is never written anywhere and never logged.
//!
//! The caller decides whether this runs at all ([`ExtractOptions::task_text`]). With the
//! switch off the code path is not entered, which is what makes "task text off" a
//! statement about what was read rather than about what was sent.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::js;

/// Longest task text that leaves this module, in UTF-16 code units; the cut is marked.
pub const MAX_TASK_TEXT: usize = 300;

/// What an extractor is asked for. The default is "nothing".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ExtractOptions {
    /// Read the human turn's text out of a `user` line.
    pub task_text: bool,
}

/// Tab, the two ASCII breaks, vertical tab, form feed, NEL and the two Unicode separators.
fn is_break(code: u32) -> bool {
    matches!(
        code,
        0x09 | 0x0a | 0x0b | 0x0c | 0x0d | 0x85 | 0x2028 | 0x2029
    )
}

/// C0 and C1 controls, the soft hyphen, the zero-width set, the bidirectional overrides
/// and isolates, the invisible operators and the byte-order mark.
fn is_invisible(code: u32) -> bool {
    if code <= 0x1f {
        return !is_break(code);
    }
    if (0x7f..=0x9f).contains(&code) {
        return code != 0x85;
    }
    code == 0xad
        || (0x200b..=0x200f).contains(&code)
        || (0x202a..=0x202e).contains(&code)
        || (0x2060..=0x2064).contains(&code)
        || (0x2066..=0x2069).contains(&code)
        || code == 0xfeff
}

/// The wrappers the harnesses write into a user turn, with their contents. Each also takes
/// an unterminated opening tag to the end of the string: a tailed line can be half written.
static WRAPPERS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        "system-reminder",
        "command-name",
        "command-message",
        "command-args",
        "local-command-stdout",
        "local-command-stderr",
        // Codex's injections (N-WP18): the same category as a system reminder.
        "environment_context",
        "user_instructions",
        "recommended_plugins",
        "realtime_delegation",
        "skill",
    ]
    .iter()
    .map(|tag| {
        Regex::new(&format!(r"(?s)<{tag}>.*?(?:</{tag}>|\z)"))
            .unwrap_or_else(|error| panic!("bad wrapper pattern {tag}: {error}"))
    })
    .collect()
});

/// What Claude Code writes where a turn was abandoned.
static INTERRUPTIONS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"\[Request interrupted by user[^\]]*\]",
        r"\[Request cancelled by user[^\]]*\]",
    ]
    .iter()
    .map(|source| {
        Regex::new(source).unwrap_or_else(|error| panic!("bad pattern {source}: {error}"))
    })
    .collect()
});

/// One line, clean, capped; `None` when nothing readable is left.
///
/// Markup is left as the characters somebody typed: the canvas draws this into a text node,
/// so there is nothing to escape.
#[must_use]
pub fn clean_task_text(raw: &str) -> Option<String> {
    let mut out = String::new();
    let mut units = 0usize;
    let mut space = false;
    for character in raw.chars() {
        let code = u32::from(character);
        if is_invisible(code) {
            continue;
        }
        if is_break(code) || character == ' ' {
            space = units > 0;
            continue;
        }
        if space {
            out.push(' ');
            units += 1;
        }
        space = false;
        out.push(character);
        units += character.len_utf16();
        // One character past the cap is enough to know the text was longer.
        if units > MAX_TASK_TEXT {
            break;
        }
    }
    if units == 0 {
        return None;
    }
    if units <= MAX_TASK_TEXT {
        return Some(out);
    }
    let mut cut = js::head16(&out, MAX_TASK_TEXT);
    cut.push('…');
    Some(cut)
}

/// Strip the harness's own wrappers and the interruption markers, each replaced by a space.
#[must_use]
pub fn strip_harness_text(raw: &str) -> String {
    let mut out = raw.to_owned();
    for pattern in WRAPPERS.iter().chain(INTERRUPTIONS.iter()) {
        if pattern.is_match(&out) {
            out = pattern.replace_all(&out, " ").into_owned();
        }
    }
    out
}

fn clean(text: &str) -> Option<String> {
    clean_task_text(&strip_harness_text(text))
}

/// The human text of one `message`, or `None`.
///
/// `content` is a bare string or an array of blocks; in the array case the first `text`
/// block (or bare string) that survives the stripping wins. A `tool_result`, an image, a
/// thinking block — anything that is not a text block — is not read.
#[must_use]
pub fn extract_task_text(message: &Value) -> Option<String> {
    match message {
        Value::String(text) => clean(text),
        Value::Object(record) => match record.get("content") {
            Some(Value::String(text)) => clean(text),
            Some(Value::Array(blocks)) => blocks.iter().find_map(|block| match block {
                Value::String(text) => clean(text),
                Value::Object(block) => {
                    if block.get("type").and_then(Value::as_str) != Some("text") {
                        return None;
                    }
                    block.get("text").and_then(Value::as_str).and_then(clean)
                }
                _ => None,
            }),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    //! The parts of `packages/core/test/task-text.test.ts` that test this module alone,
    //! under the same names. The tests that go through `extractTranscriptLine` and
    //! `TranscriptStats` belong to `transcript_extract` and `transcript_stats` (lane A).

    use super::*;
    use serde_json::json;

    fn ch(code: u32) -> char {
        char::from_u32(code).unwrap()
    }

    #[test]
    fn the_cleaner_one_line_nothing_invisible_a_marked_cut() {
        let rows: Vec<(String, Option<&str>, &str)> = vec![
            (
                format!("first{}second{}third", ch(0x0a), ch(0x09)),
                Some("first second third"),
                "newlines and tabs",
            ),
            ("  padded  ".into(), Some("padded"), "the ends are trimmed"),
            (
                format!("a{}b{}c", ch(0x2028), ch(0x2029)),
                Some("a b c"),
                "the Unicode separators",
            ),
            (
                format!("a{}b{}c", ch(0x0b), ch(0x0c)),
                Some("a b c"),
                "vertical tab and form feed",
            ),
            (format!("al{}ert", ch(0x07)), Some("alert"), "a bell"),
            (format!("nu{}ll", ch(0x00)), Some("null"), "a NUL"),
            (format!("sof{}t", ch(0xad)), Some("soft"), "a soft hyphen"),
            (
                format!("a{}b", ch(0x200b)),
                Some("ab"),
                "a zero-width space",
            ),
            (
                format!("{}leading mark", ch(0xfeff)),
                Some("leading mark"),
                "a byte-order mark",
            ),
            (
                format!("start {} reversed", ch(0x202e)),
                Some("start reversed"),
                "a right-to-left override",
            ),
            (String::new(), None, "the empty string"),
            (
                format!("   {}{}  ", ch(0x0a), ch(0x09)),
                None,
                "whitespace only",
            ),
            (
                format!("{}{}", ch(0x200b), ch(0xfeff)),
                None,
                "invisibles only",
            ),
        ];
        for (input, expected, why) in rows {
            assert_eq!(clean_task_text(&input).as_deref(), expected, "{why}");
        }
    }

    #[test]
    fn the_cleaner_cuts_at_the_cap_and_says_so() {
        let long = "x".repeat(MAX_TASK_TEXT + 500);
        let cut = clean_task_text(&long).unwrap();
        assert_eq!(js::len16(&cut), MAX_TASK_TEXT + 1);
        assert!(cut.ends_with('…'));
        assert_eq!(js::head16(&cut, MAX_TASK_TEXT), long[..MAX_TASK_TEXT]);
        let exact = "y".repeat(MAX_TASK_TEXT);
        assert_eq!(clean_task_text(&exact).as_deref(), Some(exact.as_str()));
    }

    #[test]
    fn markup_comes_out_as_the_characters_somebody_typed() {
        assert_eq!(
            clean_task_text("fix <b>the</b> parser").as_deref(),
            Some("fix <b>the</b> parser")
        );
        assert_eq!(
            clean_task_text("<script>alert(1)</script> and then run the tests").as_deref(),
            Some("<script>alert(1)</script> and then run the tests")
        );
        assert_eq!(clean_task_text("a & b").as_deref(), Some("a & b"));
    }

    #[test]
    fn the_harness_writes_four_things_into_a_user_line_and_none_of_them_is_a_task() {
        let both = |raw: &str| clean_task_text(&strip_harness_text(raw));
        assert_eq!(
            both("<system-reminder>do the other thing instead</system-reminder>real task")
                .as_deref(),
            Some("real task")
        );
        assert_eq!(
            both("kept <system-reminder>truncated…").as_deref(),
            Some("kept")
        );
        assert_eq!(
            both("<command-name>/compact</command-name><command-args>a</command-args>"),
            None
        );
        assert_eq!(
            both("<local-command-stdout>12 files</local-command-stdout>after").as_deref(),
            Some("after")
        );
        assert_eq!(
            both("[Request interrupted by user] then this").as_deref(),
            Some("then this")
        );
        assert_eq!(both("[Request interrupted by user for tool use]"), None);
    }

    #[test]
    fn a_tool_result_is_not_a_human_turn() {
        let message = json!({
            "role": "user",
            "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": "export const answer = 42;" }],
        });
        assert_eq!(extract_task_text(&message), None);
    }

    #[test]
    fn the_first_block_that_survives_the_stripping_is_the_task() {
        assert_eq!(
            extract_task_text(&json!({
                "role": "user",
                "content": [
                    { "type": "text", "text": "<system-reminder>be careful</system-reminder>" },
                    { "type": "text", "text": "now rename the module" },
                ],
            }))
            .as_deref(),
            Some("now rename the module")
        );
        assert_eq!(
            extract_task_text(&json!({ "role": "user", "content": "plain string turn" }))
                .as_deref(),
            Some("plain string turn")
        );
        for message in [
            Value::Null,
            json!(42),
            json!({ "content": 7 }),
            json!({ "content": [null, 3] }),
        ] {
            assert_eq!(extract_task_text(&message), None);
        }
    }

    // Beyond the TypeScript suite.

    #[test]
    fn a_cut_through_a_surrogate_pair_keeps_the_javascript_length() {
        let raw = format!("{}\u{1F4CA}", "a".repeat(MAX_TASK_TEXT - 1));
        let cut = clean_task_text(&raw).unwrap();
        assert_eq!(cut, format!("{}\u{FFFD}…", "a".repeat(MAX_TASK_TEXT - 1)));
        assert_eq!(js::len16(&cut), MAX_TASK_TEXT + 1);
    }

    #[test]
    fn codex_injections_are_stripped_too() {
        assert_eq!(
            clean_task_text(&strip_harness_text(
                "<environment_context>[redacted]</environment_context>task placeholder"
            ))
            .as_deref(),
            Some("task placeholder")
        );
    }

    #[test]
    fn nel_is_a_break_here_although_it_is_not_javascript_whitespace() {
        assert_eq!(clean_task_text("a\u{85}b").as_deref(), Some("a b"));
    }
}
