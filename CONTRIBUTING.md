# Contributing

Thanks for looking. Nazar is small on purpose, and these are the few rules that
keep it that way.

## Getting set up

Nazar is a desktop application, and it is two workspaces side by side:

- **A Cargo workspace** — the application. `crates/nazar-core` is the data engine
  (every reader, the join, the threads that run them; no Tauri in it),
  `crates/nazar-shell` the shell's decisions with no platform API in them, and
  `apps/desktop` the Tauri crate that holds the window, the tray, the engine
  in-process and the commands the canvas calls. `rust-toolchain.toml` pins the
  toolchain.
- **An npm workspace** — the two pages the window shows, the canvas
  (`packages/ui`) and the terminals' grid (`packages/panes`), and their tests.
  Node 22 or newer builds them; nothing Node runs ships, and the application
  never starts it. The root `package.json` is private and publishes nothing.

```
npm ci
npm run build                             # the canvas and the grid page's sources
npm run typecheck                         # sources, tests and page code, no emit
npm test                                  # the pages' tests, then the repository-wide gates
node scripts/build-desktop.mjs --stage    # copy the built pages where the crate embeds them
cargo fmt --all --check                   # the same formatting check CI runs
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
node scripts/check-licenses.mjs           # permissive licences only, Rust and npm
```

Stage before you build the application: the pages are embedded into the binary
while `apps/desktop` *compiles*, so the canvas has to be in
`apps/desktop/shell/canvas/` and xterm.js and the grid page in
`apps/desktop/shell/vendor/` first, and `build.rs` refuses to compile without
them — so `npm ci` and `npm run build` come first. Neither folder is in the
repository.

`npm test` is `scripts/run-tests.mjs`, and it runs **every** suite before it
reports. A failing workspace does not stop the workspaces after it or the
repository-wide gates; the summary at the end names each suite and the exit code
counts all of them.

One gate, `test/canvas-boot.test.ts`, loads the built canvas in a headless
Chrome or Edge — whichever is installed; nothing is downloaded — served by
`scripts/serve-canvas.mjs` (a static server for development only) with a
stand-in for the application's commands, because the function that builds the
whole page runs nowhere else. Without either browser it is skipped and says so.
In CI it is never skipped.

**Where a change belongs decides which suite matters.** A change to what is
read, how it is joined or what the canvas receives is `crates/nazar-core`, and
`cargo test -p nazar-core` runs it on any system with no WebView and no pages
built. A change to the canvas is `packages/ui` and `npm test`. A change to the
window, the tray, the jump or the terminals needs the whole list above, and on
Windows, because that is where the jump and the terminals run.

## The rules

- **English everywhere.** Code, comments, commit messages, issues, pull
  requests, documentation.
- **Tests are required.** A change without a test that fails before it and
  passes after it does not go in. Bug fixes need the regression test that pins
  the bug; new behaviour needs a test of the behaviour, not of the
  implementation.
- **Few dependencies, and each one argued for.** The pages have no runtime
  dependency at all — `test/packaging.test.ts` fails if either workspace grows
  a `dependencies` entry — and no framework; the grid page carries xterm.js,
  vendored at build time. The engine has no async runtime and links a watcher
  crate only behind its `watch` feature. A pull request that adds a dependency
  on either side needs to argue why the thing cannot be written in fifty lines,
  and the answer has been no every time so far — including for the tree layout.
- **Metadata only.** No prompt, response, thinking block, tool input or tool
  result body may ever be parsed into memory, put into what the canvas
  receives, or shown in the UI. The transcript reader keeps a closed list of
  fields; adding to it is a deliberate decision, not a convenience. Two leak
  tests guard this (`crates/nazar-core/tests/history_leak.rs` and the
  extractor's own).
- **Read-only.** Nazar does not write, move, copy or delete anything of yours.
  `crates/nazar-core/tests/no_writes.rs` enforces it statically: no source in
  the engine — and not `apps/desktop/src/titles.rs`, the shell's reader of
  session files — may name a filesystem API that could write. A test that needs
  files lives under `crates/nazar-core/tests/` and writes into a temporary
  directory. `test/no-writes.test.ts` keeps the pages from importing anything
  from Node at all. Build tooling under `scripts/` is exempt, because it is not
  shipped.
- **Pinned paths.** Any path the engine reads under `~/.claude`, `~/.nazar` or
  `~/.codex` must have a row in
  [docs/pinned-internal-formats.md](docs/pinned-internal-formats.md), with the
  fields used, the Claude Code version it was observed under, and a fixture.
  `crates/nazar-core/tests/pinned_paths.rs` reads the engine's path literals and
  fails on one that is not listed. Add the row first.
- **The port's record is kept.** `crates/nazar-core/PORTING.md` lists every
  place the Rust engine differs from the TypeScript it replaced, on purpose. A
  change that adds one adds a line there.
- **Generated files are checked.** `package-lock.json` is regenerated with
  `npm install --package-lock-only`, and `npm test` fails if its version or any
  workspace's no longer agrees with `package.json`, `Cargo.toml` and
  `apps/desktop/tauri.conf.json`, or if the root manifest becomes publishable.
  The licence allow-list lives in `deny.toml` and nowhere else;
  `scripts/check-licenses.mjs` reads it.
- **No AI attribution in commits or pull requests.** No `Generated with …`
  trailer, no `Co-Authored-By:` for a model or an assistant, no session links.
  Write the message in your own voice; the history is a record of decisions, not
  of tooling.

## Fixtures

`fixtures/` holds sanitized samples of everything Nazar reads, so the parsers
can be tested without a live Claude Code session. If you add one:

1. **Sanitize it by hand.** Replace every identifier with a placeholder: uuids
   become `00000000-0000-4000-8000-…`, agent ids become `a0000000000000001`,
   message and request ids become `msg_000…` / `req_000…`. Replace prompt,
   response and thinking text with `"[redacted]"`. Working directories become
   something like `C:/proj/example`.
2. **Record what you removed** in [fixtures/README.md](fixtures/README.md), so
   the next person knows what the fixture is standing in for.
3. **Pass the gate.** `npm test` walks every file under `fixtures/` and fails on
   an email address, a home path on any of the three platforms, the maintainer's
   handle, or any hexadecimal run of 32 characters or more that is not all
   zeroes. It also checks that every JSON and JSONL fixture parses.

Do not commit a capture straight off a machine. `*.raw.json`, `*.raw.jsonl` and
`fixtures/local/` are gitignored for exactly this reason — use them for your own
working copies.

## Pull requests

- Branch off `main`, keep the change focused, and say what you observed rather
  than what you assumed. Measurements are welcome; this codebase is full of them.
- If your change depends on a Claude Code internal shape, say which version you
  observed it under and on which platform.
- CI builds and tests the pages on Windows, Ubuntu and macOS, tests
  `nazar-core` and `nazar-shell` on all three and on Linux arm64, and lints,
  builds and tests the application on Windows and on Linux (x86-64 and arm64).
  All of it must be green.

## Reporting a bug

Your operating system, the Nazar version (the sidebar's About) and your Claude
Code version (`claude --version`), and what the canvas says — an empty canvas
names why it is empty. A screenshot helps; the canvas redacts working
directories, but read it before you attach it.

Security issues go through [SECURITY.md](SECURITY.md), privately, not into a
public issue.

## Licence

By contributing you agree that your contribution is licensed under the MIT
licence, the same as the rest of the project.
