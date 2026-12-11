/**
 * The shell's commands, as the grid page calls them (N-WP25).
 *
 * ```text
 *   pane_open        { tab, cols, rows, generation,      → { id, fellBack }; the channel
 *                      channel }                          carries the output as base64
 *                                                         strings (N-WP26s), and the shell
 *                                                         decides the tab's folder (N-WP26)
 *   pane_context     {}                                  → the tabs, the view, the agent
 *   pane_set_view    { view }                            the grid's own view control
 *   pane_write       { id, data: string }                keys, pastes, the terminal's answers
 *   pane_write_bytes { id, data: number[] }              xterm's onBinary: mouse reports
 *   pane_resize      { id, cols, rows }                  once per gesture, when it ends
 *   pane_ack         { id, bytes }                       output handed to xterm and parsed
 *   pane_close       { id }                              the shell and its whole tree end
 * ```
 *
 * Granted only to the webview labelled `panes` (`apps/desktop/capabilities/panes.json`).
 * `window.__TAURI__` is looked up on every call rather than kept, and every call is
 * written to a short log the acceptance script reads (`scripts/panes-grid-acceptance.mjs`):
 * how many times each terminal was resized per gesture is the package's acceptance, and
 * the page counting its own calls is the cheapest honest way to know.
 */

/** A Tauri channel: the shell sends, the page receives in order. */
export interface Channel<T> {
  onmessage: (message: T) => void;
}

interface TauriCore {
  invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T>;
  Channel: new <T>() => Channel<T>;
}

interface TauriEvents {
  listen(event: string, handler: () => void): Promise<() => void>;
}

interface TauriGlobal {
  readonly core: TauriCore;
  readonly event?: TauriEvents;
}

function tauri(): TauriCore {
  const found = (globalThis as { __TAURI__?: TauriGlobal }).__TAURI__;
  if (found === undefined) throw new Error('this page runs only inside the Nazar desktop shell');
  return found.core;
}

/** Whether the shell's IPC is here at all: a copy of the page opened in a browser has none. */
export function available(): boolean {
  return (globalThis as { __TAURI__?: TauriGlobal }).__TAURI__ !== undefined;
}

/** One call, as the log keeps it: the command and the numbers in it, never the data. */
export interface LoggedCall {
  readonly at: number;
  readonly cmd: string;
  readonly id?: number;
  readonly cols?: number;
  readonly rows?: number;
  readonly bytes?: number;
}

const LOG_LIMIT = 4000;
const log: LoggedCall[] = [];
let logged = 0;

/** The calls made so far, from the `from`-th one on, and how many there have been. */
export function calls(from = 0): { readonly total: number; readonly calls: LoggedCall[] } {
  const first = logged - log.length;
  return { total: logged, calls: log.slice(Math.max(0, from - first)) };
}

function record(cmd: string, args: Record<string, unknown>): void {
  const entry: { -readonly [K in keyof LoggedCall]: LoggedCall[K] } = { at: performance.now(), cmd };
  if (typeof args['id'] === 'number') entry.id = args['id'];
  if (typeof args['cols'] === 'number') entry.cols = args['cols'];
  if (typeof args['rows'] === 'number') entry.rows = args['rows'];
  if (typeof args['bytes'] === 'number') entry.bytes = args['bytes'];
  log.push(entry);
  logged += 1;
  if (log.length > LOG_LIMIT) log.splice(0, log.length - LOG_LIMIT);
}

/** Call a command. Acks are not logged: there are thousands of them under a flood. */
export function invoke<T>(cmd: string, args: Record<string, unknown>): Promise<T> {
  if (cmd !== 'pane_ack') record(cmd, args);
  return tauri().invoke<T>(cmd, args);
}

/**
 * N-WP26s: the generation the shell gave this page in its first `pane_context`. Every
 * `pane_open` names it, and the shell refuses one that names a generation a reload has
 * ended — so a terminal asked for by a page that is gone is never opened.
 */
let pageGeneration: number | undefined;

export function setGeneration(generation: number | undefined): void {
  if (pageGeneration === undefined && typeof generation === 'number') pageGeneration = generation;
}

export function generation(): number | undefined {
  return pageGeneration;
}

export function channel<T>(): Channel<T> {
  const { Channel: Make } = tauri();
  return new Make<T>();
}

/**
 * N-WP26: call `handler` whenever the shell says something changed. The event's payload is
 * ignored on purpose — a page holding `core:default` could emit an event, the canvas
 * included, and although N-WP26s took that permission from both pages the rule stays — so
 * the handler asks the shell again through `pane_context`.
 */
export function onChanged(handler: () => void): void {
  const events = (globalThis as { __TAURI__?: TauriGlobal }).__TAURI__?.event;
  void events?.listen('panes-changed', () => handler());
}
