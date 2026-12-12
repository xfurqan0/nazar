# Panes — every terminal on one screen, inside the Nazar window

> The design of the terminal module. Its work packages are N-WP22 – N-WP29 in
> [PROJECT.md](PROJECT.md) §6, and their log is §8 there. *Panes* is a working name: the
> word *workspace* already means the canvas's arrangement in `packages/ui/src/workspace.ts`.

*Parked on 2026-10-22 by the maintainer, described on 2026-10-27, started on 2026-10-29 on
the `panes` branch. The proposed answers below were accepted when the work was started.*

**What it is.** One screen that holds every terminal at once, each shrunk to fit. A new
terminal joins the grid and the others resize to make room for it, so nothing has to be
placed or sized by hand — but everything can be: a terminal is dragged by its title bar onto
another one's place, and resized from its edges and corners while its neighbours give way.
Inside a project tab, a new terminal starts in that project's folder. The canvas already shows
which agent and which subagent is running; this screen holds the terminals they run in, so
the picture and the work are in one window instead of a window per project.

**Why it is wanted.** Working on several projects today means opening a terminal per project
by hand, changing into its folder, and arranging the windows. Nazar can already tell you
which session needs you, but it cannot show you that session's terminal.

**Why it is parked rather than built.** It breaks the sentence PROJECT.md opens with: *"It
watches. It does not launch, control, or answer permission prompts."* A terminal pane spawns a
shell, so the program that owns it launches processes — and, with the switches below turned
on, agents — while §2 lists "a launcher, session manager" under what Nazar **is not**. That
line is not wrong; it describes the monitor. So the workspace is a **separate module** with
its own rules, and the monitor stays exactly what it is.

### Decided (maintainer, 2026-10-27)

- **Embedded, not external.** The point is seeing all of them on one screen, which separate
  windows of the user's own terminal cannot give.
- **The grid lays itself out, and the hand can override it.** It has no gaps and no overlaps,
  and it re-tiles on every terminal that opens or closes. On top of that:
  - **Move.** A terminal is dragged by its title bar and dropped on another; the two swap
    places.
  - **Resize.** Any edge or corner can be dragged. Every edge is a border shared with a
    neighbour, so whatever one terminal gains its neighbours lose by the same amount, and the
    screen stays full. A corner moves two borders at once.
- **Smaller means fewer columns, not a smaller font.** A terminal that shrinks keeps its font
  and reflows: its pseudo-terminal is resized to fewer columns and rows.
- **Both arrangements.** The grid can be a view of its own beside the canvas, or share the
  window with it; the user switches between the two.
- **The working directory is the project tab's folder.**
- **What a terminal runs is a setting.** An empty shell by default. One switch starts `claude`
  in every new terminal, another starts `codex` instead; turning one on turns the other off.
  Both are off on install, because with either one on, Nazar starts agents and not only
  shells.

### Answers to what was left open (proposed 2026-10-27, accepted 2026-10-29)

**1. Where it lives: in the desktop shell, off on install, with a page of its own.** Today the
window's one webview navigates to the canvas the Node server serves
(`apps/desktop/src/boot.rs`). The grid cannot ride on that page without shipping terminal code
to every browser-mode user, so it is the shell's own page, built from the shell's own assets,
and the npm package does not change by a byte. How the two pages share one window — a child
webview beside the canvas, or a shell page that frames it — is the work package's first
measurement. A separate application was considered and dropped: it would repeat the server
management, the tray and the single-instance guard the shell already has, for nothing.

*Since 2026-12-12 (PROJECT.md §8) there is no Node server, no browser mode and no npm
package*: the data engine runs inside the application, and the canvas is the application's
own page, `canvas/index.html`, in the webview labelled `canvas`, as the grid is
`panes.html` in the webview labelled `panes`. The answer above stands — the grid is still a
page of its own, in a webview of its own, granted its own commands — but the two pages now
share one origin, the application's, and the rules that keep them apart are the ones in
*Settled by N-WP26s* below.

**2. Sizes: a split tree, automatic until the hand touches it.**
- The layout is a tree of splits with ratios — what tmux, WezTerm, Windows Terminal and
  Terminator all use. Shared borders fall out of it; a swap exchanges two leaves; a corner
  drag changes two ratios at once.
- **While no size in a tab has been set by hand**, a new terminal rebuilds the tab as an even
  grid, as square as the count allows, so every terminal resizes — the behaviour described
  above. **Once one has**, a new terminal splits the largest terminal along its longer side
  and every other keeps the size it was given. Closing a terminal gives its space to its
  sibling. An explicit *even out* action returns the tab to automatic; nothing does it
  silently.
- **The floor is 80 × 24.** Codex documents 80 × 24 as its TUI's minimum; Claude Code documents
  none, but there are reports of it rendering broken on narrow terminals and of a render loop
  at a very small width. **Below the floor a terminal is scaled, not reflowed**: its
  pseudo-terminal stays at 80 × 24 and the pane draws it smaller, each pane on its own
  (`paneScale` in `packages/panes/src/tree.ts`), so twelve terminals still fit on one screen
  without breaking the agents inside them. **The floor stops no drag**: it only fixes the
  pseudo-terminal's minimum. A drag stops at a much smaller visual minimum — a quarter of the
  floor — so a pane stays visible and its title bar can still be grabbed. (A first version
  scaled the whole tab as one and clamped drags at the floor; with twelve panes on 1080p it
  left every column exactly on the floor and no column border free to move — N-WP23, §8.)
  Double-clicking a title bar zooms one terminal to the whole grid and back. Both numbers are
  measured with Claude Code and Codex before the work package lands.
- **A resize reaches the pseudo-terminal once, when the drag ends.** During the drag the pane
  is scaled. On Windows there are reports of Claude Code repeating earlier output after a
  console resize, so every resize Nazar can avoid is one it does not cause.
- **The arrangement is remembered per tab, in the shell's `desktop.json`**: the tree, the
  ratios and each terminal's folder — never its contents. The panes belong to the shell, not
  to a page, so they do not go into `localStorage` with the canvas's arrangement — which
  matters more since the two pages share one origin, and so one `localStorage`: the panes
  page stores nothing there. On the
  next start the terminals come back as fresh shells in their folders — **never as agents**,
  even with a switch on, because a program that starts agents by itself at login is a
  launcher — and only when the grid is first shown, not when the tray starts with Windows.

**3. Card and terminal: linked both ways, through the process tree.**
- A Claude card carries a pid. When that pid's ancestor chain contains a pane's shell —
  `nazar_shell::proc::ancestors`, from the same snapshot the jump already takes — the session
  runs in that pane. This also links a `claude` typed into a plain shell by hand.
- A Codex card has no pid (PROJECT.md §4). A `codex` process under a pane is matched to a
  rollout by folder and start time, and the link is drawn only when exactly one rollout
  matches; otherwise there is no link, because an unknown link is a state and not a guess.
- The jump becomes *show this pane* for linked sessions. The pane's title bar carries the
  card's name and bead, and a pane whose session waits for permission gets the same ring its
  card does. All of it is metadata the monitor already has — `waitingFor` from
  `claude agents --json` — so no terminal byte is read to know a session needs you.

**4. Tabs: a terminal belongs to the tab it was opened in.**
- A project tab shows its own terminals and opens new ones in its folder. The **All** tab
  (`ALL_TAB` in `packages/ui/src/workspace.ts`) and manual tabs open new ones in the home
  folder.
- **All shows every terminal**, each title naming its tab. A pseudo-terminal has one size, so
  a terminal reflows only in its own tab; anywhere else it is drawn scaled into its slot. A
  view switch therefore never resizes a pseudo-terminal.

**5. Lifetime: the shell owns the terminals, and they end with it.**
- Closing a pane ends its shell and everything under it. If the pane is linked to a running
  agent, Nazar asks first and names it.
- Hiding the window to the tray keeps them running: the window is a view, the shell process
  owns the terminals.
- Quitting Nazar ends them all, after one confirmation that lists the running agents. No
  daemon outlives Nazar in the first version — on Windows there is no tmux to lean on, and a
  daemon is a second long-lived program to install and trust. It can be a later entry.
- A crash must not leave orphans burning quota. On Windows every terminal goes into a Job
  Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`; the acceptance test is killing `nazar.exe`
  from Task Manager and finding no `claude` or `codex` left. Linux and macOS use their own
  equivalent.
- A terminal lives exactly as long as the page that opened it: reloading the grid ends its
  terminals, because their output channels belonged to the page that went (N-WP24). What
  comes back is the arrangement, as fresh shells, when the grid is next on screen (N-WP28).

**6. Platforms: Windows first, on blocks that are not Windows-only.** Like the shell and the
jump, it is built and accepted on Windows first. Every block below is cross-platform, so
Linux — the maintainer's laptop — is a CI job and a renderer check, not a port.

**Still open:** the module's name; the two floor numbers, measured with Claude Code and
Codex; keyboard focus moving between the canvas's webview and the grid's, which since the
typing fix is proven with real `SendInput` keys into the build's own window but still waits
for the maintainer's own keyboard, mouse and IME (PROJECT.md §8, the hand checklist); whether a grid hidden for a long time — behind the canvas, or with the window in the
tray — keeps up with its terminals' output once Chromium's intensive timer throttling
starts, which N-WP26 measured for seconds and not for minutes; and **Codex's real start
offset** — how long after `codex` starts its rollout's first timestamp lies — which decides
whether N-WP27's 120 s window links a real Codex at all (N-WP27's hand checklist).

**Settled by N-WP22 (2026-10-29, PROJECT.md §8):** the two pages share the window as **two
child webviews** (Tauri's `unstable` multiwebview), not as a local page that frames the canvas
— framing is refused by the server's own `frame-ancestors 'none'`, partitions the canvas's
`localStorage`, and leaves the framed canvas without Tauri's IPC everywhere but Windows. The
terminal commands are granted by **webview label** (`webviews: ["panes"]`, local only), never
by window: a window-scoped grant was measured reaching the app's own page loaded inside the
canvas's webview. Every terminal goes into one kill-on-close job object; none of fourteen
processes outlived the probe standing in for `nazar-desktop.exe` when it was killed. WebView2
keeps **sixteen** WebGL contexts per page and drops the oldest, so the grid budgets fourteen
and draws the rest with the DOM.

**Settled by N-WP24 (2026-10-29, PROJECT.md §8):** the terminals exist on Windows, behind a
debug build's `--panes` until N-WP26's switch. **Two child webviews on Windows only**: the
`unstable` feature turns even the canvas's own window into a child webview, so it is enabled
for Windows alone and Linux and macOS keep the window they had until N-WP29 measures it. Each
terminal is in **two** job objects — the one every terminal shares, which is the crash
guarantee, and one of its own nested inside it, which is what closing a pane terminates,
orphans included. The race before the assignment is bounded by a sweep, not closed; the sweep
only confines descendants younger than the shell, because pid reuse is real. A terminal's
channel ends with `{"exit": <code>}`. The process restricts its DLL search before anything
loads, so portable-pty's bare `conpty.dll` is never taken from the current folder or `PATH`.
And the application's own pages cannot be framed (`frame-ancestors 'none'`): a page framed
inside the panes webview would be granted the terminal commands.

**Settled by N-WP25 (2026-12-11, PROJECT.md §8):** the grid page is TypeScript in
`packages/panes/web/`, bundled into the shell's assets by the staging step, and everything it
decides is in `packages/panes/src/grid.ts`, pure and tested without a browser. **Columns and
rows come from one cell measured on both renderers**, the larger on each axis, so moving a
terminal between WebGL and the DOM never resizes its pseudo-terminal. **A resize reaches the
pseudo-terminal once, when the gesture ends** — a drag let go, or a window resize after 120 ms
of stillness — and only for a terminal whose columns or rows changed; meanwhile each terminal
is drawn at its last size, shrunk to fit its pane and never enlarged. **Zoom reflows**: the
zoomed terminal gets the whole grid's columns and rows, one resize in and one out; the others
are hidden, keep running, and are never resized while hidden. Escape restores only when the
keyboard is not in a terminal, where Escape belongs to the program. A press on a title bar
becomes a drag after 5 px, and dropping it on another pane swaps the two; a corner grip is
every interior crossing of two borders. **WebGL contexts are given back by hand**:
`@xterm/addon-webgl` 0.19.0 does not release its context on dispose, and WebView2 counts an
unreleased one against its sixteen until it is collected, so the page calls `loseContext` on
every context it stops using and counts them; a pane whose context the browser took stays on
the DOM. **Output is acknowledged**: a terminal's reader stops reading while 64 KiB of its
output has not been parsed by xterm.js (`pane_ack`), so a program writing faster than the page
draws is slowed as a real terminal slows it. Mouse reports go as bytes (`pane_write_bytes`).
Until N-WP26's views, a debug build's `--panes-alone` puts the grid over the whole window with
the canvas hidden. **Not settled:** the two floor numbers are still unmeasured with Claude Code
and Codex (answer 2 asked for it before this package landed; it moves to the maintainer's
checklist), and keyboard focus between the two webviews stays with N-WP26.

**Settled by N-WP26 (2026-12-11, PROJECT.md §8):** the terminals are reachable in a release
build on Windows, **behind a switch in the canvas's settings that is off on install**, and
with it off nothing of the module exists — no webview, no page — and the canvas fills the
window as before. Turning it on creates the grid's webview there and then; turning it off
while a terminal is open is **refused**, with a hint saying why, because a settings switch
does not end somebody's work. The settings are `desktop.json`'s `panes` object —
`enabled`, `agent` (`none`, `claude` or `codex`: the two switches are one value, so one on is
the other off) and `view` — read field by field, a value nobody knows reading as that
field's default. **Three views**, from the canvas's top bar and from the grid's own bar: the
canvas alone, the two side by side, the grid alone. A webview a view does not show is hidden
and **left where it was**, so the canvas alone resizes no pseudo-terminal (measured: zero) and
the hidden grid's terminals keep running. **The tab and its folder:** the canvas tells the
shell its tabs and the active one whenever they change (`set_tabs`), each project tab's root
in the redacted form it already has; the shell turns that back into a folder when a terminal
is opened — `~` is home, a cut or masked root or a missing folder opens at home and says it
fell back — and the panes page names a tab and never sends or receives a project's folder.
**Tabs in the grid** follow answer 4: one grid per tab plus All's; on All another tab's
terminal is *foreign*, laid out with the rest and drawn shrunk to its slot, never resized; a
tab switch resizes nothing (measured: zero), because every tab's grid is kept at the current
box whether it is shown or not; and a tab closed in the canvas leaves its terminals alive on
All, titled with its last name. **The agent switches** start the agent as the shell's first
command — `-NoExit -Command & 'claude'` in PowerShell, `/K` in `cmd` with the current folder
kept out of the command search — so the shell stays when the agent exits, and only a
terminal the person opens is affected: the grid opens none by itself any more, since with
the module on its page is created at every start, the hidden one at login included.
**Keyboard focus:** each webview's WebView2 controller reports when it takes the keyboard,
the shell remembers the last one, and `Focused(true)` gives it back — or, in a view that
shows only one, gives it to that one; a view switch moves it only while the window has the
keyboard, so it never takes the foreground from another application. **Release
hardening:** the acceptance hook that reads terminal text exists only when the shell says it
is a debug build, `pane_open` refuses a folder named by the page in a release build, and
`--panes` and `--panes-alone` are debug-only overrides that write nothing.

**Settled by N-WP27 (2026-12-11, PROJECT.md §8):** answer 3 holds as written, and **the
link is computed in the shell, from metadata only.** While the module is on, the canvas
sends `set_sessions` — its live, local sessions, each an id, a provider, a pid, the card's
name and state word, the start time and, for Codex, the redacted folder — whenever that list
changes; the shell keeps it in memory, never on disk or on its console, and forgets it when
the module goes off. Each terminal records its shell's pid, creation time and folder at
spawn. **Claude** is linked to the nearest pane shell among its process's ancestors (16 steps;
a program typed into a pane's PowerShell is at depth 1, through `cmd /c` at depth 2).
**Codex** is linked when a `codex`-named process under a pane — topmost in its branch, not
Codex's helpers — started in the pane's folder within 5 s before to 120 s after the card's
start, and only when exactly one card and one process match each other; the window is **not
measured** with a real Codex, and a `cd` after the pane opened is invisible to it. Three
creation-time checks keep a reused pid from linking: the shell must still be the process
spawned, a Claude process may not be younger than its session's start, and no parent on the
walk may be younger than its child. A linked pane's title bar, after its tab's name, carries
a bead in the card's state colour, the agent, the card's name and a count; a waiting session
rings the pane in the card's amber, colours copied from `theme.nazar.json`. **The jump becomes
*show this pane*** (`show_in_panes`): the grid is shown — from the canvas alone, the split
view **for that run only**, the stored view kept — the pane's tab comes forward, a zoom on
another pane is undone, the pane is marked and given the keyboard; anything not linked jumps
as before. The canvas names a session and never a terminal. The link is recomputed on a new
session list, a pane opening or closing, a shell exiting, a jump, and every 2 s only while
the module is on with a pane and a session (one pass ≈ 15 ms, nearly all of it the process
snapshot); with the module off there is no timer. What N-WP28's confirmation will name is
`nazar_shell::link::panes_with_agents`.

**Settled by N-WP26s (2026-12-11, PROJECT.md §8)**, a review's findings, each reproduced or
read before it was fixed, and these invariants now enforced. **No terminal byte ever leaves
the panes webview**: a channel message Tauri 2.11 judges too large to evaluate into its page
waits in one queue the whole application shares, and any webview — the canvas's included —
could fetch it by number with a command the access-control list does not check; so output
goes as JSON strings of base64, at most 6,000 bytes each and so always under the 8,192-byte
line for direct delivery (`nazar_shell::panes::output_messages`, with a test that no message
can reach it), and the queue never holds a terminal byte, whatever version of Tauri keeps
it. **Each webview shows its own page and nothing else**: as N-WP26s left it, the canvas's
webview navigated to the boot page and to `http://127.0.0.1:<the port of the server this
shell started or adopted>` and nowhere else. *Since 2026-12-12 there is no server and no boot
page*, and the canvas is the application's own page on the same origin as the grid, so the
rule is now one page per webview, by path: the canvas's webview may show
`/canvas/index.html` and nothing else, the panes webview `/panes.html` and nothing else
(`nazar_shell::panes::{canvas_may_navigate, panes_may_navigate}`), on the application's
origin with no port and no credentials. Without the second half, the canvas page loaded in
the panes webview would hold every terminal command. Every canvas command also checks that
the calling webview is `canvas` *and* that the page in it is the canvas page
(`webviews::from_canvas_page`). Neither capability has a `remote` block any more. **Each page
holds only what it calls**: `core:default` is gone from every capability (two since the boot
page went), leaving event listening and each page's own commands. **An opening terminal
cannot outlive its page**: every page load, module switch-off and quit starts a new
generation; a terminal still opening when that happens is ended as it reaches the table, and
a request from a page that has gone opens nothing. Besides those: every shell kind keeps the
current folder out of the search for a program named bare
(`NoDefaultCurrentDirectoryInExePath`), because an npm `.cmd` shim runs `node` under
`cmd.exe`; typing is queued and written by a thread of each terminal's own, in order, so a
program that stops reading blocks only its own terminal; the panes page's browser reload keys
are off and its browser menu is shown only inside a terminal; a project tab's folder is
looked at off the window's thread; a tilde root cannot leave home through a drive, a root or
`..`; a folder that will not open falls back to home; and the panes page is told a fixed
sentence, never a path, when a terminal does not open.

**Settled by N-WP28 (2026-12-12, PROJECT.md §8):** answer 2's last bullet and answer 5 hold
as written. **What is kept** is `desktop.json`'s `panesArrangement`, a key of its own beside
`panes` so a settings write and an arrangement write never carry a stale copy of each
other: per canvas tab, the split tree, its ratios, whether a hand set a size, and each leaf's
folder — the one the shell resolved when it spawned that terminal's shell, recorded with the
terminal. The page proposes the tree after a finished change (a terminal opened or closed, a
drag let go, a swap, *even out*, a tab the canvas removed; never during a drag) naming
terminals by the shell's ids, and the shell keeps only its own open terminals, each once and
in the tab it was opened for (All may hold a removed tab's), with the folder it recorded. The
file is read as untrusted input (`nazar_shell::arrangement`): 32 tabs, 64 leaves a tab, 16
levels, 1,024-character absolute local folders; anything past the bounds dropped whole, a
malformed node with its subtree. **What comes back**, only when the grid is on screen —
module on, a view that shows it, the window shown — and per tab the first time the page shows
it: a tree of *slots*, never folders, each opened by `pane_open {slot}` as a plain shell in
its stored folder, or at home with `fellBack` when the folder has gone; **never an agent**,
whatever the switch, and nothing typed. A start in the tray, the canvas view and a tab not
shown yet bring nothing back and lose nothing: only a tab the page has taken up in its
lifetime (its generation) may be changed by it. An arrangement for a tab the canvas no
longer has is not restored, and is forgotten only when the canvas reports its tabs in that
run. **What ends**: `pane_close` asks the shell first, and the shell decides from the process
tree — the links N-WP27 draws, plus a `claude`/`codex` executable under a pane no card
accounts for (`nazar_shell::link::would_end`); anything that would end comes back as a
question naming each agent by provider and card name, drawn by the page in a `<dialog>` that
opens on *keep them running*, where Escape is the same answer. *Close all* in the bar closes
a tab's worth (on All, every terminal) with one question; the tray's Quit asks one question
naming every agent, after bringing the window and the grid forward. **A quit the page cannot
ask** — not drawn within 5 s — is called off and ends nothing; a second Quit within a minute
then quits (`nazar_shell::quit`). An OS shutdown or logoff never comes through any of it.
The window's close button still hides. **Measured, not designed:** tao 0.35 leaves its event
loop only at the first paint after an exit request, which with terminals drawing took 0.5 to
18.7 s; the shell now does the exit work itself 2 s after a quit if the loop has not.

**Settled by the first hand test (2026-12-12, PROJECT.md §8):** nothing typed on a real
keyboard reached a terminal, and no script had ever typed — they all wrote through
`pane_write`. **The cause was a focus loop**, and it replaces N-WP26's keyboard rule: Tauri's
multiwebview mode reports a child webview taking the keyboard as the window's
`Focused(true)`, the same event Alt+Tab gives, and the shell answered every one by focusing
the remembered webview again, which WebView2 answered with a loss and a gain — 250 to 300
focus and blur events a second in the grid's page, a focus report written to the shell with
each, and every key lost, with the cursor blinking throughout. Two starts in three with the
grid on screen looped. **The shell now knows which webview holds the keyboard** — WebView2's
`GotFocus` and `LostFocus` (`nazar_shell::views::Keyboard`) — and `Focused(true)` gives it
only when neither does: the window itself has it, after Alt+Tab, the taskbar or the tray. A
view switch and *show this pane* move it only while the window is the **foreground window**;
tao's `is_focused`, which they asked before, is false whenever a child webview holds the
keyboard, so neither could move it while the person was in a page. **The proof is real
input**: `scripts/panes-keyboard-acceptance.mjs --os-input` clicks and types with `SendInput`
into the build's own window, checked to be the foreground window before every key, in split,
grid, after view and tab switches, after the question was kept, after *show this pane* with
no click, and in a restored terminal, plus Backspace, Left, Turkish letters, AltGr characters
and Ctrl+C stopping a program; without the flag it types over DevTools and catches the loop
by counting focus events. **Show this pane glows**: the pane's frame in the accent, two
750 ms pulses, or a still highlight for as long when `prefers-reduced-motion` asks; the card
menu's *Go to terminal* takes the same path as the double-click. **The application is English
only** since the same day: the question, Close all and the tray read the canvas's one
`packages/ui/strings.json`.

### Building blocks (surveyed 2026-10-27)

- **Pseudo-terminal: [`portable-pty`](https://github.com/wezterm/wezterm/tree/main/pty)**
  (MIT, from WezTerm; ConPTY on Windows, resize supported), used directly. `tauri-plugin-pty`
  is too young to depend on: its docs.rs build failed at 0.1.0.
- **Transport: one Tauri [`Channel`](https://v2.tauri.app/develop/calling-frontend/) per
  terminal**, raw bytes, reads coalesced — since N-WP26s as base64 strings small enough to be
  evaluated straight into the panes page, never parked where another webview could fetch them. Tauri's own docs put events at small JSON payloads
  and channels at ordered streams. The bytes go from Rust to the grid page and nowhere else.
- **Renderer: xterm.js**, bundled into the shell's assets. Version 6.0.0 removed the canvas
  renderer, leaving WebGL or the DOM. Chromium and WebKit have capped live WebGL contexts per
  process and drop the oldest past the cap (16 in the sources found, which are old — measure
  on WebView2), so WebGL goes to the visible, larger terminals and the rest fall back to the
  DOM on `onContextLoss`. On Linux, Tauri documents WebKitGTK graphics-driver problems, so the
  DOM renderer is the safe default there until measured.
- **Layout: written by hand**, as the rest of Nazar's layout is. The libraries found are
  React-only (react-mosaic), or built around tabbed dock groups rather than a gapless grid
  (dockview, golden-layout). react-mosaic's tree of splits is the data model to follow.

### Prior art (surveyed 2026-10-27)

Many tools run several agent CLIs side by side; none was found doing all of this. The closest:

| Project | License · platform | What to take | What to avoid |
|---|---|---|---|
| Termspire (eraycoskunai) | MIT · Electron, Windows-first | Auto grid, drag to swap, per-pane folder and start command — the closest to this entry | Status read by regex from terminal output, which the metadata rule forbids; a young project |
| OpenCove (DeadWaveWave) | MIT · Electron, Windows build | A worker process owns the pseudo-terminals and windows attach to it with a snapshot and a replay | Free canvas placement instead of a grid; status needs hooks installed |
| MulmoTerminal (receptron) | MIT · Node + browser | A grid of sessions coloured by state; a default-agent setting | tmux for persistence; Windows unconfirmed |
| AgentTerm (haibindev) | MIT · Electron, Windows | Fixed 1×1 – 4×4 grids | Fixed shapes, no shared-border resize |
| cmux (manaflow) | GPL-3.0 · macOS only | A ring around the pane that needs you | — |
| ccmanager (kbwo) | MIT · terminal UI, Windows | Proof that pseudo-terminals without tmux work on Windows | Sessions die with the app, by design |
| Paradev, formerly Superset | Elastic License 2.0 (source-available, not open source) · no Windows | A pseudo-terminal daemon that survives restarts | — |

Interaction references outside the agent space: Terminator (drag a title bar onto another
pane to swap), tmux (`select-layout tiled` as *even out*), Wave Terminal (many blocks in one
webview window). Claude Squad, agent-deck and Uzi assume tmux and so do not run natively on
Windows.

**What none of them does, as far as surveyed:** resizing from corners with every neighbour
giving way; a read-only monitor canvas and a terminal grid in one window on Windows; knowing
which pane needs you without installing hooks and without reading terminal output.

### What it inherits — the monitor must not change

- With the module off, nothing of it exists and nothing is spawned: no second webview, no
  page, no process. (This was written for `npx @xfurqan0/nazar` and browser mode, which never
  spawned anything; both are gone since 2026-12-12, and the module's switch is what carries
  the rule now.)
- Terminal bytes never reach the data engine or the JSON the canvas receives
  (`nazar_core::wire`), and are never parsed into state. A pane shows everything an agent prints; the monitor still reads none of
  it, and "metadata only" holds for everything Nazar itself stores or draws.
- The name is taken. `packages/ui/src/workspace.ts` already means the browser-local arrangement
  of tabs and cards, so the module needs another name, or every document has to say which
  workspace it means.
