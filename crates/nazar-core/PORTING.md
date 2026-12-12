# Porting `packages/core` to `nazar-core`

**The port is finished, and the TypeScript is gone.** `packages/core` and `packages/server`
were removed once the desktop application ran this crate in-process (`src/engine.rs`,
`apps/desktop/src/data.rs`) and an end-to-end comparison on one throwaway home — the old
Node server's `/api/state` and `/api/history*` against the application's commands — was
exact once the clock stamps were set aside (`docs/PROJECT.md` §8). With the oracle went the
differential check: `scripts/core-differential*.mjs` and `examples/oracle*` compared every
generated case through both implementations, and there is nothing left to compare against.
Its last run, the join included, was 57,652 cases with zero differences. The tests below
stay; they are the TypeScript's tests, carried over under the same names.

This file is kept as the record of the port: the conventions every module follows, what each
lane carried over, and every place the Rust differs from the TypeScript on purpose. A
TypeScript path named here (`packages/core/src/…`) is the file as it was in the repository
before its removal, in the history before `git log` shows `packages/core` gone.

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

`scripts/core-differential.mjs` ran the TypeScript and `examples/oracle.rs` on the same
generated cases (27,500 at scale 1 for lane F) and compared them exactly. Both were removed
with the TypeScript.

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
- **Poll-only by default.** No watcher crate is linked unless the `watch` feature is on; the
  desktop application turns it on and plugs `watch::NotifyWatches` into the
  `poll::WatchFactory` seam, which brings a change to the canvas in about 170 ms (100 ms
  debounce, 60 ms coalescing) where the poll floor alone takes up to 2 s.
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
## Lane B: the other sources

`codex_rollout`, `statusline_captures`, `limits_file`, `quota`, `project_settings`.

| TypeScript file | TS tests | Rust tests covering them | Not here, and where |
|---|---|---|---|
| `core/test/codex-rollout.test.ts` | 25 | 25 (10 in `codex_rollout::tests`, 15 in `tests/codex_rollout.rs`), +3 extra | |
| `core/test/statusline-captures.test.ts` | 18 | 18 (13 in `statusline_captures::tests`, 5 in `tests/statusline_captures.rs`, the sentinel-poisoned capture included), +2 extra | |
| `core/test/limits-file.test.ts` | 12 | 12 (9 in `limits_file::tests`, 3 in `tests/limits_file.rs`), +2 extra | |
| `core/test/quota.test.ts` | 7 | 7 (`quota::tests`) | |
| `core/test/project-settings.test.ts` | 36 | 18 (10 in `project_settings::tests`, 8 in `tests/project_settings.rs`) | 18 test doctor-only code, which is not ported (below) |
| `core/test/state-quota.test.ts` | 14 | | the join (`state`) |

`tests/lane_b_gates.rs` holds the two static gates to these modules: the no-writes and
pinned-paths walks reach all five, the two `<cwd>/.claude/settings*.json` literals are pinned,
`chain.json` is skipped by name, and no shipped line names Codex's `auth.json` or the
user-level settings file.

**Not ported, with the doctor command:** `readUserStatusLine`, `UserStatusLine`, the install
dating (`installedAt`, `CLAUDE_USER_SETTINGS`, `WRAPPER_BACKUP_PREFIX` and the
`settings.json.nazar-bak-*` listing), the upward walk (`readProjectStatusLinesUpward`,
`UpwardOptions`, `MAX_SETTINGS_ANCESTORS`, `samePath`) and `hasUnquotedBackslash`. The 18
tests that are not ported are exactly theirs: the four upward-walk tests, the nine
user-settings and install-dating tests, and the four backslash tests plus the one
`readUserStatusLine` sentinel test.

**Deliberate differences:**

- **Codex snapshot order.** Sessions sort by `startedAt` (absent as 0), then by id. The
  TypeScript's `localeCompare` depends on the machine's locale (Turkish sorts `I` as dotless
  `ı`); `codex_rollout::collate` is the English (root) order for ASCII, code points past it.
  Every locale agrees on lowercase UUIDs. The differential draws ids without `i`/`I`.
- **Codex `warnings` stays 0.** The shared tailer reports no read error, so a rollout whose
  read fails midway (an I/O error, `EISDIR` on Linux) is kept and read again next pass; the
  TypeScript counted it and dropped the rollout for that pass.
- **Size caps** on files the TypeScript read whole: `limits.json` and a settings file over
  16 MiB are refused (`too large` / "says nothing"), a capture over 16 MiB is counted as
  unusable. Real ones are a few kilobytes.
- **I/O error names:** `limits_file::node_error_code` maps an `io::Error` to the Node code
  where one maps (`EACCES`, `EISDIR`, `EBUSY`, …) and `unreadable` otherwise.
- **Readdir order:** on Unix names are sorted byte-wise, as libuv does; on Windows both
  list in the filesystem's order. Only first-wins ties (two captures with the same age, two
  rollouts naming one thread) can see it.
- **The capture fingerprint** sorts rows by UTF-16 code units instead of `localeCompare`; it
  only decides whether a pass is a change, which any fixed order decides the same way.
- **Shared `Cargo.toml` change:** `serde_json` gains `preserve_order`, so an object's keys
  keep the document's order and `limits_file::js_entries` can give `Object.entries`'s order
  (array-index keys first, ascending; a duplicate key keeps its first place and last value).
  The desktop shell already enabled it, so before this only `-p nazar-core` builds lacked it.

**The differential** (`examples/oracle_b/mod.rs` and the lane-B block of
`scripts/core-differential.mjs`): ten `b-…` batch ops — `extractCodexLine`,
`parseStatuslineCapture`, `parseLimitsDocument`, `bindingWindow`, `selectQuota` over parsed
captures and documents, `statusLineOf`, `readProjectStatusLines`, `readCapturesDir`,
`readLimitsFile` and a whole `CodexSessions` pass over generated `<y>/<m>/<d>` stores (locks,
compressed rollouts, stray files, CRLF, BOM, partial lines, mtimes around the silence window,
two stores past the 4 MiB read cap) — compared as canonical JSON and, for model values,
through `wire` as exact text; then a second, live oracle (`--lane-b-live`) drives Codex,
capture and limits readers across passes while the script appends, rewrites, truncates,
removes, touches and locks, comparing each pass and whether it was a change. Time stamps
are drawn inside the `date.rs` boundary or as strings V8 cannot read either (the boundary
itself is lane F's `date` ops). `--real` runs the same readers over this machine's own
stores and prints hashes and counts only.

**For the join:** `CodexSession::to_view()` is `state.ts`'s Codex view; `select_quota(&limits,
&captures)` is the strip; `CaptureScan::get(id)` gives cost, context window, `captured_at`
(`capture_age_source`) and effort for the effort precedence; `ProjectStatusLineProbe` is
`Sync` (`probe` reads, `overrides` and `lookup` never touch the disk) and
`project_settings::CAPTURE_GRACE_MS` gates the blocked-capture verdict. Each reader is a
`poll::Refresh` with `shared()` (the last pass behind a mutex) and `subscribe()` (a channel
that receives a pass that changed what is drawn; the first pass always does).

## The join: `state`

`state` is `state.ts`: the registry's view, one tree per session with a real id and a cwd,
the captures, `limits.json`, Codex and the project probe, joined into one `StateSnapshot`.
The readers run on their own pollers; the join reads what each shares and drains one
channel of `StateEvent`s (a registry change, a tree snapshot, "a source moved") on one
thread, so the TypeScript's ordering holds: an ended session is announced before its tree
is stopped, and a publish follows 60 ms after the first change since the last one
(`NazarState::run`).

| TypeScript file | TS tests | Rust tests covering them | Not here, and where |
|---|---|---|---|
| `core/test/state.test.ts` | 11 | 11 (10 in `tests/state.rs`, `projectDirFor` in `state::tests`), +3 extra | |
| `core/test/state-endings.test.ts` | 4 | 4 (`tests/state_endings.rs`) | |
| `core/test/state-quota.test.ts` | 14 | 14 (`tests/state_quota.rs`) | |

**Deliberate differences:**

- **The project probe** runs synchronously after the snapshot is built, not fired before
  it; its answer reaches the next publish either way.
- **A tree's first pass** is run by the factory that builds it, and its snapshot handed back
  with the link (`StartedTree::first`); the TypeScript's start could publish before a tree
  the registry's first change had started was read, which settles 60 ms later.
- **A late snapshot from a replaced tree** (a session that went and came back under one
  id) is ignored by generation; the TypeScript wrote it into the old, detached record.

**The differential** gains a `join` op (`scripts/core-differential-lane-a.mjs`,
`examples/oracle_parts/join.rs`): 150 generated homes at scale 1 — session files (some
malformed, some sharing a session id, some without one or without a cwd), the transcripts
their sessions name under the slug of each cwd, a capture directory and a `limits.json`
sometimes — joined once at a fixed clock with a liveness answer per pid, compared as exact
wire text. `lastSeenAt` is set to the case's clock on the TypeScript side, where it is the
registry's own `Date.now()`. Codex reaches the snapshot through `CodexSession::to_view`,
which lane B's `b-codex-store` already compares as wire text.
