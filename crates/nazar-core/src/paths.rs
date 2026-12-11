//! Every directory Nazar reads, resolved from the environment and the home directory. The
//! port of `packages/core/src/paths.ts`.
//!
//! The constants are the home-relative literals `docs/pinned-internal-formats.md` lists;
//! `tests/pinned_paths.rs` fails when a `~/.claude`, `~/.nazar` or `~/.codex` literal in
//! this crate's sources is missing from that page. Adding a path means adding a row there
//! first.
//!
//! The environment is injected as a [`PathEnv`] rather than read inside each function, so
//! a test can point every root at a temporary directory without touching the process
//! environment. One difference from Node's `path.join`, which also normalised `..` and
//! doubled separators: `PathBuf::join` appends as written. Both name the same file; these
//! paths are opened, never shown, so the spelling is not observable.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

/// Directory Claude Code keeps one JSON file per live session in.
pub const CLAUDE_SESSIONS_DIR: &str = "~/.claude/sessions";
/// One live session, named after its process id.
pub const CLAUDE_SESSION_FILE: &str = "~/.claude/sessions/<pid>.json";
/// Credential material next to the session files. Never opened.
pub const CLAUDE_SESSION_KEY_FILE: &str = "~/.claude/sessions/<pid>.<hash>.key";
/// Root of the per-project transcript store.
pub const CLAUDE_PROJECTS_DIR: &str = "~/.claude/projects";
/// Per-project directory whose name is the slug [`crate::project_slug`] reproduces.
pub const CLAUDE_PROJECT_DIR: &str = "~/.claude/projects/<slug>";
/// A session's own transcript.
pub const CLAUDE_SESSION_TRANSCRIPT: &str = "~/.claude/projects/<slug>/<session>.jsonl";
/// Side-car directory a session gets once it spawns its first subagent.
pub const CLAUDE_SUBAGENTS_DIR: &str = "~/.claude/projects/<slug>/<session>/subagents";
/// One subagent's tree metadata.
pub const CLAUDE_AGENT_META_FILE: &str =
    "~/.claude/projects/<slug>/<session>/subagents/agent-*.meta.json";
/// One subagent's transcript.
pub const CLAUDE_AGENT_TRANSCRIPT: &str =
    "~/.claude/projects/<slug>/<session>/subagents/agent-*.jsonl";
/// Workflow runs group their agents under a run id.
pub const CLAUDE_WORKFLOW_RUN_DIR: &str =
    "~/.claude/projects/<slug>/<session>/subagents/workflows/<runId>";

/// Directory nazar-tray and its wrapper keep their files in.
pub const NAZAR_HOME_DIR: &str = "~/.nazar";
/// The quota contract nazar-tray writes.
pub const NAZAR_LIMITS_FILE: &str = "~/.nazar/limits.json";
/// One capture per live Claude Code session.
pub const NAZAR_STATUSLINE_DIR: &str = "~/.nazar/statusline";
/// A single capture, keyed by session id.
pub const NAZAR_CAPTURE_FILE: &str = "~/.nazar/statusline/<session_id>.json";
/// The wrapper's record of the status line it displaced. Never opened; skipped by name.
pub const NAZAR_CHAIN_FILE: &str = "~/.nazar/statusline/chain.json";

/// Root of Codex's configuration. Holds credentials; only two paths are read.
pub const CODEX_HOME_DIR: &str = "~/.codex";
/// Date-partitioned root of the rollout store.
pub const CODEX_SESSIONS_DIR: &str = "~/.codex/sessions";
/// One thread's rollout.
pub const CODEX_ROLLOUT_FILE: &str = "~/.codex/sessions/<year>/<month>/<day>/rollout-*.jsonl";
/// One lock file per open thread.
pub const CODEX_THREAD_LOCKS_DIR: &str = "~/.codex/thread-writer-locks";
/// The lock itself. Listed, never opened.
pub const CODEX_THREAD_LOCK_FILE: &str = "~/.codex/thread-writer-locks/<thread_id>.lock";
/// Credential material. Never opened.
pub const CODEX_AUTH_FILE: &str = "~/.codex/auth.json";

/// `agent-<id>.jsonl` / `agent-<id>.meta.json` naming.
pub const AGENT_FILE_PREFIX: &str = "agent-";
/// Suffix of a subagent's meta file.
pub const AGENT_META_SUFFIX: &str = ".meta.json";
/// Suffix of a subagent's transcript.
pub const AGENT_TRANSCRIPT_SUFFIX: &str = ".jsonl";

/// This process's home directory, the way Node's `os.homedir()` finds it: `USERPROFILE` on
/// Windows and `HOME` elsewhere when set and non-empty, otherwise the platform's answer.
#[must_use]
pub fn home_dir() -> Option<PathBuf> {
    let variable = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    match std::env::var_os(variable) {
        Some(value) if !value.is_empty() => Some(PathBuf::from(value)),
        _ => {
            #[allow(deprecated)]
            let fallback = std::env::home_dir();
            fallback.filter(|path| !path.as_os_str().is_empty())
        }
    }
}

/// Everything path resolution reads from the outside world, gathered once.
///
/// An empty override counts as unset, as it did in the TypeScript.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PathEnv {
    /// The home directory.
    pub home: PathBuf,
    /// `CLAUDE_CONFIG_DIR`.
    pub claude_config_dir: Option<OsString>,
    /// `NAZAR_HOME`.
    pub nazar_home: Option<OsString>,
    /// `CODEX_HOME`.
    pub codex_home: Option<OsString>,
}

impl PathEnv {
    /// This process's environment, or `None` when no home directory can be found.
    #[must_use]
    pub fn from_process() -> Option<Self> {
        Some(PathEnv {
            home: home_dir()?,
            claude_config_dir: std::env::var_os("CLAUDE_CONFIG_DIR"),
            nazar_home: std::env::var_os("NAZAR_HOME"),
            codex_home: std::env::var_os("CODEX_HOME"),
        })
    }

    /// A home directory and no overrides: the usual test setup.
    #[must_use]
    pub fn with_home(home: impl Into<PathBuf>) -> Self {
        PathEnv {
            home: home.into(),
            ..PathEnv::default()
        }
    }
}

fn configured(value: Option<&OsString>) -> Option<PathBuf> {
    value.filter(|value| !value.is_empty()).map(PathBuf::from)
}

/// Root of Claude Code's configuration: `CLAUDE_CONFIG_DIR`, else `<home>/.claude`.
#[must_use]
pub fn claude_config_dir(env: &PathEnv) -> PathBuf {
    configured(env.claude_config_dir.as_ref()).unwrap_or_else(|| env.home.join(".claude"))
}

/// Why a literal cannot be resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathLiteralError {
    /// It does not start with `~/.claude/`.
    NotAClaudePath(String),
    /// It carries a placeholder or a glob: a file name pattern, not a directory.
    Pattern(String),
}

impl fmt::Display for PathLiteralError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PathLiteralError::NotAClaudePath(literal) => {
                write!(f, "not a Claude Code path literal: {literal}")
            }
            PathLiteralError::Pattern(literal) => {
                write!(f, "path literal is a pattern, not a directory: {literal}")
            }
        }
    }
}

impl std::error::Error for PathLiteralError {}

/// Turn one of the `~/.claude/` literals above into a real path.
///
/// # Errors
///
/// [`PathLiteralError`] for a literal outside `~/.claude/`, or one that is a pattern.
pub fn resolve_claude_path(literal: &str, env: &PathEnv) -> Result<PathBuf, PathLiteralError> {
    let Some(rest) = literal.strip_prefix("~/.claude/") else {
        return Err(PathLiteralError::NotAClaudePath(literal.to_owned()));
    };
    if rest.contains('<') || rest.contains('*') {
        return Err(PathLiteralError::Pattern(literal.to_owned()));
    }
    let mut out = claude_config_dir(env);
    for part in rest.split('/') {
        out.push(part);
    }
    Ok(out)
}

/// `~/.claude/sessions` on this machine.
#[must_use]
pub fn sessions_dir_path(env: &PathEnv) -> PathBuf {
    claude_config_dir(env).join("sessions")
}

/// `~/.claude/projects` on this machine.
#[must_use]
pub fn projects_dir_path(env: &PathEnv) -> PathBuf {
    claude_config_dir(env).join("projects")
}

/// The four places one session's data lives, given its project directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTranscriptPaths {
    /// `<projectDir>/<sessionId>.jsonl`.
    pub transcript: PathBuf,
    /// `<projectDir>/<sessionId>`.
    pub session_dir: PathBuf,
    /// `<projectDir>/<sessionId>/subagents`.
    pub subagents_dir: PathBuf,
    /// `<projectDir>/<sessionId>/subagents/workflows`.
    pub workflows_dir: PathBuf,
}

/// Where one session's transcript and side-car directories are.
#[must_use]
pub fn session_transcript_paths(project_dir: &Path, session_id: &str) -> SessionTranscriptPaths {
    let session_dir = project_dir.join(session_id);
    let subagents_dir = session_dir.join("subagents");
    SessionTranscriptPaths {
        transcript: project_dir.join(format!("{session_id}.jsonl")),
        workflows_dir: subagents_dir.join("workflows"),
        session_dir,
        subagents_dir,
    }
}

/// The agent id an `agent-*.meta.json` name encodes.
#[must_use]
pub fn agent_id_from_meta_file_name(name: &str) -> Option<&str> {
    let id = name
        .strip_prefix(AGENT_FILE_PREFIX)?
        .strip_suffix(AGENT_META_SUFFIX)?;
    (!id.is_empty()).then_some(id)
}

/// The agent id an `agent-*.jsonl` name encodes. A meta file is not a transcript.
#[must_use]
pub fn agent_id_from_transcript_file_name(name: &str) -> Option<&str> {
    if name.ends_with(AGENT_META_SUFFIX) {
        return None;
    }
    let id = name
        .strip_prefix(AGENT_FILE_PREFIX)?
        .strip_suffix(AGENT_TRANSCRIPT_SUFFIX)?;
    (!id.is_empty()).then_some(id)
}

/// nazar-tray's data directory: `NAZAR_HOME`, else `<home>/.nazar`.
#[must_use]
pub fn nazar_home_dir(env: &PathEnv) -> PathBuf {
    configured(env.nazar_home.as_ref()).unwrap_or_else(|| env.home.join(".nazar"))
}

/// `~/.nazar/limits.json` on this machine.
#[must_use]
pub fn nazar_limits_path(env: &PathEnv) -> PathBuf {
    nazar_home_dir(env).join("limits.json")
}

/// `~/.nazar/statusline` on this machine.
#[must_use]
pub fn statusline_captures_dir(env: &PathEnv) -> PathBuf {
    nazar_home_dir(env).join("statusline")
}

/// Codex's configuration directory: `CODEX_HOME`, else `<home>/.codex`.
#[must_use]
pub fn codex_home_dir(env: &PathEnv) -> PathBuf {
    configured(env.codex_home.as_ref()).unwrap_or_else(|| env.home.join(".codex"))
}

/// The rollout store on this machine.
#[must_use]
pub fn codex_sessions_dir_path(env: &PathEnv) -> PathBuf {
    codex_home_dir(env).join("sessions")
}

/// The thread lock directory on this machine.
#[must_use]
pub fn codex_thread_locks_dir_path(env: &PathEnv) -> PathBuf {
    codex_home_dir(env).join("thread-writer-locks")
}

#[cfg(test)]
mod tests {
    //! `packages/core/test/paths.test.ts`, under the same names, plus the agent-file names
    //! and the other two roots.

    use super::*;

    fn home() -> PathBuf {
        Path::new("C:").join("home").join("example")
    }

    #[test]
    fn the_literals_are_home_relative_and_stable() {
        assert_eq!(CLAUDE_SESSIONS_DIR, "~/.claude/sessions");
        assert_eq!(CLAUDE_SESSION_FILE, "~/.claude/sessions/<pid>.json");
        assert_eq!(
            CLAUDE_SESSION_KEY_FILE,
            "~/.claude/sessions/<pid>.<hash>.key"
        );
        assert_eq!(CLAUDE_PROJECT_DIR, "~/.claude/projects/<slug>");
    }

    #[test]
    fn the_config_directory_defaults_to_home_dot_claude() {
        assert_eq!(
            claude_config_dir(&PathEnv::with_home(home())),
            home().join(".claude")
        );
    }

    #[test]
    fn claude_config_dir_overrides_the_default() {
        let overridden = Path::new("D:").join("claude-config");
        let env = PathEnv {
            claude_config_dir: Some(overridden.clone().into_os_string()),
            ..PathEnv::with_home("ignored")
        };
        assert_eq!(claude_config_dir(&env), overridden);
        let empty = PathEnv {
            claude_config_dir: Some(OsString::new()),
            ..PathEnv::with_home(Path::new("C:").join("home"))
        };
        assert_eq!(
            claude_config_dir(&empty),
            Path::new("C:").join("home").join(".claude")
        );
    }

    #[test]
    fn a_literal_resolves_under_the_config_directory() {
        let env = PathEnv::with_home(home());
        assert_eq!(
            resolve_claude_path(CLAUDE_SESSIONS_DIR, &env),
            Ok(home().join(".claude").join("sessions"))
        );
        assert_eq!(
            sessions_dir_path(&env),
            home().join(".claude").join("sessions")
        );
        assert_eq!(
            projects_dir_path(&env),
            home().join(".claude").join("projects")
        );
    }

    #[test]
    fn a_pattern_is_not_a_directory_and_cannot_be_resolved() {
        let env = PathEnv::with_home(home());
        let pattern = |literal: &str| {
            resolve_claude_path(literal, &env)
                .unwrap_err()
                .to_string()
                .contains("pattern")
        };
        assert!(pattern(CLAUDE_SESSION_FILE));
        assert!(pattern(CLAUDE_PROJECT_DIR));
        assert!(
            resolve_claude_path("/etc/passwd", &env)
                .unwrap_err()
                .to_string()
                .contains("not a Claude Code path literal")
        );
    }

    #[test]
    fn agent_file_names_carry_the_agent_id() {
        assert_eq!(
            agent_id_from_meta_file_name("agent-a0000000000000001.meta.json"),
            Some("a0000000000000001")
        );
        assert_eq!(agent_id_from_meta_file_name("agent-.meta.json"), None);
        assert_eq!(agent_id_from_meta_file_name("other.meta.json"), None);
        assert_eq!(
            agent_id_from_transcript_file_name("agent-a0000000000000006.jsonl"),
            Some("a0000000000000006")
        );
        assert_eq!(
            agent_id_from_transcript_file_name("agent-a0000000000000006.meta.json"),
            None
        );
        assert_eq!(
            agent_id_from_transcript_file_name("parent-slice.jsonl"),
            None
        );
    }

    #[test]
    fn the_other_two_roots_have_their_own_overrides() {
        let env = PathEnv::with_home(home());
        assert_eq!(
            nazar_limits_path(&env),
            home().join(".nazar").join("limits.json")
        );
        assert_eq!(
            statusline_captures_dir(&env),
            home().join(".nazar").join("statusline")
        );
        assert_eq!(
            codex_sessions_dir_path(&env),
            home().join(".codex").join("sessions")
        );
        assert_eq!(
            codex_thread_locks_dir_path(&env),
            home().join(".codex").join("thread-writer-locks")
        );
        let moved = PathEnv {
            nazar_home: Some(OsString::from("N")),
            codex_home: Some(OsString::from("X")),
            ..PathEnv::with_home(home())
        };
        assert_eq!(nazar_home_dir(&moved), PathBuf::from("N"));
        assert_eq!(codex_home_dir(&moved), PathBuf::from("X"));
        let paths = session_transcript_paths(Path::new("p"), "s");
        assert_eq!(paths.transcript, Path::new("p").join("s.jsonl"));
        assert_eq!(
            paths.workflows_dir,
            Path::new("p").join("s").join("subagents").join("workflows")
        );
    }
}
