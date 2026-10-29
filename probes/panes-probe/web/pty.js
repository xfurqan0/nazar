// Q2: one shell over one Channel. In `pty` mode the page measures the folder, three
// resizes, the echo round trip and a 10 MB flood (WebGL renderer, then DOM). In `job` mode
// it starts grandchildren from the shell and hands over to `scripts/run-job-test.ps1`.
import { invoke, report, sleep } from './shared.js';

const { Channel } = window.__TAURI__.core;
addEventListener('error', (event) => report('pty-progress', { step: 'error', error: String(event.message) }));
addEventListener('unhandledrejection', (event) => report('pty-progress', { step: 'error', error: String(event.reason) }));
const info = await invoke('probe_info');
const out = { mode: info.mode, userAgent: navigator.userAgent };
const status = document.getElementById('status');
// Every step also reports how far the page got, so a run that stalls still says where.
const say = (text) => {
  status.textContent = text;
  report('pty-progress', { step: text, stream: { ...stream }, partial: out });
};

const term = new Terminal({ cols: 120, rows: 30, scrollback: 2000, fontFamily: 'Consolas, monospace', fontSize: 13 });
term.open(document.getElementById('term'));
let webgl = null;
try {
  webgl = new WebglAddon.WebglAddon();
  webgl.onContextLoss(() => {
    out.webglContextLost = true;
    webgl?.dispose();
    webgl = null;
  });
  term.loadAddon(webgl);
} catch (error) {
  out.webglError = String(error);
  webgl = null;
}

/* ---- the stream ---------------------------------------------------- */

const decoder = new TextDecoder();
const stream = { received: 0, parsed: 0, messages: 0, maxMessage: 0, maxBacklog: 0 };
let tail = '';
let textSeen = 0;
let lastDataAt = 0;
let onData = null;
let counter = null;

const strip = (text) =>
  text
    .replace(/\x1b\[[0-9;?]*[ -/]*[@-~]/g, '')
    .replace(/\x1b\][^\x07\x1b]*(\x07|\x1b\\)/g, '')
    .replace(/\x1b[=>()][0-9A-Za-z]?/g, '');

function countLines(text, now) {
  const parts = (counter.carry + text).split('\n');
  counter.carry = parts.pop();
  for (const raw of parts) {
    const match = /L(\d{6}) x/.exec(strip(raw));
    if (!match) continue;
    if (counter.firstAt === null) {
      // The flood starts at its first line, not at the echo of the command that made it.
      counter.firstAt = now;
      counter.bytesBefore = stream.received - text.length;
    }
    counter.seen.add(Number(match[1]));
  }
}

const channel = new Channel();
channel.onmessage = (buffer) => {
  const bytes = new Uint8Array(buffer);
  const now = performance.now();
  stream.messages += 1;
  stream.received += bytes.length;
  lastDataAt = now;
  if (bytes.length > stream.maxMessage) stream.maxMessage = bytes.length;
  term.write(bytes, () => {
    stream.parsed += bytes.length;
  });
  if (stream.received - stream.parsed > stream.maxBacklog) stream.maxBacklog = stream.received - stream.parsed;
  const text = decoder.decode(bytes, { stream: true });
  textSeen += text.length;
  if (counter) countLines(text, now);
  tail = (tail + text).slice(-200000);
  if (onData) onData(now);
};

const mark = () => textSeen;
const since = (from) => strip(tail.slice(Math.max(0, tail.length - (textSeen - from))));

async function idle(quiet = 800, max = 15000) {
  const start = performance.now();
  while (performance.now() - start < max) {
    if (lastDataAt && performance.now() - lastDataAt >= quiet) return true;
    await sleep(40);
  }
  return false;
}

async function waitFor(pattern, from, max = 10000) {
  const start = performance.now();
  while (performance.now() - start < max) {
    const match = pattern.exec(since(from));
    if (match) return match;
    await sleep(25);
  }
  return null;
}

// The terminal's answers must be wired BEFORE the pseudo-terminal opens. portable-pty
// creates ConPTY with PSEUDOCONSOLE_INHERIT_CURSOR, so the first thing ConPTY sends is a
// cursor-position query (ESC [6n) and the shell does not start until it is answered.
// xterm.js answers it through onData the moment it parses it — which can be before
// `pty_open` has returned an id. An answer dropped there hangs the terminal for good, as an
// earlier version of this page did on two runs of three. So answers are queued until the
// id exists.
let id = null;
const early = [];
term.onData((data) => {
  if (id === null) early.push(data);
  else invoke('pty_write', { id, data }).catch(() => {});
});
const opened = performance.now();
const terminal = await invoke('pty_open', { cwd: info.cwd, cols: 120, rows: 30, onData: channel });
id = terminal.id;
out.open = terminal;
out.answersQueuedBeforeOpenReturned = early.length;
for (const data of early.splice(0)) await invoke('pty_write', { id, data });
const write = (data) => invoke('pty_write', { id, data });

say('waiting for the prompt');
await idle(1200, 25000);
out.promptReadyMs = Math.round(lastDataAt - opened);

/* ---- job mode: start grandchildren and hand over ------------------- */

if (info.mode === 'job') {
  const commands = [
    "Start-Process pwsh -ArgumentList '-NoProfile','-Command','Start-Sleep 600' -WindowStyle Hidden",
    'cmd /c "start /b ping -n 600 127.0.0.1 > nul"',
    '$probeJob = Start-Job { ping -n 600 127.0.0.1 }',
  ];
  for (const command of commands) {
    await write(`${command}\r`);
    await idle(600, 8000);
  }
  const from = mark();
  await write('Write-Output ("SPAWNED" + "-OK " + $PID)\r');
  const done = await waitFor(/SPAWNED-OK (\d+)/, from, 15000);
  say('grandchildren started; waiting to be killed');
  await report('job-spawned', { ...out, commands, shellPid: done ? Number(done[1]) : null });
  throw new Error('job mode hands over to the driver here');
}

/* ---- the folder ---------------------------------------------------- */

say('folder');
{
  const from = mark();
  await write('Write-Output ("CWD=" + (Get-Location).Path)\r');
  // A drive letter right after `CWD=`, so the echoed command line cannot match.
  const match = await waitFor(/CWD=([A-Za-z]:\\[^\r\n]*)/, from);
  out.cwd = { asked: info.cwd, shellSays: match ? match[1].trim() : null };
}

/* ---- resize -------------------------------------------------------- */

say('resize');
out.resize = [];
for (const [cols, rows] of [
  [80, 24],
  [200, 50],
  [132, 43],
  [120, 30],
]) {
  term.resize(cols, rows);
  await invoke('pty_resize', { id, cols, rows });
  await sleep(300);
  await idle(300, 4000);
  const from = mark();
  await write('Write-Output ("SIZE=" + $Host.UI.RawUI.WindowSize.Width + "x" + $Host.UI.RawUI.WindowSize.Height)\r');
  const match = await waitFor(/SIZE=(\d+)x(\d+)/, from);
  out.resize.push({ asked: `${cols}x${rows}`, shellSees: match ? `${match[1]}x${match[2]}` : null });
}

/* ---- latency ------------------------------------------------------- */

say('echo round trip');
await idle(500, 5000);
{
  const ipc = [];
  for (let i = 0; i < 30; i += 1) {
    const t0 = performance.now();
    await invoke('pty_stats', { id });
    ipc.push(performance.now() - t0);
  }
  await invoke('pty_stats', { id, resetEcho: true });
  const echo = [];
  for (let i = 0; i < 40; i += 1) {
    await idle(150, 2000);
    const t0 = performance.now();
    const answered = new Promise((resolve) => {
      onData = (at) => {
        onData = null;
        resolve(at);
      };
    });
    await write('x');
    const at = await Promise.race([answered, sleep(2000).then(() => null)]);
    onData = null;
    echo.push(at === null ? null : at - t0);
  }
  await write('\x7f'.repeat(40));
  await idle(300, 3000);
  const rust = await invoke('pty_stats', { id });
  const stats = (list) => {
    const sorted = list.filter((v) => v !== null && v !== undefined).sort((a, b) => a - b);
    const at = (q) => sorted[Math.min(sorted.length - 1, Math.floor(q * sorted.length))];
    if (sorted.length === 0) return { n: 0, missing: list.length };
    return {
      n: sorted.length,
      missing: list.length - sorted.length,
      min: +sorted[0].toFixed(2),
      median: +at(0.5).toFixed(2),
      p95: +at(0.95).toFixed(2),
      max: +sorted[sorted.length - 1].toFixed(2),
    };
  };
  out.latencyMs = {
    noOpInvoke: stats(ipc),
    keystrokeToEchoOnPage: stats(echo),
    keystrokeToFirstReadInRust: stats(rust.echoSamplesUs.slice(0, 40).map((us) => us / 1000)),
  };
}

/* ---- the flood ----------------------------------------------------- */

// 100,000 numbered lines of 100 bytes (10,000,000 bytes), built first and then written in
// one call, so the time measured is the terminal's and not PowerShell's loop. Typed as one
// line rather than run as a script file, so no execution policy stands in the way. The
// marker is split in the source so the echoed command line cannot match it.
const FLOOD = [
  '$sb = [System.Text.StringBuilder]::new(10100000)',
  "$pad = 'x' * 92",
  "for ($i = 0; $i -lt 100000; $i++) { [void]$sb.Append('L').Append($i.ToString('D6')).Append(' ').Append($pad).Append(\"`n\") }",
  '$text = $sb.ToString()',
  '$watch = [Diagnostics.Stopwatch]::StartNew()',
  '[Console]::Out.Write($text)',
  '[Console]::Out.Flush()',
  '$watch.Stop()',
  '[Console]::Out.Write("`nFLOOD" + "-END " + $watch.ElapsedMilliseconds + " ms`n")',
].join('; ');

async function flood(renderer) {
  say(`flood (${renderer})`);
  term.clear();
  await idle(500, 5000);
  const before = { ...stream };
  const frames = { last: performance.now(), maxGap: 0, over50: 0, over100: 0, count: 0, on: true };
  const tick = (now) => {
    const gap = now - frames.last;
    frames.last = now;
    frames.count += 1;
    if (gap > frames.maxGap) frames.maxGap = gap;
    if (gap > 50) frames.over50 += 1;
    if (gap > 100) frames.over100 += 1;
    if (frames.on) requestAnimationFrame(tick);
  };
  requestAnimationFrame(tick);
  counter = { carry: '', seen: new Set(), firstAt: null, bytesBefore: 0 };
  stream.maxBacklog = 0;
  stream.maxMessage = 0;
  const from = mark();
  const t0 = performance.now();
  await write(`${FLOOD}\r`);
  const end = await waitFor(/FLOOD-END (\d+) ms/, from, 90000);
  const tEnd = performance.now();
  while (stream.parsed < stream.received && performance.now() - tEnd < 60000) await sleep(20);
  const tParsed = performance.now();
  frames.on = false;
  const bytes = stream.received - before.received;
  const firstAt = counter.firstAt ?? t0;
  const floodBytes = stream.received - counter.bytesBefore;
  const seen = counter.seen;
  counter = null;
  let missing = 0;
  for (let i = 0; i < 100000; i += 1) if (!seen.has(i)) missing += 1;
  return {
    renderer,
    bytesOnPage: bytes,
    linesWritten: 100000,
    linesSeen: seen.size,
    linesMissing: missing,
    producerWriteMs: end ? Number(end[1]) : null,
    commandToFirstLineMs: +(firstAt - t0).toFixed(1),
    firstLineToMarkerMs: +(tEnd - firstAt).toFixed(1),
    markerToParsedMs: +(tParsed - tEnd).toFixed(1),
    mbPerSecond: +((floodBytes / 1e6) / ((tEnd - firstAt) / 1000)).toFixed(2),
    messages: stream.messages - before.messages,
    averageMessageBytes: Math.round(bytes / Math.max(1, stream.messages - before.messages)),
    maxMessageBytes: stream.maxMessage,
    maxParseBacklogBytes: stream.maxBacklog,
    frames: { count: frames.count, maxGapMs: +frames.maxGap.toFixed(1), over50ms: frames.over50, over100ms: frames.over100 },
  };
}

out.flood = [];
out.flood.push(await flood(webgl ? 'webgl' : 'dom'));
if (webgl) {
  webgl.dispose();
  webgl = null;
  out.flood.push(await flood('dom'));
}

out.rustSide = await invoke('pty_stats', { id });
delete out.rustSide.echoSamplesUs;
say('closing');
out.close = await invoke('pty_close', { id }).then(
  () => 'closed',
  (error) => String(error),
);
await report('pty-result', out);
say('done');
