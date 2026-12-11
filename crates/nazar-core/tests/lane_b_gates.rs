//! The crate's two static gates, extended to lane B's modules.
//!
//! `tests/no_writes.rs` and `tests/pinned_paths.rs` walk every source under `src/`; this
//! makes sure that walk reaches the five modules lane B added, and pins the one path shape
//! they name that is not home-relative: a project's own settings files, `<cwd>/.claude/…`,
//! which `docs/pinned-internal-formats.md` lists like every other file Nazar reads. It also
//! holds the two "listed, never opened" rules to the source: the capture reader skips
//! `chain.json` by name, and no lane-B module names Codex's credential file.

mod support;

use std::path::Path;

use regex::Regex;

const LANE_B: [&str; 5] = [
    "codex_rollout.rs",
    "limits_file.rs",
    "project_settings.rs",
    "quota.rs",
    "statusline_captures.rs",
];

fn lane_b_sources() -> Vec<(String, String)> {
    support::rust_sources(&support::src_dir())
        .into_iter()
        .filter_map(|(path, text)| {
            let name = path.file_name()?.to_string_lossy().into_owned();
            LANE_B.contains(&name.as_str()).then_some((name, text))
        })
        .collect()
}

#[test]
fn the_static_gates_walk_every_lane_b_module() {
    let names: Vec<String> = lane_b_sources().into_iter().map(|(name, _)| name).collect();
    assert_eq!(names.len(), LANE_B.len(), "walked: {names:?}");
}

#[test]
fn every_project_settings_path_lane_b_names_is_pinned() {
    let doc = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/pinned-internal-formats.md"),
    )
    .unwrap();
    let literal = Regex::new(r#""(<cwd>/\.claude/[^"]*)""#).unwrap();
    let mut seen = 0;
    for (name, text) in lane_b_sources() {
        for captures in literal.captures_iter(&text) {
            seen += 1;
            let path = &captures[1];
            assert!(
                doc.contains(&format!("`{path}`")),
                "{name}: {path} is read but not pinned"
            );
        }
    }
    assert_eq!(seen, 2, "settings.json and settings.local.json");
}

#[test]
fn listed_never_opened_holds_in_the_source() {
    for (name, text) in lane_b_sources() {
        // The shipped code: not the unit tests, which name `auth.json` to prove it is no
        // rollout, and not the comments, which say what was left out.
        let text: String = text
            .split("#[cfg(test)]")
            .next()
            .unwrap_or_default()
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !text.contains("CODEX_AUTH_FILE") && !text.contains("auth.json\""),
            "{name} names Codex's credential file"
        );
        assert!(
            !text.contains("settings.json.nazar-bak") && !text.contains("CLAUDE_USER_SETTINGS"),
            "{name} reaches for doctor's user-level settings"
        );
    }
    let captures = lane_b_sources()
        .into_iter()
        .find(|(name, _)| name == "statusline_captures.rs")
        .unwrap()
        .1;
    assert!(captures.contains(r#"pub const NOT_A_CAPTURE: [&str; 1] = ["chain.json"];"#));
}
