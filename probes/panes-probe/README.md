# panes-probe — N-WP22, measured first

Three questions that decide how the panes module (`docs/PANES.md`) is built, answered by
running them. **Not product code.** This folder is a Cargo workspace of its own, so
`cargo build -p nazar-desktop`, the root `Cargo.lock` and the npm package never see it. The
probe has its own Tauri identifier (`io.github.xfurqan0.nazar.panes-probe`) and no
single-instance plugin, so it runs beside an installed Nazar without touching it.
Windows only. The results are logged in `docs/PROJECT.md` §8 (2026-10-29, N-WP22).

## Build

```powershell
cd probes/panes-probe
npm ci                  # xterm.js 6.0.0 and @xterm/addon-webgl 0.19.0, for the probe pages only
npm run vendor          # copies their built files into web/vendor/ (gitignored)
cargo build --release   # target/ inside this folder
```

Every probe drives itself, writes `results/<mode>.json`, prints it and exits. A watchdog
ends any probe that has not finished in a few minutes.

## Q1 — how the grid page and the canvas share one window

The canvas is played by a stand-in (`canvas/`, served by `src/canvas_server.rs` on
`127.0.0.1:47613`) that sends the real server's `Content-Security-Policy`
(`packages/server/src/http.ts`, `--shell-ipc`). `privileged` stands in for every command
that would spawn a process; `canvas_ping` for the canvas's own commands.

```powershell
.\target\release\panes-probe.exe a     # A: one window, two child webviews (tauri `unstable`)
.\target\release\panes-probe.exe b     # B: one local page that frames the canvas
```

Run `a` before `b`: B reads a `localStorage` key A's top-level canvas wrote, which is how it
measures whether a framed canvas keeps the user's arrangement.

What each records:

- **Who may call what** (`canvasSecurity`, `panesSecurity`, `hostSecurity`,
  `canvasFrameSecurity`): every command tried from every page, granted or refused by the ACL.
- **A, the canvas's webview showing the app's own origin** (`canvasFramesAppPage`,
  `canvasNavigatesToAppPage`, `canvasNavigatesWithGuard`): the page on 127.0.0.1 frames, then
  navigates to, `http://tauri.localhost/panes-a.html`, and that page tries the
  webview-scoped and the window-scoped (`capabilities/window-scoped.json`, the anti-pattern)
  command. The third run has an `on_navigation` guard on.
- **The postMessage path** (`canvasPostMessagePath`, `canvasFramePostMessagePath`): the
  canvas makes `fetch` fail, which switches Tauri's IPC script to `window.ipc.postMessage`,
  and tries again.
- **B, `frame-ancestors 'none'`** (`frameAncestorsNone`): whether a frame served with the
  real server's header runs at all.
- **Layout and resize** (`layouts`): the grid alone, side by side again, and a window
  resize; how long until each page saw its new size.
- **Keyboard focus** (`focus`): click one side and type, click the other, click back; and,
  in A, `Webview::set_focus`. **This needs the probe's window in front, and the probe never
  asks for that** — input sent while another application is in front would land in it. Run
  with `--focus-wait 30` and click the window within 30 s; without it the step is skipped
  and says so. Every click and keystroke is preceded by a check that the foreground window
  is the probe's and that the point clicked belongs to it.

## Q2 — portable-pty, a Channel per terminal, and a job object

```powershell
.\target\release\panes-probe.exe pty [--cwd C:\some\folder]
pwsh -File scripts\run-job-test.ps1
```

`pty` opens `pwsh` (else `cmd`) in `--cwd` (default: the temp folder) at 120×30, streams it
to xterm.js over one `tauri::ipc::Channel` as raw bytes (reads coalesced to at most one send
per 8 ms while busy, `src/pty.rs`), and measures:

- `cwd`: the folder the shell reports.
- `resize`: four sizes; what `$Host.UI.RawUI.WindowSize` says after each.
- `latencyMs`: a no-op `invoke`, keystroke→echo on the page, and keystroke→first read in Rust.
- `flood`: a one-line PowerShell command (typed, so no execution policy applies) builds
  100,000 numbered 100-byte lines (10 MB) and writes them in one `[Console]::Out.Write`;
  bytes and lines that reached the page, MB/s from the first line to the end marker, parse
  backlog, animation-frame gaps. Once with the WebGL renderer and once with the DOM one.
- `answersQueuedBeforeOpenReturned`: portable-pty opens ConPTY with
  `PSEUDOCONSOLE_INHERIT_CURSOR`, so ConPTY's first bytes are a cursor-position query and the
  shell waits for the answer. xterm.js can answer before `pty_open` has returned an id; the
  page queues such answers (`web/pty.js` says why). A non-zero count is that race, caught.
- `open`: the spawn record — pid, spawn→job-assignment gap, and the descendants the
  post-assignment sweep found outside the job (the race; see `src/pty.rs`).

`scripts/run-job-test.ps1` starts `panes-probe job`, which opens a shell, assigns it to a
kill-on-close job object and starts three grandchildren from it (a hidden `pwsh` via
`Start-Process`, a `ping` orphaned by `cmd /c start /b`, and a `Start-Job` host with `ping`
under it), then writes `results/job-pids.json`. The script kills the probe with
`taskkill /F /PID <its pid>` — never by image name — and looks for every recorded process at
250 ms, 1 s, 3 s and 10 s, matching pid and creation time. Result: `results/job-result.json`.

`cargo deny` over this graph, with the repository's policy:

```powershell
cargo deny --manifest-path Cargo.toml --config ../../deny.toml check
```

## Q3 — how many WebGL renderers WebView2 keeps alive

```powershell
.\target\release\panes-probe.exe webgl
```

Opens 40×8 xterm.js terminals with `@xterm/addon-webgl` one at a time until a context is
lost, and eight more after that. Records the canvas's own `webglcontextlost` (immediate) and
the addon's `onContextLoss` (fired after xterm.js gives up waiting for a restore), which
terminal lost its context and how many were open, and — for each one that lost it — whether
the terminal went on drawing with the DOM renderer after the addon was disposed.
