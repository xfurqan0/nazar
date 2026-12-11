//! The crate's static gates, as they apply to lane A's modules.
//!
//! `tests/no_writes.rs` and `tests/pinned_paths.rs` walk every source under `src/`, so they
//! cover these modules by construction; the first test here proves the walk sees them, so a
//! module moved out of reach of the walk fails loudly. The other two pin what is particular
//! to lane A: exactly one module may start a process (the `claude agents --json` gate), and
//! no lane A module spells a configuration path of its own — every directory it reads comes
//! in from the caller, resolved by `paths`.

mod support;

use regex::Regex;

const LANE_A: [&str; 9] = [
    "session_file.rs",
    "claude_agents.rs",
    "session_registry.rs",
    "transcript_extract.rs",
    "transcript_stats.rs",
    "subagent_meta.rs",
    "agent_tree.rs",
    "session_tree.rs",
    "history.rs",
];

fn code_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
}

#[test]
fn the_gates_walk_every_lane_a_module() {
    let sources = support::rust_sources(&support::src_dir());
    for module in LANE_A {
        assert!(
            sources
                .iter()
                .any(|(path, _)| path.file_name().is_some_and(|name| name == module)),
            "{module} is not among the sources the gates read"
        );
    }
}

#[test]
fn only_the_agents_runner_starts_a_process() {
    let spawn = Regex::new(r"\bCommand::new\b|\bprocess::Command\b|\.spawn\(\)").unwrap();
    let mut found = Vec::new();
    for (path, text) in support::rust_sources(&support::src_dir()) {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name == "claude_agents.rs" {
            continue;
        }
        for line in code_lines(&text) {
            if spawn.is_match(line) {
                found.push(format!("{name}: {}", line.trim()));
            }
        }
    }
    assert!(
        found.is_empty(),
        "only claude_agents.rs may start a process:\n{}",
        found.join("\n")
    );
}

#[test]
fn no_lane_a_module_spells_a_configuration_path_of_its_own() {
    let literal =
        Regex::new(r#""[^"]*(\.claude|\.nazar|\.codex|sessions/|projects/)[^"]*""#).unwrap();
    let mut found = Vec::new();
    for (path, text) in support::rust_sources(&support::src_dir()) {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !LANE_A.contains(&name.as_str()) {
            continue;
        }
        // Unit tests inside a module may name fixtures; the reader code above them may not.
        let reader = text.split("#[cfg(test)]").next().unwrap_or_default();
        for line in code_lines(reader) {
            if literal.is_match(line) {
                found.push(format!("{name}: {}", line.trim()));
            }
        }
    }
    assert!(
        found.is_empty(),
        "paths come from `paths`, not from a literal:\n{}",
        found.join("\n")
    );
}
