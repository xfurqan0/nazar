# Nazar 0.3.0

**Keep a nazar on your agents.** A desktop application that draws every running
Claude Code session and Codex thread on your machine, its subagent tree, and
every past session Claude Code still keeps a transcript for — in a window and
in the tray.

**Nazar is a desktop application only from this release.** The data engine is
Rust and runs inside the application, so nothing else needs to be installed —
no Node. The `npx @xfurqan0/nazar` browser mode, the npm package, `nazar doctor`
and the ssh remote machines are gone. **Your canvas starts afresh once**: the
layout, tabs, notes, names, colours and theme you arranged under an earlier
version belonged to the old page's address and are not carried over.

- **Windows** — `nazar-desktop_0.3.0_x64-setup.exe`. Unsigned, so SmartScreen
  warns on first run: *More info · Run anyway*.
- **macOS** — one `.dmg` for Apple silicon, one for Intel; take the one that
  matches your machine, and macOS 12 or newer. They are ad-hoc signed and not
  notarised, so Gatekeeper will refuse a normal double-click: **right-click the
  application and choose Open**, then Open again in the dialog, and macOS
  remembers the decision for that copy.
- **Linux** — an `.AppImage` that runs anywhere with glibc 2.35 or newer, and a
  `.deb` for Debian and Ubuntu that declares its dependencies, in an x86-64
  and an arm64 flavour each; `uname -m` says which pair is yours. A download
  arrives as a zip and a zip carries no executable bit, so the AppImage needs
  it back: `chmod +x nazar-desktop_*.AppImage`.

**The Windows installer is the one bundle that was started and driven by
hand.** The macOS and Linux bundles are compiled, linked and tested in CI, and
nobody has yet opened this desktop-only build on either and watched the canvas
fill. If one of them does not start for you, an issue with the operating system
and its version is the most useful thing you can send.

[docs/PLATFORMS.md](https://github.com/xfurqan0/nazar/blob/main/docs/PLATFORMS.md)
says exactly what each of the three gets.

## New in this release

- **No Node, no server, no port.** The engine that reads Claude Code's files is
  Rust inside the application. Nothing listens on a TCP port any more, and the
  canvas is the application's own page rather than one served on a loopback
  address.
- **Terminals inside the window, on Windows, behind a switch that is off on
  install.** With it on, the window holds a grid of terminals beside the
  canvas; two more switches, also off, start `claude` or `codex` in each new
  one. A terminal knows which session runs in it, so *go to terminal* on a card
  whose session lives in the window makes that terminal's frame glow instead of
  raising another window. Nothing is ended without a question that names the
  agents still running.
  [docs/PANES.md](https://github.com/xfurqan0/nazar/blob/main/docs/PANES.md)
  describes the module.
- **The canvas zooms from 25 % to 200 %**, and the mouse wheel zooms smoothly.
- **A transcript append reaches the canvas faster** where the filesystem can be
  watched, instead of waiting for the next poll.
- **English only.** The other five languages are gone.

## What it does

- One node per running session, with its subagents as a tree underneath.
- A prominent banner on any session waiting for a permission prompt.
- Exact token counts, deduplicated by `(message.id, requestId)` — a naive sum
  inflates output tokens by up to about 2.5x.
- Cards you place yourself, on tabs and projects of your own, with names,
  sticky notes, four themes and your own frame colours.
- A History panel that opens any past session as a frozen tree with per-agent
  duration and tokens, grouped by project.
- Usage limits, cost and context window, when the sibling tool that owns the
  status line is installed — and nothing at all when it is not.
- Metadata only: no prompt, response or tool input is ever read.

## Known limits

- Usage limits, cost and the context window come from Claude Code's status
  line, which means installing [nazar-tray](https://github.com/xfurqan0/nazar-tray)
  or its wrapper. Without one the bead is hidden and the two card rows are not
  drawn — nothing is shown as `0`.
- Claude Desktop and VS Code sessions do not appear.
- A subagent's node appears when its transcript starts.
- Transcript writes are asynchronous, so totals lag by seconds — the age of the
  last write is shown.
- History reaches back only as far as Claude Code's own retention.
- The terminals inside the window and the jump to a terminal are Windows-only.
  The jump raises the window and, on Windows Terminal, selects the session's
  own tab within it; when several windows could be the same session it raises
  nothing and says so rather than guessing.
- On Linux the tray is a menu only — the desktop environment owns the click —
  so *Open · Refresh · Quit* is the whole tray interaction and the window is
  opened from the menu.
- No bundle is signed the way a desktop trusts on sight: the Windows installer
  is unsigned and SmartScreen warns on first run, and the `.dmg` files are
  ad-hoc signed rather than notarised, so the first launch needs the
  right-click · Open above.

Full list in the [README](https://github.com/xfurqan0/nazar#known-limits).

MIT licensed.
