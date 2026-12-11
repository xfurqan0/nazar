//! Reading JSON the way `JSON.parse` did, where `serde_json` is stricter.
//!
//! One difference matters for files Nazar reads: a **lone surrogate escape**. Claude Code
//! and Codex write JSON with `JSON.stringify`, which spells half of a surrogate pair as
//! `"\ud83d"` — and a writer that cut a string inside an emoji produces exactly that.
//! `JSON.parse` accepts it; `serde_json` rejects the whole document. A reader that parsed a
//! transcript line with plain `serde_json` would therefore lose every line carrying one —
//! its token counts included — where the TypeScript kept them.
//!
//! [`parse_lossy`] parses normally and, only when that fails, rewrites each unpaired
//! surrogate escape to `�` and tries again: the crate-wide rule that a lone surrogate
//! is U+FFFD ([`crate::js`]). Every reader in lanes A and B parses a line or a file with
//! this function rather than with `serde_json::from_str`.
//!
//! Two smaller differences are left as they are, and lanes should know them: a number too
//! large for an `f64` (`1e400`) is `Infinity` to `JSON.parse` and an error to `serde_json`;
//! and `serde_json` stops at 128 levels of nesting. Neither shape occurs in the files read.

use serde_json::Value;

/// Parse one JSON document, accepting lone surrogate escapes as U+FFFD.
///
/// # Errors
///
/// When the text is not JSON even after the surrogate repair.
pub fn parse_lossy(text: &str) -> Result<Value, serde_json::Error> {
    match serde_json::from_str(text) {
        Ok(value) => Ok(value),
        Err(error) => {
            let repaired = repair_lone_surrogates(text);
            if repaired == text {
                return Err(error);
            }
            serde_json::from_str(&repaired)
        }
    }
}

fn hex4(bytes: &[u8]) -> Option<u16> {
    let text = std::str::from_utf8(bytes.get(..4)?).ok()?;
    u16::from_str_radix(text, 16).ok()
}

/// Rewrite every `\uXXXX` escape that is half of a pair with no other half to `�`.
/// A backslash only appears inside a JSON string, so no string tracking is needed: an
/// escaped backslash (`\\`) is skipped as a pair before its successor is looked at.
fn repair_lone_surrogates(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'\\' {
            at += 1;
            continue;
        }
        if bytes.get(at + 1) != Some(&b'u') {
            at += 2;
            continue;
        }
        let Some(unit) = hex4(&bytes[at + 2..]) else {
            at += 2;
            continue;
        };
        let lone = match unit {
            0xD800..=0xDBFF => {
                let paired = bytes.get(at + 6) == Some(&b'\\')
                    && bytes.get(at + 7) == Some(&b'u')
                    && hex4(bytes.get(at + 8..).unwrap_or(&[]))
                        .is_some_and(|low| (0xDC00..=0xDFFF).contains(&low));
                if paired {
                    at += 12;
                    continue;
                }
                true
            }
            0xDC00..=0xDFFF => true,
            _ => false,
        };
        if lone {
            out.push_str(&text[copied..at]);
            out.push_str("\\ufffd");
            copied = at + 6;
        }
        at += 6;
    }
    out.push_str(&text[copied..]);
    out
}

/// A finite number, as `typeof value === 'number' && Number.isFinite(value)` accepted it.
#[must_use]
pub fn finite_number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|number| number.is_finite())
}

/// A non-empty string.
#[must_use]
pub fn non_empty_str(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.is_empty())
}

/// An object, and not an array or `null`: the TypeScript's `isRecord`.
#[must_use]
pub fn as_record(value: &Value) -> Option<&serde_json::Map<String, Value>> {
    value.as_object()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_lone_surrogate_escape_reads_as_a_replacement_character() {
        assert_eq!(
            parse_lossy(r#"{"s":"ab\ud83d"}"#).unwrap(),
            json!({ "s": "ab\u{FFFD}" })
        );
        assert_eq!(
            parse_lossy(r#"{"s":"\udc00x"}"#).unwrap(),
            json!({ "s": "\u{FFFD}x" })
        );
        assert_eq!(
            parse_lossy(r#"["\ud83d📊"]"#).unwrap(),
            json!(["\u{FFFD}\u{1F4CA}"])
        );
    }

    #[test]
    fn a_pair_and_an_escaped_backslash_are_left_alone() {
        assert_eq!(
            parse_lossy(r#"{"s":"📊"}"#).unwrap(),
            json!({ "s": "\u{1F4CA}" })
        );
        assert_eq!(
            parse_lossy(r#"{"s":"\\ud83d"}"#).unwrap(),
            json!({ "s": "\\ud83d" })
        );
    }

    #[test]
    fn broken_json_is_still_an_error() {
        assert!(parse_lossy(r#"{"s":"#).is_err());
        assert!(parse_lossy(r#"{"s":"\ud83d""#).is_err());
    }

    #[test]
    fn the_small_readers() {
        assert_eq!(finite_number(&json!(1.5)), Some(1.5));
        assert_eq!(finite_number(&json!("1")), None);
        assert_eq!(non_empty_str(&json!("")), None);
        assert_eq!(non_empty_str(&json!("a")), Some("a"));
        assert!(as_record(&json!([])).is_none());
        assert!(as_record(&json!({})).is_some());
    }
}
