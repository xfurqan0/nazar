//! The last gate before anything reaches the canvas: secret masking, home collapse and a
//! length cut. The port of `packages/server/src/redact.ts`.
//!
//! Three rules, in this order:
//!
//! 1. **Mask before truncating.** Truncating first can leave the readable head of a token
//!    on screen; masking first cannot.
//! 2. **Collapse the home directory to `~`.** The user name is the single most common
//!    accidental disclosure in a shared screenshot.
//! 3. **Keep the first 80 characters** and mark the cut with one ellipsis.
//!
//! ## Where the port had to be careful
//!
//! - **Lengths are UTF-16 code units**, as `string.length` was ([`crate::js`]).
//! - **`\b` is ASCII.** JavaScript's word boundary only knows `[A-Za-z0-9_]`; the `regex`
//!   crate's default `\b` is Unicode, which would stop `ésk-ant-…` from being masked. Every
//!   boundary here is `(?-u:\b)`.
//! - **`\s` is JavaScript's set** ([`crate::js::JS_WHITESPACE_CLASS`]), not the `regex`
//!   crate's, which differ on U+0085 and U+FEFF.
//! - **Case-insensitive means ASCII.** A non-Unicode JavaScript `/i` canonicalises through
//!   `toUpperCase` and refuses to map a non-ASCII character onto an ASCII one, so `ſ` does
//!   not match `s` and the Kelvin sign does not match `k`. The `regex` crate's `(?i)` would
//!   match both; these patterns use `(?i-u:…)` around their ASCII parts.
//! - **Order matters.** The patterns run in sequence, each over the previous one's output.
//!   The prose variant swaps exactly one of them, found by an explicit marker rather than
//!   by searching the pattern source for `passwd`.
//! - **The home match ignores case on both separators**, through JavaScript's
//!   `toLowerCase`, including its one quirk: lowercasing `İ` lengthens a string, and the
//!   prose collapse finds the match in the lowered string but cuts the original at that
//!   index. That is reproduced, because the output must be the same; see
//!   [`collapse_home_anywhere`] for the one input on which the original never returns.

use std::sync::LazyLock;

use regex::{Captures, Regex};

use crate::js;

/// Characters kept from a path or a name before the ellipsis.
pub const REDACTION_HEAD: usize = 80;

/// What a matched secret is replaced with.
pub const SECRET_MASK: &str = "[redacted]";

/// How one pattern's match is replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A literal token shape: the whole match becomes the mask.
    Literal,
    /// The loose keyword rule, which the prose variant swaps out.
    Keyword,
    /// `scheme://user:pass@`: the scheme survives.
    Url,
}

struct SecretPattern {
    regex: Regex,
    kind: Kind,
}

fn compile(source: &str) -> Regex {
    // The sources are constants in this file; a failure is a bug caught by every test.
    Regex::new(source).unwrap_or_else(|error| panic!("bad redaction pattern {source}: {error}"))
}

/// The secret patterns, in the TypeScript's order.
static SECRET_PATTERNS: LazyLock<Vec<SecretPattern>> = LazyLock::new(|| {
    let s = js::JS_WHITESPACE_CLASS;
    let literal = |source: &str| SecretPattern {
        regex: compile(source),
        kind: Kind::Literal,
    };
    vec![
        // Vendor-prefixed keys: Anthropic, OpenAI, GitHub, Slack, Google, AWS.
        literal(r"(?-u:\b)sk-ant-[A-Za-z0-9_-]{8,}"),
        literal(r"(?-u:\b)sk-(?:proj-|live-|test-)?[A-Za-z0-9_-]{16,}"),
        literal(r"(?-u:\b)(?:gh[pousr]|github_pat)_[A-Za-z0-9_]{16,}"),
        literal(r"(?-u:\b)xox[abprs]-[A-Za-z0-9-]{8,}"),
        literal(r"(?-u:\b)AIza[A-Za-z0-9_-]{16,}"),
        literal(r"(?-u:\b)AKIA[0-9A-Z]{12,}"),
        // `--token=abc`, `API_KEY: abc`, `--password "abc"`, `?access_token=abc`. The
        // separator may be whitespace, which over-masks "password rotation" — the safe
        // direction for a value nobody needs to read.
        SecretPattern {
            regex: compile(&format!(
                r#"(?i-u:[a-z0-9_]*(?:api[_-]?key|secret|token|password|passwd|pwd|credential|auth))(?-u:\b)(?:[{s}]*[:=][{s}]*|[{s}]+)(?:"[^"]*"|'[^']*'|[^{s}&"']+)"#
            )),
            kind: Kind::Keyword,
        },
        // `Authorization: Bearer abc` and bare bearer tokens.
        literal(&format!(
            r"(?-u:\b)(?i-u:bearer)[{s}]+(?i-u:[a-z0-9._~+/=-]){{8,}}"
        )),
        // A JWT: three dot-separated base64url runs starting with a JSON header.
        literal(r"(?-u:\b)eyJ[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}"),
        // `https://user:pass@host`.
        SecretPattern {
            regex: compile(&format!(
                r"(?-u:\b)((?i-u:[a-z][a-z0-9+.-]*)://)[^{s}/:@]+:[^{s}/@]+@"
            )),
            kind: Kind::Url,
        },
    ]
});

/// The assignment-only form of the keyword rule, for prose (N-WP15a): an actual `:` or
/// `=` between the keyword and the value, so "the token rotation" survives and
/// `token=abc` does not.
static PROSE_ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    let s = js::JS_WHITESPACE_CLASS;
    compile(&format!(
        r#"(?i-u:[a-z0-9_]*(?:api[_-]?key|secret|token|password|passwd|pwd|credential|auth))(?-u:\b)[{s}]*[:=][{s}]*(?:"[^"]*"|'[^']*'|[^{s}&"']+)"#
    ))
});

/// Replace anything credential-shaped with [`SECRET_MASK`]. The URL rule keeps its scheme
/// so the result still reads as a URL. `prose` swaps the one heuristic rule for
/// [`PROSE_ASSIGNMENT`]'s stricter form.
#[must_use]
pub fn redact_secrets(value: &str, prose: bool) -> String {
    let mut out = value.to_owned();
    for pattern in SECRET_PATTERNS.iter() {
        let regex = if prose && pattern.kind == Kind::Keyword {
            &*PROSE_ASSIGNMENT
        } else {
            &pattern.regex
        };
        if !regex.is_match(&out) {
            continue;
        }
        out = regex
            .replace_all(&out, |captures: &Captures<'_>| match pattern.kind {
                Kind::Url => format!(
                    "{}{SECRET_MASK}@",
                    captures.get(1).map_or("", |m| m.as_str())
                ),
                Kind::Literal | Kind::Keyword => SECRET_MASK.to_owned(),
            })
            .into_owned();
    }
    out
}

/// What [`redact`] is asked to do. The default is a path: home at the front only, an
/// 80-unit head, the loose keyword rule.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RedactOptions {
    /// Home directory collapsed to `~`. `None` means this process's home
    /// ([`crate::paths::home_dir`]); `Some("")` means none at all.
    pub home: Option<String>,
    /// Code units kept before the ellipsis. Defaults to [`REDACTION_HEAD`].
    pub head: Option<usize>,
    /// The value is a sentence somebody typed, not a path: the stricter keyword rule, and
    /// the home collapsed wherever it appears.
    pub prose: bool,
}

/// Both separators, so a Windows path is collapsed whichever way it is written.
fn home_variants(home: &str) -> Vec<Vec<u16>> {
    let trimmed = home.trim_end_matches(['\\', '/']);
    if trimmed.is_empty() {
        return Vec::new();
    }
    let forward = trimmed.replace('\\', "/");
    let backward = trimmed.replace('/', "\\");
    if forward == backward {
        vec![js::to_units(trimmed)]
    } else {
        vec![js::to_units(&backward), js::to_units(&forward)]
    }
}

fn collapse_home_units(value: Vec<u16>, home: &str) -> Vec<u16> {
    const SLASH: u16 = b'/' as u16;
    const BACKSLASH: u16 = b'\\' as u16;
    for variant in home_variants(home) {
        if value.len() < variant.len() {
            continue;
        }
        if js::to_lower_units(&value[..variant.len()]) != js::to_lower_units(&variant) {
            continue;
        }
        let rest = &value[variant.len()..];
        if rest.is_empty() {
            return vec![u16::from(b'~')];
        }
        if rest[0] == SLASH || rest[0] == BACKSLASH {
            let mut out = Vec::with_capacity(rest.len() + 1);
            out.push(u16::from(b'~'));
            out.extend_from_slice(rest);
            return out;
        }
    }
    value
}

/// Replace a **leading** home directory with `~`, on either separator, ignoring case. The
/// home must be followed by a separator or by the end of the value.
#[must_use]
pub fn collapse_home(value: &str, home: &str) -> String {
    js::from_units(&collapse_home_units(js::to_units(value), home))
}

fn collapse_home_anywhere_units(value: Vec<u16>, home: &str) -> Vec<u16> {
    let mut out = value;
    for variant in home_variants(home) {
        let lowered = js::to_lower_units(&variant);
        // The original loops until the lowered string no longer contains the home. That
        // loop never ends when lowercasing lengthened the text before a match by at least
        // the home's own length (enough `İ`s in front of it): the index found in the
        // lowered string then points past the match in the original, the cut removes text
        // after it, and the string reaches a fixed point that still contains the home. The
        // port stops at that fixed point, which is the answer the original would give if it
        // returned; the bound below is a second guard that no input should reach.
        let mut rounds = 0usize;
        let bound = out.len() + 16;
        while let Some(at) = js::index_of_units(&js::to_lower_units(&out), &lowered, 0) {
            // `slice` clamps: an index past the end is the end.
            let cut = at.min(out.len());
            let resume = (at + variant.len()).min(out.len());
            let mut next = Vec::with_capacity(out.len());
            next.extend_from_slice(&out[..cut]);
            next.push(u16::from(b'~'));
            next.extend_from_slice(&out[resume..]);
            rounds += 1;
            if next == out || rounds > bound {
                break;
            }
            out = next;
        }
    }
    out
}

/// The same collapse, but **wherever** the home directory appears (prose). Case-insensitive
/// and on both separators.
///
/// One divergence from the TypeScript, on purpose: on an input where enough `İ`s precede a
/// home directory, `collapseHomeAnywhere` loops forever. This returns the fixed point that
/// loop is stuck on. On every input where the original returns, the two agree.
#[must_use]
pub fn collapse_home_anywhere(value: &str, home: &str) -> String {
    js::from_units(&collapse_home_anywhere_units(js::to_units(value), home))
}

/// Mask, collapse, then cut to the first `head` code units and mark the cut.
#[must_use]
pub fn redact(value: &str, options: &RedactOptions) -> String {
    let head = options.head.unwrap_or(REDACTION_HEAD);
    let home = match &options.home {
        Some(home) => home.clone(),
        None => crate::paths::home_dir()
            .map(|home| home.to_string_lossy().into_owned())
            .unwrap_or_default(),
    };
    let swept = js::to_units(&redact_secrets(value, options.prose));
    let masked = if options.prose {
        collapse_home_anywhere_units(swept, &home)
    } else {
        collapse_home_units(swept, &home)
    };
    if masked.len() <= head {
        return js::from_units(&masked);
    }
    let mut out = js::from_units(&masked[..head]);
    out.push('…');
    out
}

/// [`redact`] over an optional field: `None` in, `None` out, so a caller never invents an
/// empty string for an absent value.
#[must_use]
pub fn redact_opt(value: Option<&str>, options: &RedactOptions) -> Option<String> {
    value.map(|value| redact(value, options))
}

#[cfg(test)]
mod tests {
    //! `packages/server/test/redact.test.ts`, test for test, under the same names.

    use super::*;

    const HOME: &str = "C:\\Users\\example";

    fn with_home() -> RedactOptions {
        RedactOptions {
            home: Some(HOME.to_owned()),
            ..RedactOptions::default()
        }
    }

    #[test]
    fn a_path_is_cut_to_the_first_80_characters_and_marked() {
        let long = format!("C:/proj/{}", "a".repeat(200));
        let out = redact(&long, &with_home());
        assert_eq!(js::len16(&out), REDACTION_HEAD + 1);
        assert!(out.ends_with('…'));
        assert!(out.starts_with("C:/proj/aaa"));
    }

    #[test]
    fn a_short_path_comes_back_untouched() {
        assert_eq!(redact("C:/proj/nazar", &with_home()), "C:/proj/nazar");
    }

    #[test]
    fn the_home_directory_collapses_to_a_tilde_on_either_separator() {
        assert_eq!(
            collapse_home("C:\\Users\\example\\proj\\nazar", HOME),
            "~\\proj\\nazar"
        );
        assert_eq!(
            collapse_home("C:/Users/example/proj/nazar", HOME),
            "~/proj/nazar"
        );
        assert_eq!(collapse_home("C:\\Users\\example", HOME), "~");
        assert_eq!(collapse_home("/home/example/x", "/home/example"), "~/x");
    }

    #[test]
    fn a_directory_that_merely_starts_with_the_same_letters_is_not_collapsed() {
        assert_eq!(
            collapse_home("C:\\Users\\example2\\proj", HOME),
            "C:\\Users\\example2\\proj"
        );
    }

    #[test]
    fn the_home_match_ignores_case_because_windows_does() {
        assert_eq!(collapse_home("c:\\users\\EXAMPLE\\proj", HOME), "~\\proj");
    }

    #[test]
    fn vendor_prefixed_keys_are_masked() {
        for secret in [
            "sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAA",
            "sk-proj-BBBBBBBBBBBBBBBBBBBBBBBBBBBB",
            "ghp_CCCCCCCCCCCCCCCCCCCCCCCCCCCCCC",
            "github_pat_DDDDDDDDDDDDDDDDDDDDDD",
            "xoxb-111111111111-EEEEEEEEEEEE",
            "AIzaFFFFFFFFFFFFFFFFFFFFFFFF",
            "AKIAGGGGGGGGGGGGGGGG",
        ] {
            let out = redact_secrets(&format!("run --key {secret} now"), false);
            assert!(out.contains(SECRET_MASK), "{secret} was not masked");
            assert!(!out.contains(secret), "{secret} survived");
        }
    }

    #[test]
    fn a_secret_shaped_assignment_is_masked_whatever_the_quoting() {
        for line in [
            "export API_KEY=hunter2hunter2",
            "psql --password \"hunter2 hunter2\"",
            "curl -H 'token: abc123def456'",
            "GET /x?access_token=abc123def456",
            "SECRET = abc123def456",
        ] {
            let out = redact_secrets(line, false);
            assert!(out.contains(SECRET_MASK), "not masked: {line}");
            assert!(!out.contains("hunter2"), "not masked: {line}");
            assert!(!out.contains("abc123def456"), "not masked: {line}");
        }
    }

    #[test]
    fn bearer_tokens_jwts_and_credentials_in_a_url_are_masked() {
        assert!(
            !redact_secrets("Authorization: Bearer abcdefghijklmnop", false)
                .contains("abcdefghijklmnop")
        );
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.dBjftJeZ4CVPmB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert!(!redact_secrets(&format!("token {jwt}"), false).contains(jwt));

        let url = redact_secrets("https://user:s3cr3tpass@example.invalid/repo.git", false);
        assert!(
            url.starts_with("https://"),
            "the scheme survives so it still reads as a URL"
        );
        assert!(!url.contains("s3cr3tpass"));
    }

    #[test]
    fn masking_happens_before_truncation_so_no_head_of_a_token_survives() {
        let line = format!(
            "C:/very/long/path/that/goes/on/and/on/and/on/x --token=SUPERSECRETVALUE{}",
            "z".repeat(60)
        );
        let out = redact(&line, &with_home());
        assert!(!out.contains("SUPERSECRET"), "truncated head leaked: {out}");
    }

    #[test]
    fn things_that_only_look_random_are_left_alone() {
        for keep in [
            "C:/proj/nazar",
            "00000000-0000-4000-8000-000000000001",
            "agent-a0000000000000001",
            "toolu_000000000000000000000001",
            "claude-opus-5[1m]",
            "token-counter",
        ] {
            assert_eq!(redact_secrets(keep, false), keep, "{keep} was mangled");
        }
    }

    #[test]
    fn undefined_survives_as_undefined_rather_than_becoming_an_empty_string() {
        assert_eq!(redact_opt(None, &RedactOptions::default()), None);
    }

    // Beyond the TypeScript suite: the dialect differences the port has to hold.

    #[test]
    fn the_word_boundary_is_ascii_as_in_javascript() {
        // `é` is not a JavaScript word character, so a key glued to it is still masked.
        let out = redact_secrets("ésk-ant-AAAAAAAAAAAA", false);
        assert_eq!(out, "é[redacted]");
        // And a key glued to an ASCII letter is not, exactly as before.
        assert_eq!(
            redact_secrets("xsk-ant-AAAAAAAAAAAA", false),
            "xsk-ant-AAAAAAAAAAAA"
        );
    }

    #[test]
    fn case_insensitivity_is_ascii_only() {
        // `ſ` (long s) and the Kelvin sign fold to `s` and `k` under Unicode rules and not
        // under JavaScript's non-Unicode `/i`.
        assert_eq!(redact_secrets("ſecret=abc", false), "ſecret=abc");
        assert_eq!(
            redact_secrets("to\u{212A}en=abc", false),
            "to\u{212A}en=abc"
        );
        assert_eq!(redact_secrets("SeCrEt=abc", false), SECRET_MASK);
    }

    #[test]
    fn whitespace_is_javascripts_set() {
        // NEL is not JavaScript whitespace: no separator, so no keyword match.
        assert_eq!(redact_secrets("token\u{85}abc", false), "token\u{85}abc");
        // The byte-order mark is.
        assert_eq!(redact_secrets("token\u{FEFF}abc", false), SECRET_MASK);
    }

    #[test]
    fn prose_keeps_a_sentence_and_still_masks_an_assignment() {
        assert_eq!(
            redact_secrets("rotate the auth keys", true),
            "rotate the auth keys"
        );
        assert_eq!(
            redact_secrets("rotate the auth keys", false),
            "rotate the [redacted]"
        );
        assert_eq!(
            redact_secrets("set token=abc now", true),
            "set [redacted] now"
        );
    }

    #[test]
    fn prose_collapses_the_home_anywhere() {
        let options = RedactOptions {
            home: Some(HOME.to_owned()),
            head: Some(300),
            prose: true,
        };
        assert_eq!(
            redact("look at c:/users/Example/proj again", &options),
            "look at ~/proj again"
        );
    }

    #[test]
    fn the_lowercasing_quirk_is_reproduced_and_cannot_hang() {
        // What the TypeScript returns for one `İ` in front of a home.
        assert_eq!(
            collapse_home_anywhere("\u{130} C:\\Users\\xy\\proj", "C:\\Users\\xy"),
            "\u{130} C~proj"
        );
        // Where it never returns, this stops at the fixed point.
        let stuck = format!("{}C:\\Users\\xy\\p", "\u{130}".repeat(20));
        let out = collapse_home_anywhere(&stuck, "C:\\Users\\xy");
        assert!(out.ends_with('~'));
    }

    #[test]
    fn a_cut_through_a_surrogate_pair_leaves_one_replacement_unit() {
        let value = format!("{}\u{1F4CA}", "a".repeat(79));
        let out = redact(&value, &with_home());
        assert_eq!(out, format!("{}\u{FFFD}…", "a".repeat(79)));
    }
}
