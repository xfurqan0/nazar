//! `claude agents --json`: the only authority on whether a session's process is really there
//! and on what a waiting session is waiting for. The port of
//! `packages/core/src/claude-agents.ts`.
//!
//! Schema verified live (Claude Code 2.1.263): an array whose elements carry `pid`, `cwd`,
//! `kind`, `startedAt`, `sessionId`, `name`, `status`, and `waitingFor` while a session waits.
//! A call costs about 260 ms, so this is a gate the registry runs every 25 s, never a loop.
//!
//! **The runner never fails.** A missing or failing `claude` is an answer
//! ([`AgentsRunResult::ok`] false, no entries) and the registry carries on from the session
//! files alone.
//!
//! **Injectable.** The registry takes any [`AgentsRunner`]; tests hand it a closure or a
//! [`CommandRunner`] pointed at a harmless program, and nothing in this crate's tests ever
//! starts the real `claude`.
//!
//! # Windows `.cmd` shims
//!
//! A global npm install leaves `claude` as `claude.cmd`. Node's `execFile` refused to spawn
//! it and the TypeScript retried once *through the shell*. Rust's `Command` resolves a bare
//! name to `<name>.exe` only, so the port does the lookup itself and never builds a shell
//! string: when the first spawn fails with "not found" and the command is a bare name, the
//! directories on `PATH` are searched, in order, for `<name>.cmd` then `<name>.bat`, and the
//! first hit is spawned by its full path. The standard library runs a batch file through
//! `cmd.exe` with its own argument escaping and refuses an argument it cannot escape safely;
//! the arguments here are fixed configuration (`agents --json`), never input.

use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::json::{self, finite_number, non_empty_str};
use crate::liveness;
use crate::model::{SessionStatus, to_session_status};

/// The program the gate runs.
pub const DEFAULT_AGENTS_COMMAND: &str = "claude";
/// Its arguments.
pub const DEFAULT_AGENTS_ARGS: [&str; 2] = ["agents", "--json"];
/// Wall-time budget for one call, in milliseconds.
pub const DEFAULT_AGENTS_TIMEOUT_MS: u64 = 5000;
/// Most stdout one call may produce before it is treated as a failure (Node's `maxBuffer`).
pub const MAX_AGENTS_OUTPUT_BYTES: usize = 4 * 1024 * 1024;

/// One element of `claude agents --json`.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentsEntry {
    /// Process id.
    pub pid: u32,
    /// Working directory.
    pub cwd: Option<String>,
    /// `interactive` or `background`.
    pub kind: Option<String>,
    /// Name.
    pub name: Option<String>,
    /// Status, or unknown.
    pub status: SessionStatus,
    /// What a waiting session waits for.
    pub waiting_for: Option<String>,
    /// Session id.
    pub session_id: Option<String>,
    /// Start time.
    pub started_at: Option<f64>,
}

/// One call's outcome.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AgentsRunResult {
    /// The command ran, exited 0 and printed a JSON array.
    pub ok: bool,
    /// Its entries. Empty whenever `ok` is false.
    pub entries: Vec<AgentsEntry>,
    /// Wall time of the call, so the gate's real cost is measurable.
    pub duration_ms: f64,
    /// Why it failed: an error code (`ENOENT`, `ETIMEDOUT`, …), an exit code, or a parse
    /// failure. Diagnostics only.
    pub error: Option<String>,
}

/// What the registry calls once per gate. Called from the registry's poll thread.
pub type AgentsRunner = Box<dyn FnMut() -> AgentsRunResult + Send>;

/// The parse of one stdout.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ParsedAgents {
    /// Usable entries.
    pub entries: Vec<AgentsEntry>,
    /// `output was not JSON` or `output was not an array`.
    pub error: Option<&'static str>,
}

fn read_string(record: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    record.get(key).and_then(non_empty_str).map(str::to_owned)
}

/// Parse the command's stdout. Unknown keys are ignored; an element without a usable pid is
/// dropped, because the pid is what liveness is checked against. A pid that is a safe
/// integer above `u32::MAX` is not usable here (`crate::liveness::pid_from_number`).
#[must_use]
pub fn parse_agents_output(raw: &str) -> ParsedAgents {
    let Ok(parsed) = json::parse_lossy(raw) else {
        return ParsedAgents {
            entries: Vec::new(),
            error: Some("output was not JSON"),
        };
    };
    let Value::Array(elements) = parsed else {
        return ParsedAgents {
            entries: Vec::new(),
            error: Some("output was not an array"),
        };
    };
    let mut entries = Vec::new();
    for element in &elements {
        let Some(record) = element.as_object() else {
            continue;
        };
        let Some(pid) = record
            .get("pid")
            .and_then(finite_number)
            .and_then(liveness::pid_from_number)
        else {
            continue;
        };
        entries.push(AgentsEntry {
            pid,
            cwd: read_string(record, "cwd"),
            kind: read_string(record, "kind"),
            name: read_string(record, "name"),
            status: to_session_status(record.get("status").unwrap_or(&Value::Null)),
            waiting_for: read_string(record, "waitingFor"),
            session_id: read_string(record, "sessionId"),
            started_at: record.get("startedAt").and_then(finite_number),
        });
    }
    ParsedAgents {
        entries,
        error: None,
    }
}

/// How a [`CommandRunner`] runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentsRunnerOptions {
    /// The program: `claude` by default; tests point it at a program that prints a fixture.
    pub command: OsString,
    /// Its arguments.
    pub args: Vec<OsString>,
    /// Wall-time budget for one call.
    pub timeout: Duration,
    /// Most stdout bytes accepted.
    pub max_output_bytes: usize,
}

impl Default for AgentsRunnerOptions {
    fn default() -> Self {
        AgentsRunnerOptions {
            command: OsString::from(DEFAULT_AGENTS_COMMAND),
            args: DEFAULT_AGENTS_ARGS.iter().map(OsString::from).collect(),
            timeout: Duration::from_millis(DEFAULT_AGENTS_TIMEOUT_MS),
            max_output_bytes: MAX_AGENTS_OUTPUT_BYTES,
        }
    }
}

/// Runs a real program and parses what it prints.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommandRunner {
    options: AgentsRunnerOptions,
}

/// Why one spawn produced no usable stdout.
#[derive(Debug)]
enum Failure {
    /// The program could not be started.
    Spawn(io::Error),
    /// It ran past the budget and was ended.
    Timeout,
    /// It printed more than the cap and was ended.
    TooMuchOutput,
    /// It exited with a non-zero code (or was ended by a signal).
    Exit(Option<i32>),
    /// Its output could not be read.
    Read(io::Error),
}

impl Failure {
    fn code(&self) -> String {
        match self {
            Failure::Spawn(error) if error.kind() == io::ErrorKind::NotFound => "ENOENT".into(),
            Failure::Spawn(error) => format!("spawn failed: {error}"),
            Failure::Timeout => "ETIMEDOUT".into(),
            Failure::TooMuchOutput => "ERR_CHILD_PROCESS_STDIO_MAXBUFFER".into(),
            Failure::Exit(Some(code)) => code.to_string(),
            Failure::Exit(None) => "terminated by a signal".into(),
            Failure::Read(error) => format!("read failed: {error}"),
        }
    }

    fn is_not_found(&self) -> bool {
        matches!(self, Failure::Spawn(error)
            if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::InvalidInput))
    }
}

impl CommandRunner {
    /// A runner with these options.
    #[must_use]
    pub fn new(options: AgentsRunnerOptions) -> Self {
        CommandRunner { options }
    }

    /// The options.
    #[must_use]
    pub fn options(&self) -> &AgentsRunnerOptions {
        &self.options
    }

    /// Run the program once. Never panics on anything the program does.
    #[must_use]
    pub fn run(&self) -> AgentsRunResult {
        let started = Instant::now();
        let elapsed = || started.elapsed().as_secs_f64() * 1000.0;
        let options = &self.options;

        let mut outcome = exec_once(&options.command, options);
        if cfg!(windows) && outcome.as_ref().err().is_some_and(Failure::is_not_found) {
            if let Some(shim) = find_batch_shim(&options.command, std::env::var_os("PATH")) {
                outcome = exec_once(shim.as_os_str(), options);
            }
        }

        let stdout = match outcome {
            Ok(stdout) => stdout,
            Err(failure) => {
                return AgentsRunResult {
                    ok: false,
                    entries: Vec::new(),
                    duration_ms: elapsed(),
                    error: Some(failure.code()),
                };
            }
        };
        let parsed = parse_agents_output(&stdout);
        if let Some(error) = parsed.error {
            return AgentsRunResult {
                ok: false,
                entries: Vec::new(),
                duration_ms: elapsed(),
                error: Some(error.to_owned()),
            };
        }
        AgentsRunResult {
            ok: true,
            entries: parsed.entries,
            duration_ms: elapsed(),
            error: None,
        }
    }

    /// This runner as the closure the registry takes.
    #[must_use]
    pub fn into_runner(self) -> AgentsRunner {
        Box::new(move || self.run())
    }
}

/// The runner for the real `claude agents --json`, with the shipped budget. For the shell;
/// tests never call it.
#[must_use]
pub fn default_runner() -> AgentsRunner {
    CommandRunner::default().into_runner()
}

/// A bare command name's batch-file shim on `PATH`: the first `<name>.cmd`, then
/// `<name>.bat`, in `PATH` order. `None` for a name that already has a directory or an
/// extension, which the first spawn either found or did not.
#[must_use]
pub fn find_batch_shim(command: &OsStr, path_variable: Option<OsString>) -> Option<PathBuf> {
    let name = Path::new(command);
    if name.components().count() != 1 || name.extension().is_some() {
        return None;
    }
    let path_variable = path_variable?;
    for dir in std::env::split_paths(&path_variable) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        for extension in ["cmd", "bat"] {
            let candidate = dir.join(name).with_extension(extension);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn spawn(program: &OsStr, args: &[OsString]) -> io::Result<Child> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // `windowsHide`: no console window flashes up every 25 s.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.spawn()
}

enum Drained {
    Done(Vec<u8>),
    Overflow,
    Failed(io::Error),
}

fn exec_once(program: &OsStr, options: &AgentsRunnerOptions) -> Result<String, Failure> {
    let deadline = Instant::now() + options.timeout;
    let mut child = spawn(program, &options.args).map_err(Failure::Spawn)?;
    let Some(mut stdout) = child.stdout.take() else {
        end(&mut child);
        return Err(Failure::Read(io::Error::other("no stdout pipe")));
    };

    // The pipe is drained on its own thread so the budget can be enforced from here. If the
    // program is ended while something it started still holds the pipe, the thread finishes
    // when that pipe closes; it owns nothing else.
    let cap = options.max_output_bytes;
    let (tx, rx) = mpsc::channel();
    let _ = thread::Builder::new()
        .name("claude-agents-stdout".into())
        .spawn(move || {
            let mut out = Vec::new();
            let mut buffer = [0u8; 64 * 1024];
            let drained = loop {
                match stdout.read(&mut buffer) {
                    Ok(0) => break Drained::Done(out),
                    Ok(got) => {
                        if out.len() + got > cap {
                            break Drained::Overflow;
                        }
                        out.extend_from_slice(&buffer[..got]);
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(error) => break Drained::Failed(error),
                }
            };
            let _ = tx.send(drained);
        });

    let remaining = deadline.saturating_duration_since(Instant::now());
    let bytes = match rx.recv_timeout(remaining) {
        Ok(Drained::Done(bytes)) => bytes,
        Ok(Drained::Overflow) => {
            end(&mut child);
            return Err(Failure::TooMuchOutput);
        }
        Ok(Drained::Failed(error)) => {
            end(&mut child);
            return Err(Failure::Read(error));
        }
        Err(_) => {
            end(&mut child);
            return Err(Failure::Timeout);
        }
    };

    // Stdout is closed; the program is exiting. Give it what is left of the budget.
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(status)) => return Err(Failure::Exit(status.code())),
            Ok(None) if Instant::now() >= deadline => {
                end(&mut child);
                return Err(Failure::Timeout);
            }
            Ok(None) => thread::sleep(Duration::from_millis(2)),
            Err(error) => {
                end(&mut child);
                return Err(Failure::Read(error));
            }
        }
    }
    // Node decoded with `encoding: 'utf8'`: an invalid sequence is U+FFFD, not a failure.
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// End a child this runner started, and reap it.
fn end(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    //! The pure tests of `packages/core/test/claude-agents.test.ts`, under the same names. The
    //! four that run a program are in `tests/claude_agents.rs`.

    use super::*;
    use crate::model::KNOWN_WAITING_FOR;

    #[test]
    fn the_defaults_are_the_documented_command_and_a_5_s_budget() {
        assert_eq!(DEFAULT_AGENTS_COMMAND, "claude");
        assert_eq!(DEFAULT_AGENTS_ARGS, ["agents", "--json"]);
        assert_eq!(DEFAULT_AGENTS_TIMEOUT_MS, 5000);
        let options = AgentsRunnerOptions::default();
        assert_eq!(options.command, "claude");
        assert_eq!(options.timeout, Duration::from_secs(5));
        assert_eq!(options.max_output_bytes, 4 * 1024 * 1024);
    }

    #[test]
    fn the_four_documented_waiting_for_values_are_pinned() {
        assert_eq!(
            KNOWN_WAITING_FOR,
            [
                "permission prompt",
                "input needed",
                "sandbox request",
                "dialog open"
            ]
        );
    }

    #[test]
    fn the_parser_ignores_unknown_keys_and_drops_entries_without_a_usable_pid() {
        let parsed = parse_agents_output(
            r#"[{"pid":1001,"status":"idle","somethingNew":{"deeply":["nested"]}},{"cwd":"C:/proj/example"},{"pid":"not a number"},{"pid":-3},null,"a string",{"pid":1002,"status":"busy"}]"#,
        );
        assert_eq!(parsed.error, None);
        assert_eq!(
            parsed
                .entries
                .iter()
                .map(|entry| entry.pid)
                .collect::<Vec<_>>(),
            [1001, 1002]
        );
        assert_eq!(parsed.entries[0].status, SessionStatus::Idle);
    }

    // Beyond the TypeScript suite.

    #[test]
    fn output_that_is_not_json_or_not_an_array_is_named() {
        assert_eq!(
            parse_agents_output("claude: command not found").error,
            Some("output was not JSON")
        );
        assert_eq!(
            parse_agents_output(r#"{"pid":1001}"#).error,
            Some("output was not an array")
        );
        assert_eq!(parse_agents_output("[]"), ParsedAgents::default());
    }

    #[test]
    fn a_shim_is_looked_for_only_for_a_bare_name() {
        assert_eq!(find_batch_shim(OsStr::new("claude.exe"), None), None);
        assert_eq!(
            find_batch_shim(OsStr::new("dir/claude"), Some(OsString::from("."))),
            None
        );
        assert_eq!(find_batch_shim(OsStr::new("claude"), None), None);
    }
}
