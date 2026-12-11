//! Claude Code's project-directory name for a working directory. The port of
//! `packages/core/src/project-slug.ts`.
//!
//! The rule, as carried verbatim in Claude Code's shipped binary and reproduced on 68 of 68
//! real directories:
//!
//! ```text
//! k(e)  = e.replace(/[^a-zA-Z0-9]/g, "-")
//! kA(e) = k(e).length <= 200 ? k(e) : k(e).slice(0, 200) + "-" + Math.abs(f4(e)).toString(36)
//! f4(t) = for each code unit c: h = (h << 5) - h + c | 0
//! ```
//!
//! Every step is over **UTF-16 code units**: the regular expression has no `u` flag, so an
//! astral character is two units and becomes two dashes, the 200 cut counts units, and the
//! hash adds units. On Windows a forward slash is folded to a backslash first, because
//! Claude Code hashed the backslash form `process.cwd()` gave it; on a POSIX platform a
//! backslash is an ordinary file-name character and stays.

/// Length at which Claude Code truncates the slug and appends a hash.
pub const PROJECT_SLUG_MAX_LENGTH: usize = 200;

/// Which separator rule applies. Only Windows differs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    /// `/` is folded to `\` before hashing.
    Windows,
    /// Linux and macOS: a backslash is a file-name character.
    Posix,
}

impl Platform {
    /// The platform this build runs on.
    #[must_use]
    pub fn current() -> Self {
        if cfg!(windows) {
            Platform::Windows
        } else {
            Platform::Posix
        }
    }
}

fn source_units(cwd: &str, platform: Platform) -> Vec<u16> {
    cwd.encode_utf16()
        .map(|unit| {
            if platform == Platform::Windows && unit == u16::from(b'/') {
                u16::from(b'\\')
            } else {
                unit
            }
        })
        .collect()
}

fn hash_units(units: &[u16]) -> i32 {
    units.iter().fold(0i32, |hash, &unit| {
        hash.wrapping_shl(5)
            .wrapping_sub(hash)
            .wrapping_add(i32::from(unit))
    })
}

fn sanitize(units: &[u16]) -> String {
    units
        .iter()
        .map(|&unit| match u8::try_from(unit) {
            Ok(byte) if byte.is_ascii_alphanumeric() => char::from(byte),
            _ => '-',
        })
        .collect()
}

fn base36(mut value: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if value == 0 {
        return "0".to_owned();
    }
    let mut out = Vec::new();
    while value > 0 {
        out.push(DIGITS[(value % 36) as usize]);
        value /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// Claude Code's 32-bit string hash: `h = h * 31 + c`, wrapped to a signed 32-bit integer
/// on every step, over UTF-16 code units.
#[must_use]
pub fn project_slug_hash(value: &str) -> i32 {
    hash_units(&value.encode_utf16().collect::<Vec<_>>())
}

/// The `~/.claude/projects` directory name for a working directory.
#[must_use]
pub fn project_slug_for(cwd: &str, platform: Platform) -> String {
    let source = source_units(cwd, platform);
    let sanitized = sanitize(&source);
    // Sanitised output is ASCII, one byte per code unit, so a byte cut is a unit cut.
    if sanitized.len() <= PROJECT_SLUG_MAX_LENGTH {
        return sanitized;
    }
    let suffix = base36(i64::from(hash_units(&source)).unsigned_abs());
    format!("{}-{suffix}", &sanitized[..PROJECT_SLUG_MAX_LENGTH])
}

/// Whether a working directory is long enough to get the truncated form.
#[must_use]
pub fn project_slug_is_truncated(cwd: &str, platform: Platform) -> bool {
    source_units(cwd, platform).len() > PROJECT_SLUG_MAX_LENGTH
}

/// A label for a project directory, given only its slug: the home directory's own slug is
/// collapsed to `~`, and nothing else is guessed back.
#[must_use]
pub fn project_display_for(slug: &str, home: &str, platform: Platform) -> String {
    let home_slug = project_slug_for(home, platform);
    if home_slug.is_empty() {
        return slug.to_owned();
    }
    if slug == home_slug {
        return "~".to_owned();
    }
    match slug
        .strip_prefix(home_slug.as_str())
        .and_then(|rest| rest.strip_prefix('-'))
    {
        Some(rest) => format!("~/{rest}"),
        None => slug.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    //! `packages/core/test/project-slug.test.ts`. Its nine table rows each ran as their own
    //! `slug for …` test there; here they are one table test, counted by row.

    use super::*;

    struct Case {
        what: &'static str,
        cwd: &'static str,
        platform: Platform,
        slug: &'static str,
    }

    const CASES: &[Case] = &[
        Case {
            what: "a Windows drive letter and backslashes",
            cwd: "C:\\proj\\example",
            platform: Platform::Windows,
            slug: "C--proj-example",
        },
        Case {
            what: "the same directory spelled with forward slashes",
            cwd: "C:/proj/example",
            platform: Platform::Windows,
            slug: "C--proj-example",
        },
        Case {
            what: "a second drive letter, spaces in two segments",
            cwd: "D:\\Program Files\\proj demo",
            platform: Platform::Windows,
            slug: "D--Program-Files-proj-demo",
        },
        Case {
            what: "a UNC path",
            cwd: "\\\\server\\share\\proj",
            platform: Platform::Windows,
            slug: "--server-share-proj",
        },
        Case {
            what: "a POSIX absolute path",
            cwd: "/opt/proj/example",
            platform: Platform::Posix,
            slug: "-opt-proj-example",
        },
        Case {
            what: "a POSIX path with a space",
            cwd: "/var/www/my site",
            platform: Platform::Posix,
            slug: "-var-www-my-site",
        },
        Case {
            what: "non-ASCII characters inside the Basic Multilingual Plane",
            cwd: "C:\\proj\\\u{f6}l\u{e7}\u{fc}m",
            platform: Platform::Windows,
            slug: "C--proj--l--m",
        },
        Case {
            what: "an astral emoji, which costs two dashes",
            cwd: "C:\\proj\\\u{1F4CA} reports",
            platform: Platform::Windows,
            slug: "C--proj----reports",
        },
        Case {
            what: "the same emoji on a POSIX path",
            cwd: "/opt/proj/\u{1F4CA} reports",
            platform: Platform::Posix,
            slug: "-opt-proj----reports",
        },
    ];

    #[test]
    fn slug_for() {
        for case in CASES {
            assert_eq!(
                project_slug_for(case.cwd, case.platform),
                case.slug,
                "{}",
                case.what
            );
            assert!(
                !project_slug_is_truncated(case.cwd, case.platform),
                "{}",
                case.what
            );
        }
    }

    #[test]
    fn a_slug_holds_only_characters_legal_in_a_directory_name() {
        for case in CASES {
            let slug = project_slug_for(case.cwd, case.platform);
            assert!(
                slug.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
                "{slug}"
            );
        }
    }

    #[test]
    fn separators_are_interchangeable_below_the_length_limit_on_every_platform() {
        for platform in [Platform::Windows, Platform::Posix] {
            assert_eq!(
                project_slug_for("C:\\proj\\example", platform),
                project_slug_for("C:/proj/example", platform)
            );
        }
    }

    #[test]
    fn the_hash_matches_claude_code_a_32_bit_h_times_31_plus_c() {
        assert_eq!(project_slug_hash(""), 0);
        assert_eq!(project_slug_hash("a"), 97);
        assert_eq!(project_slug_hash("abc"), 96354);
        // The type is the bound: it wraps on every step rather than growing.
        let _wrapped: i32 = project_slug_hash(&"a".repeat(64));
    }

    fn long() -> String {
        format!("C:\\proj\\{}\\end", "segment".repeat(40))
    }

    #[test]
    fn past_200_characters_the_slug_is_truncated_and_hashed() {
        let long = long();
        assert!(long.len() > PROJECT_SLUG_MAX_LENGTH);
        assert!(project_slug_is_truncated(&long, Platform::Windows));
        let slug = project_slug_for(&long, Platform::Windows);
        let sanitized: String = long
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        assert_eq!(
            &slug[..PROJECT_SLUG_MAX_LENGTH],
            &sanitized[..PROJECT_SLUG_MAX_LENGTH]
        );
        assert_eq!(&slug[PROJECT_SLUG_MAX_LENGTH..], "-gtr0pl");
    }

    #[test]
    fn past_the_limit_the_platform_decides_what_a_backslash_is() {
        let long = long();
        let forward = long.replace('\\', "/");
        assert_eq!(
            project_slug_for(&forward, Platform::Windows),
            project_slug_for(&long, Platform::Windows)
        );
        assert_ne!(
            project_slug_for(&forward, Platform::Posix),
            project_slug_for(&long, Platform::Posix)
        );
    }

    #[test]
    fn the_real_project_directories_on_this_machine_have_slug_shaped_names() {
        // Machine-local, like the original: skipped where Claude Code never ran. Only
        // names are listed; nothing inside a directory is read.
        let Some(env) = crate::paths::PathEnv::from_process() else {
            return;
        };
        let projects = crate::paths::projects_dir_path(&env);
        let Ok(entries) = std::fs::read_dir(&projects) else {
            return;
        };
        let shape = regex::Regex::new(r"^[A-Za-z0-9-]+(?:\.[0-9a-f]{16})?$").unwrap();
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                let name = entry.file_name().to_string_lossy().into_owned();
                assert!(shape.is_match(&name), "{name} is not shaped like a slug");
            }
        }
    }

    #[test]
    fn the_hash_suffix_handles_the_most_negative_hash() {
        // `Math.abs(-2147483648).toString(36)`.
        assert_eq!(base36(i64::from(i32::MIN).unsigned_abs()), "zik0zk");
        assert_eq!(base36(0), "0");
    }

    #[test]
    fn the_display_label_collapses_the_home_slug_and_nothing_else() {
        let home = "C:\\Users\\example";
        assert_eq!(
            project_display_for("C--Users-example", home, Platform::Windows),
            "~"
        );
        assert_eq!(
            project_display_for("C--Users-example-proj-nazar", home, Platform::Windows),
            "~/proj-nazar"
        );
        assert_eq!(
            project_display_for("C--Users-example2", home, Platform::Windows),
            "C--Users-example2"
        );
        assert_eq!(project_display_for("x", "", Platform::Windows), "x");
    }
}
