# Porting `packages/core` to `nazar-core`

The short version of the conventions in `src/lib.rs`, for whoever ports the next module.
The TypeScript in `packages/core` and `packages/server` stays the oracle until the shell
calls this crate in-process; do not change it, test against it.

## Who ports what

Every module is one TypeScript file, named in `snake_case` after it and declared in
`src/lib.rs`.

| Lane | Modules | Port of |
|---|---|---|
| F (done) | `model`, `wire`, `redact`, `paths`, `project_slug`, `liveness`, `task_text`, `agent_done`, `transcript_tailer`, `poll`, `date`, `files`, `json`, `js` | `types.ts`, `snapshot.ts`, `redact.ts`, `paths.ts`, `project-slug.ts`, `liveness.ts`, `task-text.ts`, `agent-done.ts`, `transcript-tailer.ts`, `fs-watch.ts`, every `Date.parse` and `readResetsAt` |
| A | `session_file`, `claude_agents`, `session_registry`, `transcript_extract`, `transcript_stats`, `subagent_meta`, `agent_tree`, `session_tree`, `history` | Claude live sessions and history |
| B | `codex_rollout`, `statusline_captures`, `limits_file`, `quota`, `project_settings` | Codex, captures, limits, quota, the project status-line probe |
| last | `state` | the join; belongs to neither A nor B |

Lane F's public interface is frozen for A and B. If a lane needs something in it changed,
that is a finding to raise, not an edit to make.

## The rules

1. **Metadata only.** Build each value from a closed list of fields, by name. Never keep a
   parsed document, a prompt, a response, a tool input or a tool result. Prose is read in
   `task_text` alone, and only when `ExtractOptions { task_text: true }` is passed. Never
   deserialise a source file into a `model` type (the `deserialize` feature is for tests).
2. **Read-only.** No write API anywhere under `src/`, unit tests included;
   `tests/no_writes.rs` enforces it. Tests that write files live under `tests/` and use
   `tests/support::TempDir`.
3. **Missing is "not configured".** `files::list_dir`, `files::stat`, `files::read_text`
   answer `Missing` for `ENOENT`/`ENOTDIR`. That is `configured: false`, never a warning.
   `Failed` is a warning, counted. A file that vanished between listing and reading is
   skipped silently. Readers return what they found and a warning count, not `Result`.
4. **Parse JSON with `json::parse_lossy`**, never bare `serde_json::from_str`: a lone
   surrogate escape (`"\ud83d"`, which `JSON.stringify` writes) must cost a character, not
   the line. `serde_json` is built with `float_roundtrip`, so a number parses to the same
   `f64` as `JSON.parse`.
5. **Strings are measured in UTF-16 code units** through `js::len16`, `js::head16`,
   `js::ellipsize16`. A lone surrogate the TypeScript would have produced is U+FFFD here.
6. **Regular expressions:** `(?-u:\b)` for `\b`, `js::JS_WHITESPACE_CLASS` for `\s`,
   `(?i-u:…)` for a non-Unicode `/i`, `(?s)` plus `\z` for `[\s\S]*?…$`. Patterns that run
   in sequence keep their order.
7. **Numbers** from a file are `f64` (`json::finite_number` is `Number.isFinite`); counts
   Nazar makes are `u64`; a pid is `u32` (`liveness::pid_from_number`).
8. **Time stamps:** never parse time yourself. Every `Date.parse` in the TypeScript maps to
   `date`:
   - a transcript line's `timestamp` (`transcript-stats.ts`, lane A) → `date::parse(&str)`,
     after `transcript_extract` has dropped strings over 200 units as before;
   - Codex `stamp()` (`codex-rollout.ts`, lane B) → `date::parse_value(&Value)`;
   - `readStamp()` (`limits-file.ts`) and a capture's `updatedAt` (`statusline-captures.ts`),
     both lane B, which cut to 200 units first → `date::parse_value_capped(&Value, 200)`;
   - `readResetsAt()` (lane B) → `date::resets_at_ms(&Value)`.

   Each returns `Option<f64>` epoch ms; `None` is where the TypeScript had `NaN` or
   `undefined`, and also, by design, a local-time or legacy form (`date.rs` documents the
   boundary).
9. **Clock:** never `SystemTime::now()` in a reader. Use `poll::Pass::now_ms` or a
   `poll::SharedClock`; tests use `poll::ManualClock`.
10. **Filesystem:** inject roots, not a trait. A reader takes the directory or file it
    reads (`paths::PathEnv` resolves the real ones); tests point it at `fixtures/` or a
    `TempDir`.
11. **Threads:** a reader is a struct implementing `poll::Refresh` (one synchronous pass).
    The shell runs it with `poll::Poller` (2 s floor, extra timers for gates, watch
    debounce 100 ms); tests run it with `poll::Driver` and step time by hand. Publish
    through your own `std::sync::mpsc` channel or a `Mutex`-held snapshot. No async runtime.
12. **Paths** read from `~/.claude`, `~/.nazar` or `~/.codex` are declared as string
    constants and must appear in `docs/pinned-internal-formats.md` (`tests/pinned_paths.rs`).

## Translating a test

Same name in `snake_case`: `test('(b) silence alone is not done: 59 seconds of nothing is
unknown')` becomes `fn b_silence_alone_is_not_done_59_seconds_of_nothing_is_unknown()`.
Pure tests go in a `tests` module inside the file; tests that write files or spawn a process
go under `tests/<module>.rs` with `mod support;`. A table the TypeScript ran as one test per
row may be one looping Rust test; say so in its doc comment and count it by row below.
Fixtures: `Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")` (`support::fixtures_dir()`).

## Coverage so far

| TypeScript file | TS tests | Rust tests covering them | Not here, and where |
|---|---|---|---|
| `core/test/paths.test.ts` | 5 | 5 (`paths::tests`), +2 extra | |
| `core/test/project-slug.test.ts` | 7 (15 run: one loops over 9 rows) | 7, the loop as one 9-row test, +2 extra | |
| `core/test/liveness.test.ts` | 3 | 3 (2 in `liveness::tests`, 1 in `tests/liveness.rs`) | |
| `core/test/task-text.test.ts` | 11 | 6, +3 extra | 5 go through `extractTranscriptLine` / `TranscriptStats`: lane A |
| `core/test/agent-done.test.ts` | 15 | 10 | 5 go through `buildAgentTree`: lane A |
| `core/test/transcript-tailer.test.ts` | 12 | 12 (`tests/transcript_tailer.rs`), +6 extra | |
| `server/test/snapshot.test.ts` | 14 | 14 (`wire::tests`), +4 extra | |
| `server/test/redact.test.ts` | 11 | 11 (`redact::tests`), +7 extra | |
| `test/no-writes.test.ts` | 9 | `tests/no_writes.rs` (3) is its Rust twin | the JavaScript half stays with the TypeScript |
| `core/test/pinned-paths.test.ts` | 16 | `tests/pinned_paths.rs` (2): the central check | the rest pins TypeScript sources |

`date` has no TypeScript test file of its own; it is covered by its unit tests and by the
differential (9,000 cases at scale 1 through `Date.parse`, `readStamp`, Codex `stamp()` and
`readResetsAt`).

`scripts/core-differential.mjs` runs the TypeScript and `examples/oracle.rs` on the same
generated cases (27,500 at scale 1) and compares them exactly; it is the check to extend
when a lane adds a pure function with a TypeScript twin.

## Deliberate differences from the TypeScript

- **Lone surrogates are U+FFFD** (rule 5). Every length is unchanged by it. The one place
  the *value* of the unit shows is the project-slug hash past 200 characters, for a path
  holding an unpaired surrogate.
- **`collapseHomeAnywhere` never hangs.** On a sentence with at least as many `İ` before a
  home directory as the home is long, the TypeScript loops forever; the port stops at the
  fixed point that loop is stuck on. Everywhere the original returns, the two agree.
- **Time stamps without a zone, and V8's legacy date forms, are `None`** (`date.rs`): V8
  reads a zone-less date-time as local time, which depends on the reading machine; no writer
  of these files emits one. The differential counts how many such strings V8 would read.
- **No `host`, no `hermes`.**
- **Liveness is defined per OS** (`liveness.rs`), not inherited from libuv.
- **Poll-only.** No watcher crate is linked; the `poll::WatchFactory` seam is where one goes.
- **Paths are joined, not normalised** (`PathBuf::join` keeps `..`); the same files are
  opened, and these paths never reach the canvas.
- **`serde_json` limits:** `1e400` is an error rather than `Infinity`, and nesting stops at
  128 levels. Neither occurs in the files read.

## Lane A: Claude live sessions and history

`session_file`, `claude_agents`, `session_registry`, `transcript_extract`,
`transcript_stats`, `subagent_meta`, `agent_tree`, `session_tree`, `history`. No change to
lane F's interfaces.

### Coverage

| TypeScript file | TS tests | Rust tests covering them | Not here, and where |
|---|---|---|---|
| `core/test/session-file.test.ts` | 8 | 8 (4 in `session_file::tests`, 4 in `tests/session_file.rs`), +5 extra | |
| `core/test/claude-agents.test.ts` | 7 | 7 (3 unit, 4 in `tests/claude_agents.rs`), +5 extra | |
| `core/test/session-registry.test.ts` | 14 | 14 (`tests/session_registry.rs`), +1 extra | |
| `core/test/transcript-extract.test.ts` | 9 | 9 (4 unit, 6 in `tests/transcript.rs`; the async-launch test is split between the two), +1 extra | |
| `core/test/transcript-stats.test.ts` | 11 | 11 (3 unit, 8 in `tests/transcript.rs`), +1 extra | |
| `core/test/task-text.test.ts`, lane A's five | 5 | 5 (2 in `transcript_extract::tests`, 3 in `transcript_stats::tests`), +1: the record half of "a tool result is not a human turn" | |
| `core/test/agent-done.test.ts`, lane A's five | 5 | 5 (`agent_tree::tests`) | |
| `core/test/subagent-meta.test.ts` | 6 | 6 (2 unit, 4 in `tests/subagent_meta.rs`), +1 extra | |
| `core/test/agent-tree.test.ts` | 7 | 7 (6 unit, the fixture chain in `tests/subagent_meta.rs`), +1 extra | |
| `core/test/session-tree.test.ts` | 11 | 11 (`tests/session_tree.rs`), +2 extra | |
| `core/test/history.test.ts` | 17 | 17 (`tests/history.rs`), +2 unit extras | |
| `core/test/history-leak.test.ts` | 8 | 8 (`tests/history_leak.rs`), the real-store gate included | |

`tests/lane_a_gates.rs` (3) proves the no-writes and pinned-paths walks reach these modules,
that `claude_agents` is the only module that starts a process, and that no lane A module
spells a configuration path of its own.

Watch tests: the TypeScript asserted real `fs.watch` handles. This build is poll-only
(`poll`), so the registry and the tree *declare* their targets through `Pass::watch`; the
tests assert the declared set with `poll::Driver` and drive events and failures through a
fake `WatchFactory` on a real `Poller`. One behaviour moved with the poller: a failed watch
is retried after the next pass, where the TypeScript dropped it for good.

The differential (`scripts/core-differential-lane-a.mjs`, `examples/oracle_parts/lane_a.rs`)
adds 11,000 cases at scale 1: `session-file`, `agents-output`, `extract-line`, `stats`
(compared as values with keys sorted), `agent-tree`, `session-tree` and `history-open`
(compared as the exact wire text, over generated project directories for the last two).

### Deliberate differences

- **A pid is a `u32`.** A session file whose `pid` field is a number no process can have
  (`1.5`, `0`, `-3`, past `u32::MAX`) is unusable and counted as a warning; the TypeScript
  made a session of it that no probe could ever answer for. An agents entry with a pid past
  `u32::MAX` is dropped. The differential counts these as *decided*.
- **Transcript time stamps go through `date`.** `Date.parse` reads a non-stamp such as
  `claude-opus-5` as May 2001 through V8's legacy parser; the port refuses it, so such a
  line moves no `startedAt`. The differential generates stamps inside the boundary only.
- **History order on a total tie.** Two copies of one session id with the same mtime keep
  the walk's order; the TypeScript's comparator answered 1 both ways.
- **Concurrency is scoped threads.** History reads at most four files at once on
  `std::thread::scope`; results are kept in item order, so nothing observable moves.
- **The `.cmd` shim.** Found on `PATH` and spawned by its full path; the standard library
  runs it through `cmd.exe` with its own escaping. No shell string is built. Error strings
  are codes (`ENOENT`, `ETIMEDOUT`, `ERR_CHILD_PROCESS_STDIO_MAXBUFFER`, an exit code);
  they are diagnostics, never on the wire.
- **Session gone.** `SessionTreeHandle::set_session_gone` plus a kick replaces the
  TypeScript's direct call; the kicked pass republishes from the last scan without reading,
  as `setSessionGone` did.
