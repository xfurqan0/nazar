// What the panes acceptance scripts share (N-WP24, N-WP25): starting a debug build hidden
// with a throwaway home, reaching its pages over WebView2's DevTools port, reading the
// process table, and resizing the build's own hidden window by handle.
//
// **Nothing here sends input to a window.** Pointer and key events go through the DevTools
// protocol into the build's own pages (`Input.dispatch*` on a page session), which reaches
// that renderer and nothing else. The one window touched by handle is the build's own,
// found by its pid and its title, and resized with `SWP_NOACTIVATE`; it is never shown.
//
// **Nothing is ended by name.** Processes are ended by a pid this script started, or by a
// pid recorded under that build whose creation time still matches.

import { execFileSync, spawn } from 'node:child_process';
import { closeSync, mkdirSync, openSync } from 'node:fs';
import path from 'node:path';

import { Cdp, evaluate, freePort } from './screenshots.mjs';

export { Cdp, evaluate, freePort };

export const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/* ---- processes, read with PowerShell ------------------------------- */

export function pwsh(script) {
  return execFileSync('pwsh', ['-NoProfile', '-NonInteractive', '-Command', `${script}; exit 0`], {
    encoding: 'utf8',
    windowsHide: true,
    maxBuffer: 64 * 1024 * 1024,
  });
}

/**
 * A JSON answer from PowerShell, which prints nothing for none and an object for one.
 *
 * `ConvertTo-Json` passes some control characters through unescaped, and the command line
 * of some process on the machine — not one of ours — carried one on N-WP25's first run, so
 * they are blanked before parsing. The answer is compressed onto one line, so no JSON
 * whitespace is lost.
 */
export function list(text) {
  const trimmed = text.trim().replace(/[\u0000-\u001f]/gu, ' ');
  return trimmed === '' ? [] : [].concat(JSON.parse(trimmed));
}

/** Every process on the machine: pid, parent, name, creation time, command line. */
export function processes() {
  return list(
    pwsh(
      'Get-CimInstance Win32_Process | ForEach-Object { [pscustomobject]@{ pid = $_.ProcessId; ppid = $_.ParentProcessId; name = $_.Name; created = $(if ($_.CreationDate) { $_.CreationDate.ToFileTimeUtc() } else { 0 }); cmd = $_.CommandLine } } | ConvertTo-Json -Compress -Depth 3',
    ),
  );
}

/**
 * Every process below `root` — **and only if it is younger than its parent.** A parent id
 * is just a number, and a number is reused: the first run of N-WP24's script counted a
 * chat client's helper, started the day before, as a child of one of its terminals,
 * because the helper's long-dead parent had had the same pid. The shell's own sweep
 * compares creation times for the same reason (`apps/desktop/src/panes.rs`,
 * `confine_stray`).
 */
export function below(all, root) {
  const byPid = new Map(all.map((p) => [p.pid, p]));
  const found = [];
  const frontier = [root];
  const seen = new Set([root]);
  while (frontier.length > 0) {
    const parent = frontier.pop();
    const born = byPid.get(parent)?.created ?? 0;
    for (const p of all) {
      if (p.ppid === parent && p.created >= born && !seen.has(p.pid)) {
        seen.add(p.pid);
        found.push(p);
        frontier.push(p.pid);
      }
    }
  }
  return found;
}

/** Whether a pid answers at all — `OpenProcess` underneath, no PowerShell. */
export function exists(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return error.code === 'EPERM';
  }
}

/**
 * Which of `recorded` is still alive, matching pid *and* creation time, so a pid the
 * system has already handed to somebody else is not mistaken for a survivor.
 */
export function survivors(recorded) {
  if (recorded.length === 0) return [];
  const ids = [...new Set(recorded.map((p) => p.pid))].join(',');
  const now = list(
    pwsh(
      `Get-Process -Id ${ids} -ErrorAction SilentlyContinue | ForEach-Object { $t = 0; try { $t = $_.StartTime.ToFileTimeUtc() } catch {}; [pscustomobject]@{ pid = $_.Id; created = $t } } | ConvertTo-Json -Compress`,
    ),
  );
  return recorded.filter((p) =>
    now.some((q) => q.pid === p.pid && (q.created === 0 || Math.abs(q.created - p.created) < 10000)),
  );
}

/** End a process this script started, by its pid. Never by name. */
export function endOwn(pid) {
  try {
    execFileSync('taskkill', ['/F', '/PID', String(pid)], { stdio: 'ignore' });
  } catch {}
}

/* ---- the build ----------------------------------------------------- */

/**
 * Start the build hidden, with a throwaway `NAZAR_HOME` under `scratch` and WebView2's
 * DevTools on a free port, and connect to it.
 *
 * N-WP28: `hidden: false` starts it with its window shown, as a person's start does — the
 * only start whose grid is on screen, and so the only one that brings an arrangement back.
 * `home` names the settings folder, so a second start can read what the first one wrote.
 */
export async function launch(exe, scratch, name, extraArgs, { cwd = scratch, env = {}, unset = [], hidden = true, home: homeName = name } = {}) {
  // Variables the build must not inherit from whatever started this script (N-WP26s's shim
  // check needs `NoDefaultCurrentDirectoryInExePath` absent, as it is on a default Windows).
  const inherited = Object.fromEntries(
    Object.entries(process.env).filter(([key]) => !unset.some((gone) => gone.toLowerCase() === key.toLowerCase())),
  );
  const port = await freePort();
  const home = path.join(scratch, `home-${homeName}`);
  mkdirSync(home, { recursive: true });
  const outFile = path.join(scratch, `${name}.out.txt`);
  const errFile = path.join(scratch, `${name}.err.txt`);
  const out = openSync(outFile, 'w');
  const err = openSync(errFile, 'w');
  const child = spawn(exe, [...(hidden ? ['--hidden'] : []), ...extraArgs], {
    cwd,
    env: {
      ...inherited,
      NAZAR_HOME: home,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
      ...env,
    },
    stdio: ['ignore', out, err],
    windowsHide: true,
  });
  closeSync(out);
  closeSync(err);
  const started = Date.now();
  let browser;
  while (Date.now() - started < 60000) {
    if (child.exitCode !== null) throw new Error(`${name}: the build exited with ${child.exitCode}`);
    try {
      const version = await (await fetch(`http://127.0.0.1:${port}/json/version`)).json();
      browser = version.webSocketDebuggerUrl;
      break;
    } catch {
      await sleep(200);
    }
  }
  if (!browser) throw new Error(`${name}: WebView2 never opened its DevTools port`);
  const cdp = await Cdp.connect(browser);
  return { name, child, pid: child.pid, cdp, port, home, started, errFile, outFile };
}

export async function pages(app) {
  const { targetInfos } = await app.cdp.send('Target.getTargets');
  return targetInfos.filter((t) => t.type === 'page');
}

export async function waitForPage(app, test, timeout = 60000) {
  const started = Date.now();
  while (Date.now() - started < timeout) {
    const found = (await pages(app)).find((t) => test(t.url));
    if (found) {
      const { sessionId } = await app.cdp.send('Target.attachToTarget', {
        targetId: found.targetId,
        flatten: true,
      });
      return { session: sessionId, url: found.url, targetId: found.targetId, ms: Date.now() - app.started };
    }
    await sleep(150);
  }
  return null;
}

/**
 * Wait until the canvas has painted its terminals switch, and answer whether it did.
 *
 * The switch is hidden until the shell has answered `get_panes`, and the canvas drops a
 * click that comes before that answer. No person can click a hidden switch; a script can,
 * and then the panes page never comes. N-WP28 looped N-WP27's first step, which clicked as
 * soon as the canvas was live: 8 of 20 release runs and 7 of 20 debug runs failed, every
 * one of them with the switch still hidden at the click, and every pass with it shown;
 * waiting for it first, 40 of 40 passed. The switch was painted 0–64 ms after the canvas
 * went live.
 */
export async function switchShown(app, canvas, timeout = 20000) {
  const started = Date.now();
  while (Date.now() - started < timeout) {
    try {
      const shown = await evaluate(app.cdp, canvas.session, `document.getElementById('panes-group')?.hidden === false`);
      if (shown === true) return true;
    } catch {}
    await sleep(50);
  }
  return false;
}

export const isCanvas = (url) => /^http:\/\/127\.0\.0\.1:\d+\//u.test(url);
export const isPanes = (url) => /^https?:\/\/tauri\.localhost\/panes\.html/u.test(url);

/** Call a command from a page, as data: `{ ok, value }` or `{ ok: false, error }`. */
export async function call(app, page, cmd, payload = {}) {
  return evaluate(
    app.cdp,
    page.session,
    `window.__TAURI__.core.invoke(${JSON.stringify(cmd)}, ${JSON.stringify(payload)}).then((value) => ({ ok: true, value }), (error) => ({ ok: false, error: String(error) }))`,
    { awaitPromise: true },
  );
}

export const refused = (outcome) => !outcome.ok && /not allowed/u.test(outcome.error);
/** Reached the command — the ACL let it through — whatever the command then said. */
export const reached = (outcome) => outcome.ok || !/not allowed/u.test(outcome.error);

/* ---- the build's own window, by handle ------------------------------ */

const WINDOW_API = String.raw`
Add-Type -Namespace N -Name W -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool SetWindowPos(System.IntPtr h, System.IntPtr a, int x, int y, int cx, int cy, uint f);
[DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc p, System.IntPtr l);
[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(System.IntPtr h, out uint pid);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(System.IntPtr h, System.Text.StringBuilder s, int n);
[DllImport("user32.dll")] public static extern bool GetClientRect(System.IntPtr h, out RECT r);
[DllImport("user32.dll")] public static extern bool GetWindowRect(System.IntPtr h, out RECT r);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(System.IntPtr h);
public delegate bool EnumProc(System.IntPtr h, System.IntPtr l);
[StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
'@
`;

function findWindow(pid) {
  return String.raw`
$box = @{ h = [System.IntPtr]::Zero }
[N.W]::EnumWindows({ param($h, $l) $p = [uint32]0; [void][N.W]::GetWindowThreadProcessId($h, [ref]$p); if ($p -eq ${pid}) { $s = New-Object System.Text.StringBuilder 64; [void][N.W]::GetWindowText($h, $s, 64); if ($s.ToString() -eq 'Nazar') { $box.h = $h } }; $true }, [System.IntPtr]::Zero) | Out-Null
$found = $box.h
if ($found -eq [System.IntPtr]::Zero) { 'null'; exit 0 }
`;
}

/** Resize the build's own hidden window by handle — no activation, no input. */
export function resizeOwnWindow(pid, width, height) {
  const script = `${WINDOW_API}${findWindow(pid)}
# SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE
[void][N.W]::SetWindowPos($found, [System.IntPtr]::Zero, 0, 0, ${width}, ${height}, 0x2 -bor 0x4 -bor 0x10)
$r = New-Object N.W+RECT; [void][N.W]::GetClientRect($found, [ref]$r)
@{ clientWidth = $r.R - $r.L; clientHeight = $r.B - $r.T; visible = [N.W]::IsWindowVisible($found) } | ConvertTo-Json -Compress
`;
  return JSON.parse(pwsh(script));
}

/**
 * Several client sizes in quick succession, `gapMs` apart, in one PowerShell — what a
 * person dragging a window's edge produces, as far as the page can tell: a burst of
 * `Resized` events and then stillness.
 */
export function resizeBurst(pid, sizes, gapMs) {
  const steps = sizes
    .map(
      ([width, height]) =>
        `[void][N.W]::SetWindowPos($found, [System.IntPtr]::Zero, 0, 0, ${width} + $dw, ${height} + $dh, 0x2 -bor 0x4 -bor 0x10); Start-Sleep -Milliseconds ${gapMs}`,
    )
    .join('\n');
  const script = `${WINDOW_API}${findWindow(pid)}
$w = New-Object N.W+RECT; [void][N.W]::GetWindowRect($found, [ref]$w)
$c = New-Object N.W+RECT; [void][N.W]::GetClientRect($found, [ref]$c)
$dw = ($w.R - $w.L) - ($c.R - $c.L); $dh = ($w.B - $w.T) - ($c.B - $c.T)
${steps}
$r = New-Object N.W+RECT; [void][N.W]::GetClientRect($found, [ref]$r)
@{ clientWidth = $r.R - $r.L; clientHeight = $r.B - $r.T; visible = [N.W]::IsWindowVisible($found) } | ConvertTo-Json -Compress
`;
  return JSON.parse(pwsh(script));
}

/**
 * Give the build's own hidden window a client area of exactly `width × height`: the frame
 * is read off the window as it is and added on. Still no activation, and it stays hidden.
 */
export function setClientSize(pid, width, height) {
  const script = `${WINDOW_API}${findWindow(pid)}
$w = New-Object N.W+RECT; [void][N.W]::GetWindowRect($found, [ref]$w)
$c = New-Object N.W+RECT; [void][N.W]::GetClientRect($found, [ref]$c)
$dw = ($w.R - $w.L) - ($c.R - $c.L); $dh = ($w.B - $w.T) - ($c.B - $c.T)
[void][N.W]::SetWindowPos($found, [System.IntPtr]::Zero, 0, 0, ${width} + $dw, ${height} + $dh, 0x2 -bor 0x4 -bor 0x10)
$r = New-Object N.W+RECT; [void][N.W]::GetClientRect($found, [ref]$r)
@{ clientWidth = $r.R - $r.L; clientHeight = $r.B - $r.T; visible = [N.W]::IsWindowVisible($found) } | ConvertTo-Json -Compress
`;
  return JSON.parse(pwsh(script));
}
