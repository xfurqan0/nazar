//! JavaScript's string and number semantics, for the places the port has to match them.
//!
//! The TypeScript this crate replaces measured and cut strings in **UTF-16 code units**
//! (`string.length`, `slice`), lowercased with `toLowerCase`, and printed numbers with
//! `JSON.stringify`. Rust strings are UTF-8 and Rust floats print differently, so every
//! place where the difference is observable goes through one of these helpers rather than
//! through `str::len` or `format!`.
//!
//! **One representation rule.** A JavaScript string can hold a lone surrogate — half of a
//! pair, left behind when a cut lands inside an astral character — and a Rust `String`
//! cannot. Wherever the TypeScript would have produced one, this crate produces U+FFFD
//! instead. Both are exactly one code unit long, so every length, every comparison with a
//! cap and every later cut comes out the same; the canvas draws a lone surrogate as the
//! replacement glyph anyway. The differential check (`scripts/core-differential.mjs`)
//! applies the same mapping to the TypeScript output before comparing, and counts the cases
//! where it had to.

/// The JavaScript whitespace set, the `\s` of a non-Unicode regular expression, written as
/// the inside of a character class for the `regex` crate.
///
/// Not the `regex` crate's own `\s`: that one is Unicode `White_Space`, which adds U+0085
/// (NEL) and leaves out U+FEFF, the other way round from JavaScript. A pattern ported with a
/// bare `\s` would disagree with its original on exactly those two characters.
pub const JS_WHITESPACE_CLASS: &str = r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// The replacement for a lone surrogate. See the module documentation.
pub const LONE_SURROGATE: char = '\u{FFFD}';

/// JavaScript's `string.length`: the length in UTF-16 code units.
#[must_use]
pub fn len16(value: &str) -> usize {
    value.chars().map(char::len_utf16).sum()
}

/// JavaScript's `value.slice(0, units)`, with a split surrogate pair kept as U+FFFD.
#[must_use]
pub fn head16(value: &str, units: usize) -> String {
    let mut out = String::with_capacity(value.len().min(units * 3));
    let mut used = 0;
    for character in value.chars() {
        let width = character.len_utf16();
        if used + width <= units {
            out.push(character);
            used += width;
        } else {
            // A pair straddles the cut: JavaScript keeps its high half.
            if used < units {
                out.push(LONE_SURROGATE);
            }
            break;
        }
    }
    out
}

/// The cut every capped string in the TypeScript used: unchanged at or under `max` code
/// units, otherwise the first `max` units followed by `…`.
#[must_use]
pub fn ellipsize16(value: &str, max: usize) -> String {
    if len16(value) <= max {
        return value.to_owned();
    }
    let mut out = head16(value, max);
    out.push('…');
    out
}

/// A string as UTF-16 code units, for the few algorithms that index into it.
#[must_use]
pub fn to_units(value: &str) -> Vec<u16> {
    value.encode_utf16().collect()
}

/// UTF-16 code units back to a string, each lone surrogate becoming U+FFFD.
#[must_use]
pub fn from_units(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

/// JavaScript's `toLowerCase`, over code units.
///
/// Full Unicode lowercasing, so it can change the length (`İ` becomes `i` plus a combining
/// dot, two units from one) and it applies the final-sigma rule. A lone surrogate is left
/// as it is and breaks the final-sigma context, which is what a JavaScript engine does
/// with a code point that is neither cased nor case-ignorable.
#[must_use]
pub fn to_lower_units(units: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(units.len());
    let mut run = String::new();
    for decoded in char::decode_utf16(units.iter().copied()) {
        match decoded {
            Ok(character) => run.push(character),
            Err(error) => {
                flush_lower(&mut run, &mut out);
                out.push(error.unpaired_surrogate());
            }
        }
    }
    flush_lower(&mut run, &mut out);
    out
}

fn flush_lower(run: &mut String, out: &mut Vec<u16>) {
    if !run.is_empty() {
        out.extend(run.to_lowercase().encode_utf16());
        run.clear();
    }
}

/// JavaScript's `haystack.indexOf(needle, from)`, over code units.
#[must_use]
pub fn index_of_units(haystack: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(from.min(haystack.len()));
    }
    if needle.len() > haystack.len() {
        return None;
    }
    (from..=haystack.len() - needle.len()).find(|&at| &haystack[at..at + needle.len()] == needle)
}

/// JavaScript's `Number.prototype.toString()` (radix 10), which is also how
/// `JSON.stringify` spells a finite number.
///
/// The digits are the shortest that round-trip, which Rust's `{:e}` formatting already
/// produces; only the layout differs, and the layout is ECMAScript's `Number::toString`:
/// plain digits up to `1e21`, `0.000001` down to six leading zeros, exponent form with an
/// explicit sign (`1e+21`, `1.5e-7`) outside that.
#[must_use]
pub fn number_to_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value == 0.0 {
        // Both zeros: `String(-0)` is "0".
        return "0".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    if value < 0.0 {
        return format!("-{}", number_to_string(-value));
    }

    let (digits, exponent) = scientific_digits(&format!("{value:e}"));
    let digits = tie_to_even(digits, exponent, value);
    let k = digits.len() as i64;
    // ECMAScript's `n`: the value is `digits × 10^(n - k)`.
    let n = exponent + 1;

    if k <= n && n <= 21 {
        let mut out = digits;
        out.extend(std::iter::repeat_n('0', (n - k) as usize));
        out
    } else if 0 < n && n <= 21 {
        let (whole, fraction) = digits.split_at(n as usize);
        format!("{whole}.{fraction}")
    } else if -6 < n && n <= 0 {
        let mut out = String::from("0.");
        out.extend(std::iter::repeat_n('0', (-n) as usize));
        out.push_str(&digits);
        out
    } else {
        let shown = n - 1;
        let sign = if shown < 0 { '-' } else { '+' };
        let magnitude = shown.abs();
        if k == 1 {
            format!("{digits}e{sign}{magnitude}")
        } else {
            let (first, rest) = digits.split_at(1);
            format!("{first}.{rest}e{sign}{magnitude}")
        }
    }
}

/// The significant digits and the decimal exponent of a `{:e}` rendering.
fn scientific_digits(scientific: &str) -> (String, i64) {
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((scientific, "0"));
    let digits = mantissa.chars().filter(char::is_ascii_digit).collect();
    (digits, exponent.parse().unwrap_or(0))
}

/// Where two spellings of the shortest length are equally close to the value, pick the one
/// whose last digit is even, as V8 does. Rust's shortest formatting rounds such a tie up.
///
/// A tie means the value's exact decimal expansion is the shared prefix followed by a
/// single `5`: `1727028247970.15625` sits exactly between `…970.1562` and `…970.1563`,
/// and `JSON.stringify` writes the first. That is a fractional `mtimeMs`, so the case is
/// not exotic.
fn tie_to_even(digits: String, exponent: i64, value: f64) -> String {
    let k = digits.len();
    if digits.as_bytes()[k - 1] % 2 == 0 {
        return digits;
    }
    let is_tie = |precision: usize| {
        let (exact, exact_exponent) = scientific_digits(&format!("{value:.precision$e}"));
        exact_exponent == exponent
            && exact.len() > k
            && exact.as_bytes()[k] == b'5'
            && exact.as_bytes()[k + 1..].iter().all(|&b| b == b'0')
    };
    // A cheap look first; the full expansion (at most 767 significant digits for an f64)
    // only when the cheap one says "maybe".
    if !is_tie(k + 24) || !is_tie(1100) {
        return digits;
    }
    let (head, _) = scientific_digits(&format!("{value:.1100e}"));
    let head = &head[..k];
    let even = if head.as_bytes()[k - 1] % 2 == 0 {
        head.to_owned()
    } else {
        let last = head.as_bytes()[k - 1] - b'0';
        if last == 9 {
            // A carry would make a shorter spelling, which the shortest search already
            // ruled out; keep what it chose.
            return digits;
        }
        format!("{}{}", &head[..k - 1], last + 1)
    };
    let candidate = format!("{}.{}e{exponent}", &even[..1], &even[1..]);
    if candidate.parse::<f64>().ok() == Some(value) {
        even
    } else {
        digits
    }
}

/// `JSON.stringify` of one number: its `toString`, or `null` when it is not finite.
#[must_use]
pub fn json_number(value: f64) -> String {
    if value.is_finite() {
        number_to_string(value)
    } else {
        "null".to_owned()
    }
}

/// JavaScript's `Math.max(0, value)`, which keeps a NaN where `f64::max` would drop it.
#[must_use]
pub fn max_zero(value: f64) -> f64 {
    if value.is_nan() {
        value
    } else {
        value.max(0.0)
    }
}

/// JavaScript's `Number.isSafeInteger`.
#[must_use]
pub fn is_safe_integer(value: f64) -> bool {
    const MAX_SAFE: f64 = 9_007_199_254_740_991.0;
    value.is_finite() && value.trunc() == value && value.abs() <= MAX_SAFE
}

/// Epoch milliseconds of a file time, as Node spells `mtimeMs`: seconds times 1000 plus
/// nanoseconds over a million, so a sub-millisecond part survives as a fraction.
#[must_use]
pub fn system_time_ms(time: std::time::SystemTime) -> f64 {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(after) => after.as_secs() as f64 * 1000.0 + f64::from(after.subsec_nanos()) / 1e6,
        Err(error) => {
            let before = error.duration();
            -(before.as_secs() as f64 * 1000.0 + f64::from(before.subsec_nanos()) / 1e6)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_and_cuts_are_in_code_units() {
        assert_eq!(len16("abc"), 3);
        assert_eq!(len16("ö"), 1);
        assert_eq!(len16("\u{1F4CA}"), 2);
        assert_eq!(head16("ab\u{1F4CA}c", 3), "ab\u{FFFD}");
        assert_eq!(head16("ab\u{1F4CA}c", 4), "ab\u{1F4CA}");
        assert_eq!(head16("ab", 10), "ab");
        assert_eq!(ellipsize16("abcd", 4), "abcd");
        assert_eq!(ellipsize16("abcde", 4), "abcd…");
        assert_eq!(len16(&ellipsize16(&"\u{1F4CA}".repeat(50), 81)), 82);
    }

    #[test]
    fn lowercasing_matches_javascript_including_the_length_change() {
        let lowered = to_lower_units(&to_units("İX"));
        assert_eq!(from_units(&lowered), "i\u{307}x");
        // Final sigma, and a lone surrogate passed through untouched.
        assert_eq!(from_units(&to_lower_units(&to_units("ΑΣ"))), "ας");
        assert_eq!(to_lower_units(&[0xD800, 0x41]), vec![0xD800, 0x61]);
    }

    #[test]
    fn numbers_are_spelled_the_way_json_stringify_spells_them() {
        for (value, expected) in [
            (0.0, "0"),
            (-0.0, "0"),
            (5.0, "5"),
            (-5.0, "-5"),
            (1_788_756_000_000.0, "1788756000000"),
            (9.60050075, "9.60050075"),
            (0.1, "0.1"),
            (0.000001, "0.000001"),
            (0.0000001, "1e-7"),
            (1.5e-7, "1.5e-7"),
            (1e21, "1e+21"),
            (1.5e21, "1.5e+21"),
            (123_456_789_012_345_680_000.0, "123456789012345680000"),
            (1_733_961_234_567.891, "1733961234567.891"),
            (5e-324, "5e-324"),
            (f64::MAX, "1.7976931348623157e+308"),
            // Exact ties between two shortest spellings: V8 takes the even digit. Written
            // as sums because the exact values have more digits than an `f64` literal may.
            (1_727_028_247_970.0 + 5.0 / 32.0, "1727028247970.1562"),
            (657_376_602_059_230.0 + 0.25, "657376602059230.2"),
            (0.5, "0.5"),
            (2.5, "2.5"),
        ] {
            assert_eq!(number_to_string(value), expected, "{value:e}");
        }
        assert_eq!(json_number(f64::NAN), "null");
        assert_eq!(json_number(f64::INFINITY), "null");
    }

    #[test]
    fn index_of_and_safe_integers() {
        let haystack = to_units("abcabc");
        assert_eq!(index_of_units(&haystack, &to_units("ca"), 0), Some(2));
        assert_eq!(index_of_units(&haystack, &to_units("x"), 0), None);
        assert!(is_safe_integer(1001.0));
        assert!(!is_safe_integer(1.5));
        assert!(!is_safe_integer(f64::NAN));
        assert!(!is_safe_integer(9_007_199_254_740_992.0));
        assert!(max_zero(f64::NAN).is_nan());
        assert_eq!(max_zero(-3.0), 0.0);
    }
}
