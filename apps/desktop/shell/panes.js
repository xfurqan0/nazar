/*
 * The panes page's script (N-WP24): one xterm.js terminal on the four commands
 * `apps/desktop/src/panes.rs` defines — enough to accept the package by hand. Plain ES2022,
 * no build step, like the boot page; xterm.js and its fit addon are classic scripts loaded
 * before this one, from `vendor/`.
 *
 *   pane_open   { cwd, cols, rows, channel } → id    the channel carries the output
 *   pane_write  { id, data }                         keys, pastes, the terminal's answers
 *   pane_resize { id, cols, rows }                   once a resize has settled
 *   pane_close  { id }                               the shell and its whole tree end
 *
 * The channel's messages are raw bytes (an ArrayBuffer), and the last one is
 * `{ exit: <code or null> }`, sent after the last byte.
 */

const tauri = window.__TAURI__;
const status = document.getElementById('status');
const folder = document.getElementById('folder');
const bar = document.getElementById('bar');
const closeButton = document.getElementById('close');
const box = document.getElementById('term');

/** How long a resize must be still before the pseudo-terminal is told (docs/PANES.md). */
const SETTLE_MS = 120;

function say(text) {
  status.textContent = text;
  status.title = text;
}

if (typeof globalThis.Terminal !== 'function' || typeof globalThis.FitAddon !== 'object') {
  // A build that skipped `node scripts/build-desktop.mjs --stage`. build.rs refuses to
  // compile without the files, so this is a copy of the page opened some other way.
  say('xterm.js is missing from vendor/ — run node scripts/build-desktop.mjs --stage');
  throw new Error('xterm.js is not loaded');
}

const term = new globalThis.Terminal({
  fontFamily: "'Cascadia Mono', Consolas, monospace",
  fontSize: 13,
  scrollback: 5000,
  cursorBlink: true,
  theme: { background: '#0b0d12' },
});
const fit = new globalThis.FitAddon.FitAddon();
term.loadAddon(fit);
term.open(box);
fit.fit();

/** The terminal on screen: its id once `pane_open` has answered, and what it was opened as. */
let current = null;

/*
 * The terminal's answers are wired before any pseudo-terminal opens, and queued until
 * `pane_open` has returned an id to write them to.
 *
 * portable-pty creates ConPTY with PSEUDOCONSOLE_INHERIT_CURSOR, so the first thing ConPTY
 * sends is a cursor-position query (ESC [6n), and the shell does not start until it is
 * answered. xterm.js answers the moment it parses it — which can be before `pane_open` has
 * returned. An answer dropped there hangs the terminal for good: N-WP22's probe did, on two
 * runs out of three, until it queued them.
 */
term.onData((data) => {
  if (current === null) return;
  if (current.id === null) {
    current.early.push(data);
    return;
  }
  tauri.core.invoke('pane_write', { id: current.id, data }).catch(() => {});
});

async function open(cwd) {
  await close();
  fit.fit();
  term.reset();

  const terminal = { id: null, early: [], exited: false, cols: term.cols, rows: term.rows };
  current = terminal;
  const channel = new tauri.core.Channel();
  channel.onmessage = (message) => {
    // A terminal that was closed or replaced may still have bytes in flight; they belong
    // to a screen that has been reset for somebody else.
    if (current !== terminal) return;
    if (message instanceof ArrayBuffer) {
      term.write(new Uint8Array(message));
      return;
    }
    if (message && 'exit' in message) {
      terminal.exited = true;
      const code = message.exit === null ? 'unknown' : String(message.exit);
      term.write(`\r\n\x1b[2m[the shell exited with code ${code}]\x1b[0m\r\n`);
      say(`terminal ${terminal.id} · exited (${code})`);
    }
  };

  say('opening…');
  try {
    terminal.id = await tauri.core.invoke('pane_open', {
      cwd,
      cols: term.cols,
      rows: term.rows,
      channel,
    });
  } catch (error) {
    if (current === terminal) current = null;
    say(`could not open a terminal: ${error}`);
    return;
  }
  for (const data of terminal.early.splice(0)) {
    await tauri.core.invoke('pane_write', { id: terminal.id, data }).catch(() => {});
  }
  if (current !== terminal) {
    // Closed or replaced while it was opening.
    await tauri.core.invoke('pane_close', { id: terminal.id }).catch(() => {});
    return;
  }
  // A resize that happened while it was opening was never sent.
  if (term.cols !== terminal.cols || term.rows !== terminal.rows) sendSize();
  describe();
  term.focus();
}

async function close() {
  const terminal = current;
  current = null;
  if (terminal === null || terminal.id === null) return;
  await tauri.core.invoke('pane_close', { id: terminal.id }).catch(() => {});
  say(`terminal ${terminal.id} closed`);
}

function describe() {
  if (current === null || current.id === null) return;
  const where = folder.value.trim() || 'home';
  say(`terminal ${current.id} · ${term.cols}×${term.rows} · ${where}`);
}

/* ---- size ------------------------------------------------------------ */

let settle = 0;

function sendSize() {
  const terminal = current;
  if (terminal === null || terminal.id === null || terminal.exited) return;
  terminal.cols = term.cols;
  terminal.rows = term.rows;
  tauri.core
    .invoke('pane_resize', { id: terminal.id, cols: term.cols, rows: term.rows })
    .then(describe)
    .catch((error) => say(`resize failed: ${error}`));
}

// The page re-fits on every change of its box — the window, or the split beside the
// canvas — and tells the pseudo-terminal once the box has been still for SETTLE_MS. Every
// resize Nazar can avoid is one it does not cause (docs/PANES.md, "Sizes").
new ResizeObserver(() => {
  fit.fit();
  clearTimeout(settle);
  settle = setTimeout(sendSize, SETTLE_MS);
}).observe(box);

/* ---- the bar --------------------------------------------------------- */

bar.addEventListener('submit', (event) => {
  event.preventDefault();
  open(folder.value.trim());
});
closeButton.addEventListener('click', () => {
  close();
});

open('');
