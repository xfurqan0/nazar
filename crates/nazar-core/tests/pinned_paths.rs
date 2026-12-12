//! Every home-relative path this crate names is documented (the check
//! `packages/core/test/pinned-paths.test.ts` made while the TypeScript engine existed).
//!
//! A string literal in `src/` that starts with `~/.claude`, `~/.nazar` or `~/.codex` must
//! appear inside some backticked span of `docs/pinned-internal-formats.md` (by substring,
//! as the TypeScript gate matched). Code that names an unlisted path fails here, so adding
//! a path means adding its row to that page first.

mod support;

use std::path::Path;

use regex::Regex;

fn pinned_spans() -> Vec<String> {
    let doc = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/pinned-internal-formats.md");
    let text = std::fs::read_to_string(doc).expect("docs/pinned-internal-formats.md");
    Regex::new(r"`([^`]+)`")
        .unwrap()
        .captures_iter(&text)
        .map(|captures| captures[1].to_owned())
        .collect()
}

fn source_literals() -> Vec<(String, String)> {
    let literal = Regex::new(r#""(~/\.(?:claude|nazar|codex)[^"]*)""#).unwrap();
    let mut out = Vec::new();
    for (path, text) in support::rust_sources(&support::src_dir()) {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        for captures in literal.captures_iter(&text) {
            out.push((name.clone(), captures[1].to_owned()));
        }
    }
    out
}

#[test]
fn the_crate_names_its_paths_as_literals() {
    // The gate is only as good as the literals it can see.
    let literals = source_literals();
    for expected in [
        "~/.claude/sessions",
        "~/.nazar/limits.json",
        "~/.codex/sessions",
    ] {
        assert!(
            literals.iter().any(|(_, literal)| literal == expected),
            "{expected} is not declared as a literal"
        );
    }
}

#[test]
fn every_path_literal_is_in_the_pinned_formats_page() {
    let spans = pinned_spans();
    let missing: Vec<String> = source_literals()
        .into_iter()
        .filter(|(_, literal)| !spans.iter().any(|span| span.contains(literal.as_str())))
        .map(|(file, literal)| format!("{file}: {literal}"))
        .collect();
    assert!(
        missing.is_empty(),
        "paths read but not pinned in docs/pinned-internal-formats.md:\n{}",
        missing.join("\n")
    );
}
