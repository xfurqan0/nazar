//! The few words the shell draws, out of the file the canvas reads.
//!
//! The tray menu, its tooltip, the question asked before an agent ends and the panes page's
//! Close all are the text this application puts on screen outside the canvas, and like the
//! canvas's they come from `packages/ui/strings.json`, compiled in with `include_str!` and
//! looked up with the same `{placeholder}` rule `packages/ui/src/strings.ts` uses. The
//! application is English only; the file is that English.
//!
//! **Every value in the file must be a string.** [`strings`] asks serde for a
//! `BTreeMap<String, String>`; a file with one nested object in it would not parse, and the
//! shell would draw its keys rather than fail to start. `packages/ui/test/strings.test.ts`
//! fails on a non-string value, and a test here fails if the file does not parse.

use std::collections::BTreeMap;
use std::sync::OnceLock;

/// The words, as shipped.
const STRINGS: &str = include_str!("../../../packages/ui/strings.json");

/// The words, parsed once.
#[derive(Debug)]
pub struct Strings {
    messages: BTreeMap<String, String>,
}

/// The shell's words, read once.
pub fn strings() -> &'static Strings {
    static STRINGS_PARSED: OnceLock<Strings> = OnceLock::new();
    STRINGS_PARSED.get_or_init(|| Strings {
        messages: serde_json::from_str(STRINGS).unwrap_or_default(),
    })
}

impl Strings {
    /// The message for a key, with the placeholders filled in. A key nobody wrote shows up
    /// as itself — `tray.quit` in the menu — instead of as a gap.
    #[must_use]
    pub fn format(&self, key: &str, params: &[(&str, &str)]) -> String {
        let template = self.messages.get(key).map_or(key, String::as_str);
        interpolate(template, params)
    }

    /// The message for a key that has no placeholders.
    #[must_use]
    pub fn text(&self, key: &str) -> String {
        self.format(key, &[])
    }
}

/// Replace `{name}` with the value given for `name`. A placeholder with no value is left as
/// written rather than blanked — the same rule as `src/strings.ts`.
#[must_use]
fn interpolate(template: &str, params: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        let Some(end) = rest[start..].find('}').map(|at| start + at) else {
            break;
        };
        let name = &rest[start + 1..end];
        out.push_str(&rest[..start]);
        match params.iter().find(|(key, _)| *key == name) {
            Some((_, value)) => out.push_str(value),
            None => out.push_str(&rest[start..=end]),
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_placeholder_is_filled_and_an_unknown_one_is_left_alone() {
        assert_eq!(
            interpolate("{a} and {b}", &[("a", "1"), ("b", "2")]),
            "1 and 2"
        );
        assert_eq!(
            interpolate("{a} and {b}", &[("a", "1")]),
            "1 and {b}",
            "a missing value must be visible, not silently blank"
        );
        assert_eq!(interpolate("nothing to fill", &[]), "nothing to fill");
        assert_eq!(interpolate("{unclosed", &[]), "{unclosed");
    }

    #[test]
    fn the_file_parses_and_answers_in_english() {
        assert!(
            serde_json::from_str::<BTreeMap<String, String>>(STRINGS).is_ok(),
            "strings.json is not a flat map of strings"
        );
        assert_eq!(strings().text("tray.quit"), "Quit");
        assert_eq!(strings().text("nothing.like.this"), "nothing.like.this");
    }

    #[test]
    fn every_key_the_shell_draws_is_in_the_file() {
        // Read out of this crate's own sources, so a new `strings.text(…)` is covered
        // the moment it is written rather than the next time somebody remembers.
        let source_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut keys: Vec<String> = Vec::new();
        for entry in std::fs::read_dir(&source_dir).expect("the crate has a src directory") {
            let path = entry.expect("a readable entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            for marker in [".text(\"", ".format(\n                \"", ".format(\""] {
                let mut rest = text.as_str();
                while let Some(at) = rest.find(marker) {
                    rest = &rest[at + marker.len()..];
                    if let Some(end) = rest.find('"') {
                        keys.push(rest[..end].to_owned());
                    }
                }
            }
        }
        keys.retain(|key| key != "nothing.like.this" && key.contains('.'));
        keys.sort();
        keys.dedup();
        assert!(
            keys.len() >= 4,
            "the scan found only {} keys, so it has stopped working: {keys:?}",
            keys.len()
        );
        for key in &keys {
            assert!(
                strings().messages.contains_key(key),
                "the shell draws {key}, which strings.json does not define"
            );
        }
    }
}
