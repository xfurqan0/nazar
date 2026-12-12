//! Nazar's data engine, in Rust: the session model, the JSON the canvas receives, and the
//! read-only readers behind it. No Tauri, no async runtime, no network.
//!
//! This crate replaced `packages/core` and the wire half of `packages/server`: it was written
//! beside the TypeScript and held to it by ported tests and a differential check (57,652
//! generated cases, zero differences) until the desktop application called it in-process,
//! and the TypeScript was then removed. `PORTING.md` beside this crate's manifest is the
//! record of that port — what was carried over, what differs on purpose and why.

//! # What is here
//!
//! The base every reader stands on:
//!
//! | Module | Port of | What it is |
//! |---|---|---|
//! | [`model`] | `types.ts` and the snapshot types | Sessions, agents, quota, history, the snapshot |
//! | [`wire`] | `server/src/snapshot.ts` | The canvas's JSON, byte for byte |
//! | [`redact`] | `server/src/redact.ts` | Secrets, home collapse, the cut |
//! | [`paths`] | `paths.ts` | Every directory read, from an injected environment |
//! | [`project_slug`] | `project-slug.ts` | Claude Code's project directory name |
//! | [`liveness`] | `liveness.ts` | Is a pid alive, defined per OS |
//! | [`task_text`] | `task-text.ts` | The opt-in human turn |
//! | [`agent_done`] | `agent-done.ts` | When a subagent is finished |
//! | [`date`] | every `Date.parse`, `readResetsAt` | Time stamps; the only place time is parsed |
//! | [`transcript_tailer`] | `transcript-tailer.ts` | Incremental JSONL reads |
//! | [`poll`] | `fs-watch.ts` and the timers | Poll floor, watch accelerator, test driver |
//! | [`files`] | — | Read-only filesystem helpers and the error convention |
//! | [`json`] | — | `JSON.parse`-compatible parsing |
//! | [`js`] | — | JavaScript string and number semantics |
//!
//! And on top of the readers: [`state`] (the join, `state.ts`), [`engine`] (every reader on
//! its poller and the join on its thread, what the Node server's `cli.ts` started), and, with
//! the `watch` feature, `watch` (the accelerator over the `notify` crate).
//!
//! # Conventions every module follows
//!
//! These bind the modules lanes A and B add (`PORTING.md` lists them by name) as much as
//! the ones above.
//!
//! **Layout.** One TypeScript file becomes one module, named in `snake_case` after it
//! (`session-registry.ts` → `session_registry`), declared in this file. The join, `state`,
//! comes last and belongs to no reader lane. A module's public types are its own; the
//! shared model lives in [`model`] and is not duplicated.
//!
//! **Metadata only.** A reader builds a **new** value from a closed list of fields, by
//! name, and never keeps a parsed document, a prompt, a response, a tool input or a tool
//! result. Prose is read in exactly one place, [`task_text`], and only when the caller's
//! [`task_text::ExtractOptions`] asks. `Deserialize` on [`model`] types exists only behind
//! the `deserialize` feature, for tests: no reader deserialises a source file into a model
//! type, because a derive copies every field it knows rather than the ones on the list.
//!
//! **Read-only.** Nothing in `src/` may open a file for writing, create, rename or delete
//! one — not even a unit test. `tests/no_writes.rs` fails the build on any write API in
//! these sources. A test that needs files writes them from `tests/`, into a temporary
//! directory of its own (`tests/support`).
//!
//! **Errors are answers.** A missing directory or file is "not configured", never a
//! warning and never an `Err` ([`files`]); a directory that exists and cannot be read is a
//! warning, counted; a file that vanished between listing and reading is skipped silently.
//! Readers do not return `Result` for any of these — they return what they found and count
//! what they could not read, as the TypeScript did. `Result` is for programming errors at
//! construction time.
//!
//! **JSON.** Lines and files are parsed with [`json::parse_lossy`], never with bare
//! `serde_json::from_str`, so a lone surrogate escape costs a character and not the line.
//! Numbers are `f64` wherever they came from a file ([`model`]).
//!
//! **Strings.** Lengths, caps and cuts are UTF-16 code units through [`js`]
//! (`len16`, `head16`, `ellipsize16`), because that is what the TypeScript measured. A lone
//! surrogate the original would have produced is U+FFFD here.
//!
//! **Regular expressions.** Ported with the `regex` crate and three rules from
//! [`redact`]: `(?-u:\b)` for `\b`, [`js::JS_WHITESPACE_CLASS`] for `\s`, and `(?i-u:…)`
//! for a non-Unicode `/i`.
//!
//! **Time stamps.** Parsed by [`date`] and nowhere else: [`date::parse`] for a string,
//! [`date::parse_value`] / [`date::parse_value_capped`] for a JSON value,
//! [`date::resets_at_ms`] for Unix seconds. A reader never writes its own date parser.
//!
//! **Clock.** Nothing reads the wall clock directly. A reader takes a
//! [`poll::SharedClock`] (or reads [`poll::Pass::now_ms`]); tests use a
//! [`poll::ManualClock`].
//!
//! **Filesystem.** Injected as roots, not as a trait: a reader takes the directory or file
//! it reads ([`paths::PathEnv`] resolves the real ones), and a test points it at a fixture
//! under `fixtures/` or at a temporary directory. That is how the TypeScript tests worked,
//! and it keeps the real filesystem semantics — rename, truncate, a vanished file — in the
//! tests rather than in a fake.
//!
//! **Threads.** Plain `std` threads and `std::sync::mpsc` channels, as `nazar-shell`
//! does; no async runtime. Each reader is a struct implementing [`poll::Refresh`] — one
//! synchronous pass — run by a [`poll::Poller`] on its own thread in the shell and by a
//! [`poll::Driver`] in tests. A reader publishes through its own channel or a shared
//! snapshot behind a mutex; the join reads those.
//!
//! **Tests.** A TypeScript test becomes a Rust test with the same name in `snake_case`
//! (`'(b) silence alone is not done'` → `b_silence_alone_is_not_done`), in a `tests`
//! module inside the file it tests, or under `tests/` when it writes files or spawns a
//! process. A table the TypeScript ran as one test per row may be one Rust test that loops,
//! counted by row in `PORTING.md`. Fixtures are found from
//! `env!("CARGO_MANIFEST_DIR")/../../fixtures`.

#![deny(unsafe_code)]

pub mod agent_done;
pub mod date;
pub mod files;
pub mod js;
pub mod json;
pub mod liveness;
pub mod model;
pub mod paths;
pub mod poll;
pub mod project_slug;
pub mod redact;
pub mod task_text;
pub mod transcript_tailer;
pub mod wire;

// Lane A: Claude live sessions and history.
pub mod agent_tree;
pub mod claude_agents;
pub mod history;
pub mod session_file;
pub mod session_registry;
pub mod session_tree;
pub mod subagent_meta;
pub mod transcript_extract;
pub mod transcript_stats;
// Lane B: the other sources. Codex, the status-line captures, `limits.json`, the quota
// source rule and the project status-line probe; each module documents itself.
pub mod codex_rollout;
pub mod limits_file;
pub mod project_settings;
pub mod quota;
pub mod statusline_captures;
// The last lane: the join, and the engine that runs every reader behind it.
pub mod engine;
pub mod state;
#[cfg(feature = "watch")]
pub mod watch;

/// The version every part of Nazar reports, from the workspace manifest.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
