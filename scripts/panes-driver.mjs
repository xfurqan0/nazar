// What the panes acceptance scripts share (N-WP24, N-WP25): starting a debug build hidden
// with a throwaway home, reaching its pages over WebView2's DevTools port, reading the
// process table, and resizing the build's own hidden window by handle.
//
// **Nothing here sends input to a window, unless a script is run with `--os-input`.**
// Pointer and key events go through the DevTools protocol into the build's own pages
// (`Input.dispatch*` on a page session), which reaches that renderer and nothing else. The
// one window touched by handle is the build's own, found by its pid and its title, and
// resized with `SWP_NOACTIVATE`; it is never shown. The exception is `osInput` below, which
// the keyboard acceptance uses only when asked: real `SendInput` clicks and keystrokes, into
// the build's own shown window only, checked to be the foreground window before every key.
//
// **Nothing is ended by name.** Processes are ended by a pid this script started, or by a
// pid recorded under that build whose creation time still matches.

import { execFileSync, spawn } from 'node:child_process';
import { closeSync, existsSync, mkdirSync, openSync } from 'node:fs';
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
 * What keeps a build away from this machine's agents: an empty Claude Code and Codex home
 * under `stores` (unless `env` names its own), and a PATH with every folder holding a
 * `claude` or a `codex` taken out (unless `env` hands its own PATH), so the data engine's
 * `claude agents --json` finds nothing to run and a terminal cannot start one by accident.
 */
export function agentFreeEnv(stores, env = {}) {
  const out = {};
  const named = (name) => Object.keys(env).some((key) => key.toLowerCase() === name.toLowerCase());
  for (const [name, dir] of [
    ['CLAUDE_CONFIG_DIR', 'claude'],
    ['CODEX_HOME', 'codex'],
  ]) {
    if (named(name)) continue;
    const at = path.join(stores, dir);
    mkdirSync(at, { recursive: true });
    out[name] = at;
  }
  if (!named('PATH')) {
    const key = Object.keys(process.env).find((k) => k.toLowerCase() === 'path') ?? 'Path';
    const agents = ['claude.exe', 'claude.cmd', 'claude.ps1', 'codex.exe', 'codex.cmd', 'codex.ps1'];
    out[key] = (process.env[key] ?? '')
      .split(';')
      .filter((dir) => dir.trim() !== '' && !agents.some((name) => existsSync(path.join(dir, name))))
      .join(';');
  }
  return out;
}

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
  // The data engine reads a throwaway store unless the caller names one, and finds no real
  // agent on PATH unless the caller hands it a PATH: nothing on this machine is read, and
  // `claude agents --json` is never the real one (`agentFreeEnv`).
  const isolated = agentFreeEnv(path.join(scratch, `stores-${homeName}`), env);
  const outFile = path.join(scratch, `${name}.out.txt`);
  const errFile = path.join(scratch, `${name}.err.txt`);
  const out = openSync(outFile, 'w');
  const err = openSync(errFile, 'w');
  const child = spawn(exe, [...(hidden ? ['--hidden'] : []), ...extraArgs], {
    cwd,
    env: {
      ...inherited,
      ...isolated,
      NAZAR_HOME: home,
      // The webview's own profile beside the settings: since the canvas became the
      // application's own page, every run shares one origin, and a profile shared between
      // runs would carry one run's canvas workspace (its tabs, its layout) into the next.
      // Runs that share a home share it, as one machine's restarts do.
      WEBVIEW2_USER_DATA_FOLDER: path.join(home, 'webview2'),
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

export const isCanvas = (url) => /^https?:\/\/tauri\.localhost\/canvas\/index\.html/u.test(url);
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

/* ---- real input, only when a script is asked for it ----------------- */

const INPUT_API = String.raw`
Add-Type -Namespace N -Name I -MemberDefinition @'
[DllImport("user32.dll")] public static extern System.IntPtr GetForegroundWindow();
[DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc p, System.IntPtr l);
[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(System.IntPtr h, out uint pid);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(System.IntPtr h, System.Text.StringBuilder s, int n);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassName(System.IntPtr h, System.Text.StringBuilder s, int n);
[DllImport("user32.dll")] public static extern bool GetClientRect(System.IntPtr h, out RECT r);
[DllImport("user32.dll")] public static extern bool ClientToScreen(System.IntPtr h, ref POINT p);
[DllImport("user32.dll")] public static extern System.IntPtr WindowFromPoint(POINT p);
[DllImport("user32.dll")] public static extern System.IntPtr GetAncestor(System.IntPtr h, uint flags);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(System.IntPtr h);
[DllImport("user32.dll")] public static extern uint SendInput(uint n, INPUT[] inputs, int size);
[DllImport("user32.dll")] public static extern uint MapVirtualKeyEx(uint code, uint type, System.IntPtr hkl);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern short VkKeyScanEx(char c, System.IntPtr hkl);
[DllImport("user32.dll")] public static extern System.IntPtr GetKeyboardLayout(uint tid);
[DllImport("user32.dll")] public static extern int GetSystemMetrics(int i);
[DllImport("user32.dll")] public static extern bool SetWindowPos(System.IntPtr h, System.IntPtr a, int x, int y, int cx, int cy, uint f);
public delegate bool EnumProc(System.IntPtr h, System.IntPtr l);
[StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
[StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
[StructLayout(LayoutKind.Sequential)] public struct MOUSEINPUT { public int dx, dy; public uint mouseData, dwFlags, time; public System.IntPtr extra; }
[StructLayout(LayoutKind.Sequential)] public struct KEYBDINPUT { public ushort wVk, wScan; public uint dwFlags, time; public System.IntPtr extra; }
[StructLayout(LayoutKind.Explicit)] public struct INPUTUNION { [FieldOffset(0)] public MOUSEINPUT mi; [FieldOffset(0)] public KEYBDINPUT ki; }
[StructLayout(LayoutKind.Sequential)] public struct INPUT { public uint type; public INPUTUNION u; }
public static uint ClickAt(int ax, int ay) {
  INPUT[] a = new INPUT[3];
  uint[] f = { 0x0001 | 0x8000 | 0x4000, 0x0002 | 0x8000 | 0x4000, 0x0004 | 0x8000 | 0x4000 };
  for (int i = 0; i < 3; i++) { a[i].type = 0; a[i].u.mi.dx = ax; a[i].u.mi.dy = ay; a[i].u.mi.dwFlags = f[i]; }
  return SendInput(3, a, Marshal.SizeOf(typeof(INPUT)));
}
public static uint Key(ushort vk, System.IntPtr hkl, bool up, bool extended) {
  INPUT[] a = new INPUT[1];
  a[0].type = 1; a[0].u.ki.wVk = vk; a[0].u.ki.wScan = (ushort)MapVirtualKeyEx(vk, 0, hkl);
  a[0].u.ki.dwFlags = (up ? 2u : 0u) | (extended ? 1u : 0u);
  return SendInput(1, a, Marshal.SizeOf(typeof(INPUT)));
}
'@
function Describe([System.IntPtr] $h) {
  if ($h -eq [System.IntPtr]::Zero) { return $null }
  $p = [uint32]0; [void][N.I]::GetWindowThreadProcessId($h, [ref]$p)
  $c = New-Object System.Text.StringBuilder 128; [void][N.I]::GetClassName($h, $c, 128)
  return [ordered]@{ pid = $p; class = $c.ToString() }
}
`;

/** Keys a token may name: nothing that closes, switches or reaches the system. */
const NAMED_KEYS = { BACK: 0x08, RETURN: 0x0d, LEFT: 0x25, UP: 0x26, RIGHT: 0x27, DOWN: 0x28, HOME: 0x24, END: 0x23 };

/**
 * Real input into the build's own window: `SendInput`, the same path a mouse and a keyboard
 * take, through Windows, WebView2's own window and the renderer. Used only by a script run
 * with `--os-input`, because it moves the real pointer and types on the real keyboard queue.
 *
 * - `click`: the build's window is put on top (`SWP_NOACTIVATE`) and clicked at a client
 *   point — only if that point is the build's own window, never another one over it. A click
 *   is what activates a window for a person, and it does here.
 * - `keys`: tokens — `ch:<c>` a character typed the way the keyboard layout of the build's
 *   window types it (Shift and AltGr included, so `ch:@` on a Turkish Q layout is AltGr+Q),
 *   `vk:<name>` one of `NAMED_KEYS`, `ctrl:<letter>`. **Before every token the foreground
 *   window is checked to be the build's**, and the rest are dropped when it is not.
 *
 * Answers what was sent, what the keyboard focus was after, and `aborted` with the reason
 * when it sent nothing or stopped.
 */
export function osInput(pid, { click, keys = [] }) {
  for (const token of keys) {
    const ok = /^ch:.$/su.test(token) || (token.startsWith('vk:') && token.slice(3) in NAMED_KEYS) || /^ctrl:[a-z]$/u.test(token);
    if (!ok) throw new Error(`osInput: refusing the token ${token}`);
  }
  // A character goes in as its code, not as text: a command line is not trusted to carry
  // `ş` or `İ` to PowerShell intact.
  const quoted = keys
    .map((token) => (token.startsWith('ch:') ? `('ch:' + [string][char]${token.codePointAt(3)})` : `'${token}'`))
    .join(',');
  const named = Object.entries(NAMED_KEYS)
    .map(([name, vk]) => `${name} = ${vk}`)
    .join('; ');
  const script = `${INPUT_API}
$box = @{ h = [System.IntPtr]::Zero }
[N.I]::EnumWindows({ param($h, $l) $p = [uint32]0; [void][N.I]::GetWindowThreadProcessId($h, [ref]$p); if ($p -eq ${pid}) { $s = New-Object System.Text.StringBuilder 64; [void][N.I]::GetWindowText($h, $s, 64); if ($s.ToString() -eq 'Nazar' -and [N.I]::IsWindowVisible($h)) { $box.h = $h } }; $true }, [System.IntPtr]::Zero) | Out-Null
$win = $box.h
if ($win -eq [System.IntPtr]::Zero) { @{ aborted = 'no shown window of the build' } | ConvertTo-Json -Compress; exit 0 }
$p0 = [uint32]0; $tid = [N.I]::GetWindowThreadProcessId($win, [ref]$p0)
$hkl = [N.I]::GetKeyboardLayout($tid)
function Mine { $fg = [N.I]::GetForegroundWindow(); return $fg -eq $win }
$out = [ordered]@{ layout = ('{0:X}' -f $hkl.ToInt64()) }
${
  click
    ? `
[void][N.I]::SetWindowPos($win, [System.IntPtr](-1), 0, 0, 0, 0, 0x1 -bor 0x2 -bor 0x10)
$r = New-Object N.I+RECT; [void][N.I]::GetClientRect($win, [ref]$r)
if (${click.x} -lt 2 -or ${click.y} -lt 2 -or ${click.x} -gt ($r.R - 2) -or ${click.y} -gt ($r.B - 2)) { $out.aborted = 'outside the client area'; $out | ConvertTo-Json -Compress; exit 0 }
$pt = New-Object N.I+POINT; $pt.X = ${click.x}; $pt.Y = ${click.y}; [void][N.I]::ClientToScreen($win, [ref]$pt)
$under = [N.I]::WindowFromPoint($pt)
if ([N.I]::GetAncestor($under, 2) -ne $win) { $out.aborted = 'another window covers that point'; $out | ConvertTo-Json -Compress -Depth 4; exit 0 }
$vw = [N.I]::GetSystemMetrics(78); $vh = [N.I]::GetSystemMetrics(79); $vx = [N.I]::GetSystemMetrics(76); $vy = [N.I]::GetSystemMetrics(77)
$out.clicked = [N.I]::ClickAt([int](($pt.X - $vx) * 65535 / ($vw - 1)), [int](($pt.Y - $vy) * 65535 / ($vh - 1)))
$out.under = Describe $under
Start-Sleep -Milliseconds 350
`
    : ''
}
$named = @{ ${named} }
$extended = @(0x25, 0x26, 0x27, 0x28, 0x24, 0x23)
function Press([int] $vk, [int] $mods) {
  $altgr = ($mods -band 6) -eq 6
  if ($mods -band 1) { [void][N.I]::Key(0x10, $hkl, $false, $false) }
  if ($altgr) { [void][N.I]::Key(0xA2, $hkl, $false, $false); [void][N.I]::Key(0xA5, $hkl, $false, $true) }
  elseif ($mods -band 2) { [void][N.I]::Key(0x11, $hkl, $false, $false) }
  $ext = $extended -contains $vk
  [void][N.I]::Key([uint16]$vk, $hkl, $false, $ext); [void][N.I]::Key([uint16]$vk, $hkl, $true, $ext)
  if ($altgr) { [void][N.I]::Key(0xA5, $hkl, $true, $true); [void][N.I]::Key(0xA2, $hkl, $true, $false) }
  elseif ($mods -band 2) { [void][N.I]::Key(0x11, $hkl, $true, $false) }
  if ($mods -band 1) { [void][N.I]::Key(0x10, $hkl, $true, $false) }
}
$sent = @()
foreach ($token in @(${quoted})) {
  if (-not (Mine)) { $out.aborted = 'the foreground is not the build''s window'; break }
  if ($token.StartsWith('ch:')) {
    $scan = [N.I]::VkKeyScanEx($token[3], $hkl)
    if ($scan -eq -1) { $out.aborted = "no key types $token on this layout"; break }
    Press ($scan -band 0xff) (($scan -shr 8) -band 0xff)
  } elseif ($token.StartsWith('vk:')) { Press $named[$token.Substring(3)] 0 }
  else { Press ([int][char]::ToUpper($token[5])) 2 }
  $sent += $token
  Start-Sleep -Milliseconds 70
}
$out.sent = $sent
$fg = [N.I]::GetForegroundWindow()
$out.foregroundIsBuild = ($fg -eq $win)
$out | ConvertTo-Json -Compress -Depth 4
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
