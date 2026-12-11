/**
 * One terminal of the grid: an xterm.js instance, the shell's pseudo-terminal behind it,
 * and the four things N-WP22 and N-WP24 learned the hard way (N-WP25).
 *
 * 1. **The terminal's answers are queued until `pane_open` returns an id.** ConPTY's first
 *    bytes are a cursor-position query and the shell does not start until it is answered;
 *    xterm.js answers the moment it parses it, which can be before the id exists. A
 *    dropped answer hangs the terminal for good (N-WP22's probe, two runs out of three).
 * 2. **The channel's last message is `{exit}`**, after the last byte.
 * 3. **Output for a closed terminal is dropped**: it belongs to a pane that is gone.
 * 4. **Writes go out in order.** Each `invoke` is its own async command on the shell's
 *    side, and two in flight are not ordered against each other; so one write is in flight
 *    at a time and everything typed meanwhile goes in the next one.
 *
 * And one this package adds: **every byte handed to xterm is acknowledged once xterm has
 * parsed it** (`pane_ack`), and the shell stops reading a terminal that has too much
 * unacknowledged — which throttles the program writing to it, as a real terminal does
 * when it cannot keep up (`docs/PROJECT.md` §8, N-WP25).
 */
import type { ITerminalInitOnlyOptions, ITerminalOptions, Terminal } from '@xterm/xterm';
import type { WebglAddon } from '@xterm/addon-webgl';

import type { PtySize } from '../src/grid.ts';
import { channel, generation, invoke } from './ipc.ts';

/** Standard base64 to bytes: the platform's decoder where it has one, `atob` otherwise. */
export function fromBase64(text: string): Uint8Array {
  const native = (Uint8Array as unknown as { fromBase64?: (text: string) => Uint8Array }).fromBase64;
  if (typeof native === 'function') return native(text);
  const binary = atob(text);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) bytes[index] = binary.charCodeAt(index);
  return bytes;
}

interface XtermGlobals {
  readonly Terminal?: new (options?: ITerminalOptions & ITerminalInitOnlyOptions) => Terminal;
  readonly WebglAddon?: { readonly WebglAddon: new () => WebglAddon };
}

const xterm = globalThis as unknown as XtermGlobals;

/** Whether `vendor/xterm.js` loaded. The WebGL addon is optional: without it, the DOM draws. */
export function xtermLoaded(): boolean {
  return typeof xterm.Terminal === 'function';
}

/** The options every terminal of the grid is made with, and the cell probe too. */
export const TERMINAL_OPTIONS: ITerminalOptions = {
  fontFamily: "'Cascadia Mono', Consolas, monospace",
  fontSize: 13,
  scrollback: 5000,
  cursorBlink: true,
  theme: { background: '#0b0d12' },
};

export function makeTerminal(size: PtySize): Terminal {
  const Make = xterm.Terminal;
  if (Make === undefined) throw new Error('xterm.js is not loaded');
  return new Make({ ...TERMINAL_OPTIONS, cols: size.cols, rows: size.rows });
}

export function makeWebgl(): WebglAddon | null {
  const Make = xterm.WebglAddon?.WebglAddon;
  return Make === undefined ? null : new Make();
}

/* ---- WebGL contexts: made, given back, and counted --------------------- */

/**
 * Every WebGL context the page holds, as the budget sees it.
 *
 * **Disposing the addon does not give its context back.** `@xterm/addon-webgl` 0.19.0's
 * renderer removes its canvas on dispose and never calls `loseContext`, so the context
 * lives until the canvas is garbage-collected — and WebView2 counts it against its sixteen
 * until then, dropping the *oldest* live one, which may be on screen (N-WP22). So every
 * context is released by hand once its addon is disposed, and the page keeps the count the
 * acceptance script reads: `live` never above the budget (`WEBGL_BUDGET`, fourteen), and `lostByBrowser`
 * zero unless something outside the page took one.
 */
const contexts = {
  live: new Set<WebGL2RenderingContext>(),
  released: new WeakSet<WebGL2RenderingContext>(),
  made: 0,
  givenBack: 0,
  lostByBrowser: 0,
  peak: 0,
};

/** What the acceptance script reads: how many contexts are live now, and at most. */
export function webglContexts(): {
  readonly live: number;
  readonly peak: number;
  readonly made: number;
  readonly givenBack: number;
  readonly lostByBrowser: number;
} {
  return {
    live: liveContexts(),
    peak: contexts.peak,
    made: contexts.made,
    givenBack: contexts.givenBack,
    lostByBrowser: contexts.lostByBrowser,
  };
}

function liveContexts(): number {
  let live = 0;
  for (const gl of contexts.live) if (!gl.isContextLost()) live += 1;
  return live;
}

/**
 * Find and count the context an addon just made under `element`. The addon's own canvas is
 * the only one there with a WebGL2 context: asking a canvas that already has a 2D context
 * for `webgl2` returns null and makes nothing.
 */
export function trackWebgl(element: HTMLElement | undefined): WebGL2RenderingContext | null {
  if (element === undefined) return null;
  for (const canvas of element.querySelectorAll('canvas')) {
    const gl = canvas.getContext('webgl2');
    if (gl === null || contexts.live.has(gl) || contexts.released.has(gl)) continue;
    contexts.live.add(gl);
    contexts.made += 1;
    canvas.addEventListener('webglcontextlost', () => {
      if (!contexts.released.has(gl)) contexts.lostByBrowser += 1;
      contexts.live.delete(gl);
    });
    contexts.peak = Math.max(contexts.peak, liveContexts());
    return gl;
  }
  return null;
}

/** Give a context back now, rather than whenever its canvas is collected. */
export function releaseWebgl(gl: WebGL2RenderingContext | null): void {
  if (gl === null || contexts.released.has(gl)) return;
  contexts.released.add(gl);
  contexts.live.delete(gl);
  // One the browser already took (the addon's `onContextLoss`) has nothing to give back.
  if (gl.isContextLost()) return;
  contexts.givenBack += 1;
  gl.getExtension('WEBGL_lose_context')?.loseContext();
}

/**
 * Acknowledge parsed output in pieces of this much, or as soon as xterm has caught up
 * with everything that arrived — so a quiet terminal is always fully acknowledged and a
 * busy one costs one call per this many bytes.
 */
const ACK_EVERY = 32 * 1024;

type Outgoing = { readonly kind: 'text'; readonly data: string } | { readonly kind: 'bytes'; readonly data: Uint8Array };

/** What the page counts per terminal: read by the acceptance script, never stored. */
export interface TerminalStats {
  readonly received: number;
  readonly parsed: number;
  readonly maxBacklog: number;
  readonly lastParsedAt: number;
  readonly messages: number;
  /**
   * The last few messages: when each arrived from the shell and when xterm.js had parsed
   * it, on the page's clock. The acceptance script splits a key's echo into the two.
   */
  readonly recent: readonly { readonly arrived: number; readonly parsed: number | null; readonly bytes: number }[];
}

const RECENT = 8;

export interface TerminalHooks {
  /** The shell answered `pane_open`, or refused it. */
  readonly onOpened: (error?: string) => void;
  /** The shell exited; the pane stays until it is closed. */
  readonly onExit: (code: number | null) => void;
  /** The WebGL context was lost and the terminal fell back to the DOM. */
  readonly onContextLoss: () => void;
  /** The terminal's text area took the keyboard. */
  readonly onFocus: () => void;
}

export class PaneTerminal {
  /** The shell's id, once `pane_open` has answered. */
  id: number | null = null;
  /** N-WP26: the tab's folder could not be found, and the shell opened this one at home. */
  fellBack = false;
  /** `undefined` while running; the exit code (or `null`, unknown) once it has exited. */
  exit: number | null | undefined = undefined;
  closed = false;
  /** N-WP28: the shell refused to open it; it will never have an id. */
  failed = false;
  readonly term: Terminal;
  private webglAddon: WebglAddon | null = null;
  private gl: WebGL2RenderingContext | null = null;
  /** Lost or never made: this terminal draws with the DOM from now on. */
  webglLost = false;

  /** The size the pseudo-terminal was opened at, until the open answers. */
  private openedAt: PtySize;
  private queue: Outgoing[] = [];
  private writing = false;
  private unacked = 0;
  private stats = { received: 0, parsed: 0, maxBacklog: 0, lastParsedAt: 0, messages: 0 };
  private recent: { arrived: number; parsed: number | null; bytes: number }[] = [];

  constructor(
    readonly key: string,
    /** The canvas tab it is opened for, by id: the shell decides that tab's folder. */
    readonly tab: string,
    size: PtySize,
    host: HTMLElement,
    private readonly hooks: TerminalHooks,
    /**
     * N-WP28: a terminal a restore handed this page. The shell opens it in the folder it
     * stored, as a plain shell; the page names the slot and never a folder.
     */
    private readonly slot?: number,
  ) {
    this.openedAt = size;
    this.term = makeTerminal(size);
    this.term.open(host);
    this.term.onData((data) => this.send({ kind: 'text', data }));
    // Mouse reports in the X10 encoding are bytes, not text: a byte above 0x7f must reach
    // the program as that byte and not as its UTF-8 encoding.
    this.term.onBinary((data) => {
      const bytes = new Uint8Array(data.length);
      for (let index = 0; index < data.length; index += 1) bytes[index] = data.charCodeAt(index) & 0xff;
      this.send({ kind: 'bytes', data: bytes });
    });
    this.term.textarea?.addEventListener('focus', () => this.hooks.onFocus());
  }

  get renderer(): 'webgl' | 'dom' {
    return this.webglAddon === null ? 'dom' : 'webgl';
  }

  counts(): TerminalStats {
    return { ...this.stats, recent: this.recent.map((one) => ({ ...one })) };
  }

  /** Start the shell. Output that arrives before the id is drawn and acknowledged after. */
  async open(): Promise<void> {
    const output = channel<unknown>();
    output.onmessage = (message) => this.receive(message);
    try {
      const opened = await invoke<{ readonly id: number; readonly fellBack: boolean }>('pane_open', {
        tab: this.tab,
        ...(this.slot === undefined ? {} : { slot: this.slot }),
        cols: this.openedAt.cols,
        rows: this.openedAt.rows,
        generation: generation(),
        channel: output,
      });
      this.id = opened.id;
      this.fellBack = opened.fellBack;
    } catch (error) {
      this.failed = true;
      this.hooks.onOpened(String(error));
      return;
    }
    if (this.closed) {
      // Closed while it was opening: nothing in it was ever on screen to be asked about.
      await invoke('pane_close', { id: this.id, confirmed: true }).catch(() => {});
      return;
    }
    this.hooks.onOpened();
    // A resize committed while it was opening has not been sent: send it now, once.
    if (this.term.cols !== this.openedAt.cols || this.term.rows !== this.openedAt.rows) {
      this.tellSize(this.term.cols, this.term.rows);
    }
    this.flushAcks();
    void this.pump();
  }

  private receive(message: unknown): void {
    if (this.closed) return;
    // N-WP26s: output arrives as base64 strings, each small enough for Tauri to hand straight
    // to this page; a larger message would have waited where any webview could fetch it.
    // Bytes are still read, for a shell that sends them.
    const bytes = typeof message === 'string' ? fromBase64(message) : message instanceof ArrayBuffer ? new Uint8Array(message) : null;
    if (bytes !== null) {
      const length = bytes.length;
      this.stats.received += length;
      this.stats.messages += 1;
      this.stats.maxBacklog = Math.max(this.stats.maxBacklog, this.stats.received - this.stats.parsed);
      const entry = { arrived: performance.now(), parsed: null as number | null, bytes: length };
      this.recent.push(entry);
      if (this.recent.length > RECENT) this.recent.shift();
      this.term.write(bytes, () => {
        this.stats.parsed += length;
        this.stats.lastParsedAt = performance.now();
        entry.parsed = this.stats.lastParsedAt;
        this.unacked += length;
        if (this.unacked >= ACK_EVERY || this.stats.parsed === this.stats.received) this.flushAcks();
      });
      return;
    }
    if (typeof message === 'object' && message !== null && 'exit' in message) {
      const code = (message as { exit: unknown }).exit;
      this.exit = typeof code === 'number' ? code : null;
      const said = this.exit === null ? 'unknown' : String(this.exit);
      this.term.write(`\r\n\x1b[2m[the shell exited with code ${said}]\x1b[0m\r\n`);
      this.hooks.onExit(this.exit);
    }
  }

  private flushAcks(): void {
    if (this.id === null || this.closed || this.unacked === 0) return;
    const bytes = this.unacked;
    this.unacked = 0;
    invoke('pane_ack', { id: this.id, bytes }).catch(() => {});
  }

  /** Keys, a paste, a terminal's answer or a mouse report, in the order they happened. */
  private send(item: Outgoing): void {
    if (this.closed) return;
    this.queue.push(item);
    void this.pump();
  }

  private async pump(): Promise<void> {
    if (this.writing || this.id === null) return;
    this.writing = true;
    try {
      while (this.queue.length > 0 && !this.closed) {
        const batch = this.queue.splice(0);
        const id = this.id;
        if (batch.every((item) => item.kind === 'text')) {
          await invoke('pane_write', { id, data: batch.map((item) => item.data).join('') }).catch(() => {});
        } else {
          const encoder = new TextEncoder();
          const parts = batch.map((item) => (item.kind === 'text' ? encoder.encode(item.data) : item.data));
          const all = new Uint8Array(parts.reduce((total, part) => total + part.length, 0));
          let at = 0;
          for (const part of parts) {
            all.set(part, at);
            at += part.length;
          }
          await invoke('pane_write_bytes', { id, data: Array.from(all) }).catch(() => {});
        }
      }
    } finally {
      this.writing = false;
    }
  }

  /**
   * Reflow to a new size and tell the pseudo-terminal. Called once per committed gesture,
   * and only for a size that changed (`GridModel.commit`).
   */
  resize(size: PtySize): void {
    if (this.closed) return;
    if (this.term.cols !== size.cols || this.term.rows !== size.rows) this.term.resize(size.cols, size.rows);
    if (this.id !== null) this.tellSize(size.cols, size.rows);
  }

  private tellSize(cols: number, rows: number): void {
    if (this.id === null || this.exit !== undefined) return;
    invoke('pane_resize', { id: this.id, cols, rows }).catch(() => {});
  }

  /** Draw with WebGL or with the DOM. A terminal whose context was lost stays on the DOM. */
  useWebgl(on: boolean): void {
    if (this.closed) return;
    if (!on) {
      this.dropWebgl();
      return;
    }
    if (this.webglAddon !== null || this.webglLost) return;
    try {
      const addon = makeWebgl();
      if (addon === null) {
        this.webglLost = true;
        return;
      }
      addon.onContextLoss(() => {
        // xterm.js fires this three seconds after the browser took the context, having
        // waited for a restore that does not come (N-WP22). Disposing the addon is its
        // documented way back to the DOM renderer.
        if (this.webglAddon === addon) this.dropWebgl();
        else addon.dispose();
        this.webglLost = true;
        this.hooks.onContextLoss();
      });
      this.term.loadAddon(addon);
      this.webglAddon = addon;
      this.gl = trackWebgl(this.term.element);
    } catch {
      this.dropWebgl();
      this.webglLost = true;
    }
  }

  /** Back to the DOM renderer, and the context given back now rather than at collection. */
  private dropWebgl(): void {
    const addon = this.webglAddon;
    const gl = this.gl;
    this.webglAddon = null;
    this.gl = null;
    addon?.dispose();
    releaseWebgl(gl);
  }

  focus(): void {
    if (!this.closed) this.term.focus();
  }

  /** The last `count` lines of what the terminal shows, as text. */
  lines(count: number): string[] {
    const buffer = this.term.buffer.active;
    const out: string[] = [];
    const end = buffer.baseY + buffer.cursorY;
    for (let line = Math.max(0, end - count + 1); line <= end; line += 1) {
      out.push(buffer.getLine(line)?.translateToString(true) ?? '');
    }
    return out;
  }

  /**
   * End the terminal on the page — and, unless the shell has already closed it
   * (`tell: false`, N-WP28's close that asked first), its shell and everything it started.
   */
  close({ tell = true }: { readonly tell?: boolean } = {}): void {
    if (this.closed) return;
    this.closed = true;
    const id = this.id;
    this.dropWebgl();
    this.term.dispose();
    if (id !== null && tell) invoke('pane_close', { id, confirmed: true }).catch(() => {});
  }
}
