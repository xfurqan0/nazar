# Security

Nazar reads the files an AI coding agent leaves on your disk. That is a category
of tool that can leak your work by accident, so this page is specific about what
it opens, what it refuses to open, and what leaves the machine.

Nazar is one desktop application. The data engine that reads those files
(`crates/nazar-core`, Rust) runs inside it, and the canvas is the application's
own page. There is no server, no listening port and no Node process — up to
0.2.0 there were all three, and the sections below say what replaced each.

## What Nazar reads

Nazar reads from **four roots** and runs **one command**. Most of it is under
Claude Code's own configuration directory (`~/.claude`, or wherever
`CLAUDE_CONFIG_DIR` points). Codex's rollouts are under `~/.codex`. Two optional
files belong to the sibling project nazar-tray and live under `~/.nazar` (or
`$NAZAR_HOME`). One file is inside your own repository.

| Source | What is taken from it |
|---|---|
| `claude agents --json` | pid, working directory, kind, status, and what a waiting session is waiting for |
| `~/.claude/sessions/<pid>.json` | pid, session id, working directory, start time, kind, name, status, timestamps, version |
| `~/.claude/projects/**` | directory listings, and from transcripts: line type, timestamps, uuids, model, effort, token counts, message and request ids, tool **names**, and the agent id a launch record carries |
| `~/.codex/sessions/**`, `~/.codex/thread-writer-locks` | from rollouts: ids, model, effort, working directory, token counters, turn and tool-call brackets and tool **kinds**; from the lock directory, the listing only |
| `~/.nazar/statusline/<session_id>.json` | the run's cost, how full its context window is, the effort level, the model name and id, and the rate-limit windows. Written by `nazar-statusline`, a nazar-tray binary |
| `~/.nazar/limits.json` | one percentage, state and reset time per provider window, plus the plan name. Written by nazar-tray |
| `<cwd>/.claude/settings.json`, `<cwd>/.claude/settings.local.json` | `statusLine.command`, and nothing else in the file |

The two files under `~/.nazar` are **optional and read-only**. Their readers
list, stat and read through the engine's read-only helpers (`files::list_dir`,
`files::stat`, `files::read_text`), files are opened with `File::open` and
nothing else, and `crates/nazar-core/tests/no_writes.rs` fails the build if any
source in the crate names an API that could write. A
capture is the *whole* status-line payload, so it also carries `cwd`,
`transcript_path`, `scratchpad_dir`, `workspace.*` and `session_name` — none of
which is read, because the parser builds a new value from a closed list rather
than filtering a parsed one, and a leak test plants a sentinel in every one of
those fields and fails if it appears anywhere in the output
(`crates/nazar-core/src/statusline_captures.rs` and
`tests/statusline_captures.rs`). `chain.json` sits in the same directory and is
skipped **by name** rather than parsed (`tests/lane_b_gates.rs` pins the skip).
On a machine with neither file the usage-limits bead is not drawn at all, the
two optional hover-card rows are not there, and nothing is shown as `0`.

The complete inventory, field by field, with the Claude Code version each shape
was observed under and the fixture that pins it, is in
[docs/pinned-internal-formats.md](docs/pinned-internal-formats.md). A test fails
the build if the engine names a home-relative path that is not on that list
(`crates/nazar-core/tests/pinned_paths.rs` reads every string literal under
`crates/nazar-core/src` that starts with `~/.claude`, `~/.nazar` or `~/.codex`).
The desktop shell's own readers — the jump's session titles and the window list —
are on the list by review rather than by that test.

## What Nazar never reads

- **Credential files.** `~/.claude/sessions/<pid>.<hash>.key` sits next to the
  session files. The reader accepts a file name of `<digits>.json` and nothing
  else, and a test asserts the skip. `~/.codex/auth.json` is never opened, and
  `tests/lane_b_gates.rs` fails if the Codex reader's code names it.
- **The user-level `~/.claude/settings.json`.** Not read, not written, not
  backed up, not touched. Up to 0.2.0 `nazar doctor` read one key of it; doctor
  is gone and its reader was not carried into the Rust engine. A *project's*
  settings file is a different file and is read; see below.
- **Message content.** No prompt, response, thinking block (or its signature),
  tool input, or tool result body is ever parsed into memory. The transcript
  reader builds a new value from a closed list of fields rather than filtering
  a parsed line, so a field that is not on the list is gone with the parse
  result. Only a `tool_use` block's **name** survives. The one exception is the
  opt-in task text — the human turn's own words, one line — described in the
  README, and with *recording mode* on the readers are built never to read even
  that.
- **Overflowed tool output** (`<session>/tool-results/*`): raw file contents,
  command output and fetched pages. Exactly the kind of leak Nazar exists not to
  be.
- **A transcript's `cwd`.** History knows a project by its directory slug alone,
  with your home prefix collapsed to `~`.

Two mechanical guards back this up: every string the extractor keeps is capped
at 200 characters, because every field on the list is an id, a model name, a
timestamp or a tool name; and two leak tests fail if a sentinel — or a word
sampled at test time from a real transcript's own prose — appears anywhere in
the output (`crates/nazar-core/tests/history_leak.rs`, which runs ten real
transcripts from the machine it is run on and skips, saying so, on one that has
none).

### The one file Nazar reads inside your repository

Claude Code merges a project's settings over the user's. So a repository that
sets its own `statusLine` does not chain to the `nazar-statusline` wrapper — it
*replaces* it, for every session started in that directory. The wrapper never
runs, no capture is written, and cost and context are missing on exactly those
cards and no others, on a machine where everything is installed correctly. That
is undiagnosable from the canvas, so Nazar reads `<cwd>/.claude/settings.json`
and `<cwd>/.claude/settings.local.json` in order to say so.

**One key leaves the parser and it is `statusLine.command`**, capped at 200
characters (`project_settings::MAX_COMMAND_LENGTH`). `permissions`, `hooks`,
`env`, `model`, `apiKeyHelper`, `mcpServers` and everything else in those files
are never named by the reader. A file over 16 MiB is refused unread. The files
are read only for a session that has been alive past 90 seconds with no capture
(`CAPTURE_GRACE_MS`) — a session four seconds old has not necessarily had a
status-line redraw yet — and the answer is cached per directory for five
minutes. Malformed JSON reads as "this project says nothing", not as an error: a
settings file somebody is half-way through editing is not evidence of anything.

## What leaves your machine

Nothing.

- **Nazar listens on no port.** Up to 0.2.0 the canvas was served by a Node
  process on `127.0.0.1`, behind a `Host` allow-list. Now the canvas is the
  application's own page and reaches the engine through Tauri commands, inside
  the one process; there is no socket for a page on the open internet, or
  another program on this machine, to reach.
- The canvas page carries its own policy, `default-src 'none'`, scripts and
  styles from the page's own origin only and no inline script or style; the only
  connections it may make are Tauri's two IPC addresses. No CDN, no web font, no
  analytics, enforced by the webview rather than by convention.
- There is no telemetry, no crash reporting, no update check and no account.
- Nazar makes no network request of any kind, and never reads a credential,
  token or keychain entry to obtain one. The two links the canvas shows — the
  repository, and how to get usage limits — open in your own browser when you
  click one, and nothing is sent with them (see the opener below).

## What Nazar writes

Nothing of yours. No change to Claude Code's or Codex's settings, no cache, no
state file, and no modification, copy, move or deletion of anything under
`~/.claude`, `~/.codex` or `~/.nazar`. Transcript retention stays Claude Code's
(`cleanupPeriodDays`), and Nazar does not extend it.

That is enforced statically rather than promised:
`crates/nazar-core/tests/no_writes.rs` reads every source of the engine — unit
tests included — and the desktop application's one other reader of those
stores, `apps/desktop/src/titles.rs` (the jump's session titles), and fails on
any API that could create, modify, move or delete a file: `std::fs` and
`std::io` writes, `OpenOptions`, and their Win32 and `libc` equivalents. A
runtime test proves one code path did not write; this proves none of them can.
`tests/lane_a_gates.rs` adds that only the `claude agents` runner may start a
process.

**The application writes exactly one file of its own**: `desktop.json`, in
`%APPDATA%\nazar` on Windows and `$XDG_CONFIG_HOME/nazar` or `~/.config/nazar`
elsewhere (or `$NAZAR_HOME`). It holds whether you asked the system to start
Nazar at login, the *recording mode* switch, the terminals' switches, and — with
the terminals switched on — per canvas tab, how the terminals were arranged and
the folder each one was opened in: paths on your machine, and never anything a
terminal showed, typed or ran; a restart opens plain shells in those folders and
never an agent. It is a *different file* from `%APPDATA%\nazar\config.json`,
which belongs to the sibling project nazar-tray; they share a directory and
nothing else. Turning *start with Windows* on also adds an entry under
`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, and turning it off removes
it.

The canvas keeps its own workspace — layout, tabs, notes, names, colours, theme,
sounds and its task-text choice — in the webview's `localStorage` on the
application's origin (`http://tauri.localhost` on Windows, `tauri://localhost`
on macOS and Linux). The terminals' page shares that origin, and therefore that
storage, and stores nothing in it. Neither page loads anything from anywhere
else.

## What the canvas can reach

The window holds two pages, each in a webview of its own: the canvas
(`canvas/index.html`, in the webview labelled `canvas`) and, when the terminals
module is on, the grid (`panes.html`, in the webview labelled `panes`). Both are
the application's own pages, on its own origin. Four rules keep them apart, and
each one is there because the one before it is not enough on its own:

1. **Grants are by webview, never by window.** What the canvas may ask is listed
   in `apps/desktop/capabilities/canvas.json` — nineteen permissions: Tauri's
   event listen and unlisten, and seventeen commands of the application's own,
   each named one at a time (what the shell is, the jump, the start-at-login
   switch, the recording-mode switch, `open_link`, the five data commands below,
   and the five the terminals module gives the canvas). It has no filesystem,
   shell, dialog, opener or network permission of any kind, no plugin, and not
   `core:default`. Neither capability has a `remote` block: no address outside
   the application can be granted anything.
2. **Every canvas command checks its caller.** The calling webview must be
   `canvas` *and* the page in it must be the canvas page
   (`apps/desktop/src/webviews.rs`, `from_canvas_page`); the same commands
   called from the panes page, or from any other page that found its way into
   that webview, are refused.
3. **Each webview may show one page.** The canvas's webview may navigate to
   `/canvas/index.html` on the application's origin and nowhere else; the panes
   webview to `/panes.html` and nowhere else
   (`nazar_shell::panes::{canvas_may_navigate, panes_may_navigate}`), with no
   port and no credentials in the address. A link the canvas draws never
   navigates its webview.
4. **Data is answered, never pushed.** The canvas reads the engine through five
   commands — `state_subscribe` and `state_next` (the whole state, then each
   change and each ended session, as a long poll of up to 20 seconds),
   `history_list`, `history_ids` and `history_open` — and each answer goes to
   the page that asked. Nothing is emitted as an event and nothing is evaluated
   into a page: Tauri's `emit_to` still evaluates a payload into every webview
   that listens with the default target, and a large `Channel` message — and, on
   the fallback IPC path, a large object answer — is parked in an
   application-wide queue that any page can fetch from by number. That is why
   every answer is a JSON **string**, which is handed straight back to the
   caller, and why the terminals' output is cut into small messages for the same
   reason (`docs/PANES.md`). An error is one of two words, `not-found` or
   `unavailable`, never a path.

**The opener is an allow-list of two.** A webview has no browser to hand a link
to, and an opener a page could hand any address to would be a way to start
whatever program a URL handler names. So the canvas names a link — `repository`
or `usage` — and `apps/desktop/src/opener.rs` holds the two addresses, both on
`https://github.com/xfurqan0/nazar`. Any other name is refused, and nothing the
page sends reaches a command line: the platform's own URL handler is started
with the constant address and no shell string.

## The jump

**The jump is the one thing Nazar does that acts outside its own window**, so it
gets the longest section on this page. It reads the process table, walks up from
a session's pid, and raises a window. It types nothing into that window and
starts no process — `wt.exe` is never invoked, even though its `focus-tab`
subcommand would work, and a test asserts the jump creates no process at all. It
runs only from a gesture you made, which is also what makes it work at all:
Windows lets a process take the foreground when it already has it, so a jump can
never fire from a timer or from the engine.

**It uses UI Automation.** `apps/desktop/src/jump.rs` calls
`CoCreateInstance(&CUIAutomation, …)`, collects `IUIAutomationElement`s, and calls
`GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>` and `Select()`. That is
the accessibility interface `inspect.exe` uses: a cross-process read of another
application's UI tree *and* a change to its selection. So "sends no input to that
window" is true only in the narrow sense that no keystrokes are synthesized. What
it needs and what it grants: no elevation, the same view of the desktop a screen
reader has, at your own privilege level. It cannot reach a window running as
another user or as administrator.

**It is bounded.** The whole of that rung runs on its own thread under a
deadline, because a cross-process accessibility call blocks on another program's
UI thread. And it runs only for `TAB_HOSTS`, which is deliberately the single
entry `WindowsTerminal` (`crates/nazar-shell/src/tabs.rs`) — VS Code and Cursor
publish `TabItem` elements too, for *editor* tabs, and selecting one would be
confidently wrong.

**It excludes rather than guesses.** Every other **live** session's keys are
matched against the same tabs by the same matcher, and a tab another session
demonstrably owns is removed from consideration; only if exactly one is left
over is it raised. The exclusion is tab by tab, not window by window, so a
window holding two tabs keeps its unclaimed one (`crates/nazar-shell/src/tabs.rs`).
Liveness is part of the rule rather than an optimisation: a session that has
ended leaves its registry file behind, and letting a ghost claim a tab could
leave the *wrong* tab as the only one over. When several windows could still be
the session, nothing is raised and the canvas says how many it could not choose
between. "Another session" here means another Claude Code session, not a
Windows logon session.

**A jump also reads titles.** To learn what the other sessions are called it
reads `~/.claude/sessions/<pid>.json` and up to 1 MB from the tail of the
session's own transcript plus up to 32 others (`apps/desktop/src/titles.rs`,
`TAIL_BYTES`; `crates/nazar-shell/src/tabs.rs`, `MAX_OTHERS`). From each
transcript exactly two fields are read — `type` and `aiTitle` — and the scan
stops at the first title line it finds walking backwards. What leaves that
module is a list of candidate title strings for the matcher to compare. Nothing
is written, and `no_writes.rs` covers this file too. It resolves Claude Code's
directory the way the engine does, `CLAUDE_CONFIG_DIR` first.

## Before you share a screenshot

Working directories, session names and project labels do reach the canvas, and a
screenshot of it can end up in a bug report. They pass through a redaction gate
first (`crates/nazar-core/src/redact.rs`): credential-shaped strings
(vendor-prefixed keys, `--token=…`, bearer tokens, JWTs,
`https://user:pass@host`) are masked, the home directory is collapsed to `~`,
and the result is cut to 80 characters. Masking happens before truncation, so
the readable head of a token cannot survive the cut.

## Reporting a vulnerability

Please report privately, not as a public issue:

- Open a [private security advisory](https://github.com/xfurqan0/nazar/security/advisories/new)
  on the repository. That is the preferred route: it is private, it threads, and
  it produces a CVE if one is warranted.

Include what you did, what happened, your operating system, and the Nazar and
Claude Code versions (the version is in the sidebar's About; `claude
--version`). A screenshot of the canvas is useful; read it before you attach it.

Expect an acknowledgement within a week. This is a personal open-source project
with no security team behind it, so please treat that as a best effort rather
than a service level. Fixes land in a patch release, and the advisory is
published once the fix is out.

Nazar has no server side, no account system and no network surface, so the
interesting classes of report are: a path it reads that is not in the pinned
inventory; a way to make it write or delete something of yours; a way to get
message content onto the canvas with task text and recording mode as they are;
a page other than the canvas page that can use the canvas's commands, or a way
to make either webview show another page; a way to read one page's answers or a
terminal's output from the other page; and a way to make the opener start
anything but the two addresses it holds.

## Supported versions

Pre-1.0: only the latest released version is supported.
