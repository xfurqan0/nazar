//! Time stamps, read the way the TypeScript read them: `Date.parse` and the one numeric rule
//! beside it. **No reader parses time on its own**; every stamp in a file goes through here.
//!
//! The call sites this replaces, all of them in `packages/core/src`:
//!
//! | TypeScript | What it parses | Here |
//! |---|---|---|
//! | `transcript-stats.ts` (`Date.parse(event.timestamp)`) | a transcript line's `timestamp`, already dropped when over 200 units | [`parse`] |
//! | `codex-rollout.ts` `stamp()` | a rollout record's `timestamp`, any non-empty string | [`parse_value`] |
//! | `limits-file.ts` `readStamp()` | `updatedAt`, `sourceAt`, `resetsAt`, cut to 200 units first | [`parse_value_capped`] with 200 |
//! | `statusline-captures.ts` `parseStatuslineCapture` | the envelope's `updatedAt`, cut to 200 units first | [`parse_value_capped`] with 200 |
//! | `statusline-captures.ts` `readResetsAt()` | `resets_at`, Unix seconds (or ms past 10^12) | [`resets_at_ms`] |
//!
//! Nothing in `packages/core` formats a date (`toISOString` and `new Date` are unused), so
//! there is no formatter. The answer is epoch milliseconds as an `f64`, the model's number
//! type; where `Date.parse` gives `NaN`, this gives `None`.
//!
//! ## What is accepted
//!
//! V8's `Date.parse` is two parsers: a strict one for the ECMAScript date-time format, and
//! a permissive legacy one it falls back to. Every writer of the files read here — Claude
//! Code, Codex, nazar-tray and its wrapper — writes the strict format with a `Z` or an
//! offset, so that format is ported exactly, quirks included, and the legacy parser is
//! not ported. The boundary:
//!
//! 1. **Date only**, `YYYY`, `YYYY-MM`, `YYYY-MM-DD`, or a six-digit signed year: UTC.
//! 2. **Date and time with a zone**: the date (any of the forms above), `T` or `t`,
//!    `HH:mm`, optional `:ss`, optional `.` and **any number** of fraction digits, then
//!    `Z`, `z`, `±HH:mm` or `±HHmm`.
//! 3. **The same with a space instead of the `T`**, which RFC 3339 allows and Python's
//!    `str(datetime)` writes — accepted only where V8's legacy path is known to agree with
//!    the strict one: a four-digit year from 1000, two-digit fields, an offset hour up to
//!    23. V8 reaches this form through its legacy parser, which outside that subset reads
//!    two-digit-ish years as 19xx/20xx, single-digit fields and `+05`; none of that is
//!    reproduced.
//!
//! Matching V8 inside the boundary means matching its quirks:
//!
//! - **Fractions** keep three digits by truncation, from at most nine significant digits
//!   read after any leading zeros: `.9999999` is 999 ms, and `.0001234567890` is 123 ms (a
//!   V8 bug, reproduced, because the TypeScript's numbers are V8's).
//! - **A day up to 31 overflows** into the next month: `2026-02-30` is March 2nd. Month 0
//!   or 13, day 0 or 32, are invalid.
//! - **`24:00`** (with zero seconds and fraction) is the next midnight; any other hour 24 is
//!   invalid, and so are minute 60 and second 60. An offset hour above 23 or minute above 59
//!   is invalid.
//! - **`-000000`** is not a year (V8's strict parser refuses it and its legacy parser then
//!   reads the rest as something else entirely; here it is simply invalid). The result must
//!   lie within ±8.64e15 ms, or it is invalid.
//!
//! Outside the boundary the answer is `None`, deliberately, including two families V8 does
//! read as a time:
//!
//! - **A date-time with no zone**, which ECMAScript defines as *local* time. Its value
//!   depends on the time zone of the machine reading it, the writers never emit one, and a
//!   stamp shifted by a zone offset would quietly mis-age an agent. Unknown is safer.
//! - **Legacy forms**: `Wed, 09 Sep 2026 03:50:00 GMT`, `Sep 9 2026`, `2026/09/09`,
//!   leading or trailing whitespace, single-digit fields, years before 1000 in the space
//!   form, and the rest of what the legacy parser guesses at.
//!
//! `scripts/core-differential.mjs` holds both halves of that to V8: inside the boundary the
//! answers are equal, outside it this answers `None`.

use serde_json::Value;

/// The largest distance from the epoch a time value may have (ECMAScript `TimeClip`).
pub const MAX_TIME_MS: f64 = 8.64e15;

/// `Date.parse(text)`, inside the boundary in the module documentation; `None` for `NaN`
/// and for everything outside it.
#[must_use]
pub fn parse(text: &str) -> Option<f64> {
    Parser {
        bytes: text.as_bytes(),
        at: 0,
    }
    .parse()
}

/// The Codex `stamp()`: a non-empty string, parsed.
#[must_use]
pub fn parse_value(value: &Value) -> Option<f64> {
    value
        .as_str()
        .filter(|text| !text.is_empty())
        .and_then(parse)
}

/// `readStamp()` and the capture envelope's `updatedAt`: a non-empty string, cut to its
/// first `max_units` UTF-16 code units, then parsed.
#[must_use]
pub fn parse_value_capped(value: &Value, max_units: usize) -> Option<f64> {
    let text = value.as_str().filter(|text| !text.is_empty())?;
    parse(&crate::js::head16(text, max_units))
}

/// `readResetsAt()`: a finite, non-negative number of Unix seconds as epoch ms, or the
/// number itself past 10^12, where it is already milliseconds. Zero is "no reset".
#[must_use]
pub fn resets_at_ms(value: &Value) -> Option<f64> {
    let seconds = crate::json::finite_number(value).filter(|seconds| *seconds >= 0.0)?;
    if seconds == 0.0 {
        return None;
    }
    Some(if seconds > 1e12 {
        seconds
    } else {
        seconds * 1000.0
    })
}

struct Parser<'a> {
    bytes: &'a [u8],
    at: usize,
}

/// A run of ASCII digits, as V8's tokenizer reads one: its length counts every digit,
/// leading zeros included, and its value is the first nine significant digits.
#[derive(Clone, Copy)]
struct Digits {
    value: i64,
    length: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn eat(&mut self, byte: u8) -> bool {
        if self.peek() == Some(byte) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn eat_any(&mut self, choices: &[u8]) -> Option<u8> {
        let byte = self.peek().filter(|byte| choices.contains(byte))?;
        self.at += 1;
        Some(byte)
    }

    fn digits(&mut self) -> Option<Digits> {
        let start = self.at;
        let mut value: i64 = 0;
        let mut significant = 0;
        while let Some(byte) = self.peek().filter(u8::is_ascii_digit) {
            if significant > 0 || byte != b'0' {
                if significant < 9 {
                    value = value * 10 + i64::from(byte - b'0');
                }
                significant += 1;
            }
            self.at += 1;
        }
        let length = self.at - start;
        (length > 0).then_some(Digits { value, length })
    }

    /// A run of exactly `length` digits, its value.
    fn fixed(&mut self, length: usize) -> Option<i64> {
        let digits = self.digits()?;
        (digits.length == length).then_some(digits.value)
    }

    fn at_end(&self) -> bool {
        self.at == self.bytes.len()
    }

    fn parse(mut self) -> Option<f64> {
        // The date: a four-digit year or a signed six-digit one, then optional month and day.
        let signed = self.eat_any(b"+-");
        let year = match signed {
            Some(sign) => {
                let year = self.fixed(6)?;
                if sign == b'-' && year == 0 {
                    return None;
                }
                if sign == b'-' { -year } else { year }
            }
            None => self.fixed(4)?,
        };
        let mut month = 1;
        let mut day = 1;
        let mut full_date = false;
        if self.eat(b'-') {
            month = self.fixed(2).filter(|m| (1..=12).contains(m))?;
            if self.eat(b'-') {
                day = self.fixed(2).filter(|d| (1..=31).contains(d))?;
                full_date = true;
            }
        }
        let days = days_from_civil(year, month, day);

        if self.at_end() {
            // Date-only forms are UTC.
            return clip(days as f64 * 86_400_000.0);
        }

        // The space form is the strict subset of V8's legacy path described above.
        let space = self.peek() == Some(b' ');
        if space && !(signed.is_none() && full_date && year >= 1000) {
            return None;
        }
        self.eat_any(if space { b" " } else { b"Tt" })?;

        let hour = self.fixed(2).filter(|h| (0..=24).contains(h))?;
        let at_24 = hour == 24;
        self.eat(b':').then_some(())?;
        let minute = self
            .fixed(2)
            .filter(|m| (0..=59).contains(m) && !(at_24 && *m > 0))?;
        let mut second = 0;
        let mut millis = 0;
        if self.eat(b':') {
            second = self
                .fixed(2)
                .filter(|s| (0..=59).contains(s) && !(at_24 && *s > 0))?;
            if self.eat(b'.') {
                let fraction = self.digits()?;
                if at_24 && fraction.value > 0 {
                    return None;
                }
                millis = read_milliseconds(fraction);
            }
        }

        // The zone. Without one the form is local time, which is refused (see above).
        let offset_minutes = match self.peek()? {
            b'Z' | b'z' => {
                self.at += 1;
                0
            }
            b'+' | b'-' => {
                let sign = if self.bytes[self.at] == b'+' { 1 } else { -1 };
                self.at += 1;
                let first = self.digits()?;
                let (hours, minutes) = match first.length {
                    4 => (first.value / 100, first.value % 100),
                    2 => {
                        self.eat(b':').then_some(())?;
                        (first.value, self.fixed(2)?)
                    }
                    _ => return None,
                };
                if !(0..=23).contains(&hours) || !(0..=59).contains(&minutes) {
                    return None;
                }
                sign * (hours * 60 + minutes)
            }
            _ => return None,
        };
        if !self.at_end() {
            return None;
        }

        let local = days * 86_400_000 + hour * 3_600_000 + minute * 60_000 + second * 1000 + millis;
        clip((local - offset_minutes * 60_000) as f64)
    }
}

/// V8's `ReadMilliseconds`: the first three digits of the fraction, by truncation.
fn read_milliseconds(fraction: Digits) -> i64 {
    let mut value = fraction.value;
    match fraction.length {
        1 => value * 100,
        2 => value * 10,
        3 => value,
        length => {
            let mut length = length.min(9);
            while length > 3 {
                value /= 10;
                length -= 1;
            }
            value
        }
    }
}

/// Days from 1970-01-01 to the first of `month` in `year`, plus `day - 1`; a day past the
/// month's end runs on into the next, as `MakeDay` does.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    // Howard Hinnant's algorithm, proleptic Gregorian, any year.
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468 + (day - 1)
}

fn clip(ms: f64) -> Option<f64> {
    (ms.abs() <= MAX_TIME_MS).then_some(ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn at(text: &str) -> Option<f64> {
        parse(text)
    }

    #[test]
    fn the_forms_the_writers_emit() {
        for (text, expected) in [
            ("2026-09-09T03:50:00.000Z", 1_788_925_800_000.0),
            ("2026-09-09T03:50:00Z", 1_788_925_800_000.0),
            ("2026-09-09T03:50Z", 1_788_925_800_000.0),
            ("2026-09-09T03:50:00.123456789Z", 1_788_925_800_123.0),
            ("2026-09-09T03:50:00+00:00", 1_788_925_800_000.0),
            ("2026-09-09T03:50:00+05:30", 1_788_906_000_000.0),
            ("2026-09-09T03:50:00-0800", 1_788_954_600_000.0),
            ("2026-09-09t03:50:00z", 1_788_925_800_000.0),
            ("2026-09-09 03:50:00.123456+00:00", 1_788_925_800_123.0),
            ("2026-09-09", 1_788_912_000_000.0),
            ("2026-09", 1_788_220_800_000.0),
            ("2026", 1_767_225_600_000.0),
            ("1969-12-31T23:59:59.999Z", -1.0),
        ] {
            assert_eq!(at(text), Some(expected), "{text}");
        }
    }

    #[test]
    fn v8s_quirks_are_kept() {
        assert_eq!(
            at("2026-09-09T03:50:00.9999999Z"),
            Some(1_788_925_800_999.0)
        );
        assert_eq!(
            at("2026-09-09T03:50:00.0001234567890Z"),
            Some(1_788_925_800_123.0)
        );
        assert_eq!(
            at("2026-09-09T03:50:00.000000000001Z"),
            Some(1_788_925_800_000.0)
        );
        assert_eq!(at("2026-02-30"), Some(1_772_409_600_000.0));
        assert_eq!(at("2026-09-09T24:00Z"), Some(1_788_998_400_000.0));
        assert_eq!(at("2026-09-09T24:00:00.0Z"), Some(1_788_998_400_000.0));
        assert_eq!(at("2026T03:50Z"), Some(1_767_239_400_000.0));
        assert_eq!(at("0049-01-01"), Some(-60_620_832_000_000.0));
    }

    #[test]
    fn leap_days_and_the_edges_of_time() {
        assert_eq!(at("2024-02-29"), Some(1_709_164_800_000.0));
        assert_eq!(
            at("2026-02-29"),
            Some(1_772_323_200_000.0),
            "overflows to March 1st"
        );
        assert_eq!(at("+275760-09-13T00:00:00Z"), Some(MAX_TIME_MS));
        assert_eq!(at("-271821-04-20T00:00:00Z"), Some(-MAX_TIME_MS));
        assert_eq!(at("+275760-09-13T00:00:00.001Z"), None);
        assert_eq!(at("-271821-04-19T23:59:59.999Z"), None);
        assert_eq!(at("-000001-01-01T00:00:00Z"), Some(-62_198_755_200_000.0));
        assert_eq!(at("-000000-01-01T00:00:00Z"), None);
    }

    #[test]
    fn invalid_fields_are_nan_as_in_v8() {
        for text in [
            "2026-13-01",
            "2026-00-10",
            "2026-01-00",
            "2026-01-32",
            "2026-09-09T24:00:01Z",
            "2026-09-09T24:00:00.001Z",
            "2026-09-09T23:60:00Z",
            "2026-09-09T23:59:60Z",
            "2026-09-09T25:00:00Z",
            "2026-09-09T03:50:00+24:00",
            "2026-09-09T03:50:00+2360",
            "2026-09-09T03:50:00+05",
            "2026-09-09T03:50:00.Z",
            "2026-09-09T3:50:00Z",
            "2026-9-9T03:50:00Z",
            "2026-09-09T03:50:00+00:00Z",
            "",
            "x",
            "1788800000000",
        ] {
            assert_eq!(at(text), None, "{text}");
        }
    }

    #[test]
    fn the_boundary_local_time_and_legacy_forms_are_refused() {
        // V8 reads every one of these as a time; the port deliberately does not.
        for text in [
            "2026-09-09T03:50:00",
            "2026-09-09 03:50:00",
            "Wed, 09 Sep 2026 03:50:00 GMT",
            "Sep 9 2026",
            "2026/09/09",
            "2026-09-09 3:50:00Z",
            "2026-09-09 03:50:00+05",
            "2026-09-09 03:50:00+24:00",
            "0099-01-01 00:00:00Z",
            "2026-09-09 03:50:00 Z",
            "2026-09-09 03:50:00Z ",
        ] {
            assert_eq!(at(text), None, "{text}");
        }
    }

    #[test]
    fn the_value_readers() {
        assert_eq!(parse_value(&json!("2026-09-09")), Some(1_788_912_000_000.0));
        assert_eq!(parse_value(&json!("")), None);
        assert_eq!(parse_value(&json!(1_788_912_000_000_i64)), None);
        let long = format!("2026-09-09T03:50:00.{}Z", "1".repeat(300));
        assert_eq!(parse_value(&json!(long)), Some(1_788_925_800_111.0));
        assert_eq!(
            parse_value_capped(&json!(long), 200),
            None,
            "the cut takes the Z"
        );
        assert_eq!(
            resets_at_ms(&json!(1_788_912_000)),
            Some(1_788_912_000_000.0)
        );
        assert_eq!(
            resets_at_ms(&json!(1_788_912_000_000_i64)),
            Some(1_788_912_000_000.0)
        );
        assert_eq!(resets_at_ms(&json!(0)), None);
        assert_eq!(resets_at_ms(&json!(-5)), None);
        assert_eq!(resets_at_ms(&json!("1788912000")), None);
    }
}
