/**
 * The one seam between the canvas and the desktop application.
 *
 * The canvas is the application's own page, and everything it draws comes from the data
 * engine running in the application (`apps/desktop/src/data.rs`), asked for through the
 * commands below. The page also runs without the application — demo mode, screenshots, a
 * test — so the application is *detected* rather than assumed, and this module is the only
 * place that does the detecting.
 *
 * Detection is `window.__TAURI__`. The application sets `withGlobalTauri`, so the global is
 * present exactly when the page is inside it; anywhere else it is `undefined` and every
 * method below answers `undefined` rather than throwing. Nothing here imports
 * `@tauri-apps/api` — the canvas has no runtime dependencies.
 *
 * The commands are the application's own (`apps/desktop/src/main.rs`, `data.rs`), granted
 * to this page in the webview labelled `canvas` and to nothing else
 * (`apps/desktop/capabilities/canvas.json`).
 */
import { t } from '../src/strings.ts';
import type { ShellSession } from '../src/pane-link.ts';

/** What *show this pane* did. Mirrors `Shown` in `apps/desktop/src/links.rs`. */
export interface PaneShown {
  /** Whether the session runs in a pane, which is now shown. */
  readonly linked: boolean;
  /** Whether the window went from the canvas alone to the split view to show it. */
  readonly viewChanged: boolean;
}

/** What the shell reports about itself. Mirrors `ShellInfo` in `main.rs`. */
export interface ShellInfo {
  readonly shell: boolean;
  readonly version: string;
  readonly platform: string;
  readonly jumpSupported: boolean;
  /**
   * N-WP-L7: why it cannot, in one word — `wayland`, `x11`, or absent.
   *
   * Absent on Windows, where it can; absent on macOS and on a Linux session that will
   * not say what it is running on, where *not yet* is the whole answer. One word rather
   * than a sentence, because the sentence belongs in the catalogues with every other
   * sentence — see {@link jumpBlockedKey}.
   */
  readonly jumpBlocker?: string | null;
  /**
   * N-WP26: whether this shell has the terminals module — Windows, until N-WP29. Absent
   * from an older shell, which the canvas reads as "no": nothing is drawn for a feature the
   * machine cannot answer for.
   */
  readonly panesSupported?: boolean;
}

/** The terminals module's state. Mirrors `PanesState` in `apps/desktop/src/switches.rs`. */
export interface PanesState {
  readonly supported: boolean;
  readonly enabled: boolean;
  readonly agent: 'none' | 'claude' | 'codex';
  readonly view: 'canvas' | 'split' | 'grid';
  /** Terminals open or opening. */
  readonly open: number;
  /** Why the change asked for was not made: `terminals-open`. */
  readonly refused?: string | null;
}

/** A change to the terminals module; what is left out stays as it is. */
export interface PanesChange {
  readonly enabled?: boolean;
  readonly agent?: PanesState['agent'];
  readonly view?: PanesState['view'];
}

/** One canvas tab as the shell is told it: the root exactly as the canvas has it. */
export interface ShellTab {
  readonly id: string;
  readonly name: string;
  readonly kind: string;
  readonly root?: string;
}

/** What rung (b) found. Mirrors `TabOutcome` in `apps/desktop/src/jump.rs`. */
export interface TabOutcome {
  readonly matched: boolean;
  readonly title?: string | null;
  readonly index?: number | null;
  readonly window?: number | null;
  readonly source?: string | null;
  readonly tier?: string | null;
  readonly ambiguous: boolean;
  readonly selected: boolean;
  readonly candidates: number;
  readonly reason?: string | null;
}

/** What a jump did. Mirrors `JumpOutcome` in `apps/desktop/src/jump.rs`. */
export interface JumpOutcome {
  readonly raised: boolean;
  readonly rung: string;
  readonly host?: string;
  readonly depth?: number;
  readonly title?: string;
  readonly tab?: TabOutcome | null;
  readonly message: string;
}

/**
 * What `state_subscribe` and `state_next` answer, parsed. The state is the JSON
 * `nazar_core::wire` produces (`../src/wire.ts`); an ending carries at least its id.
 */
export interface StateDelivery {
  readonly cursor: number;
  readonly state?: unknown;
  readonly ended?: readonly { readonly id?: unknown }[];
}

/**
 * Why a data command failed: `not-found` (the old 404 — an id nobody has) or `unavailable`
 * (the old 503 — the engine is starting, restarting, or failed).
 */
export type DataError = 'not-found' | 'unavailable';

/** The answer of a data command: its parsed JSON, or why there is none. */
export type DataAnswer<T> = { readonly ok: true; readonly value: T } | { readonly ok: false; readonly error: DataError };

/** The sliver of the injected global this file uses. */
interface TauriGlobal {
  readonly core?: {
    invoke(command: string, args?: Record<string, unknown>): Promise<unknown>;
  };
  readonly event?: {
    listen(event: string, handler: () => void): Promise<unknown>;
  };
}

declare global {
  interface Window {
    readonly __TAURI__?: TauriGlobal;
  }
}

/**
 * The desktop shell, when the canvas is running inside it.
 *
 * Every method resolves rather than rejects: a command that fails is a shell that could
 * not do the thing, which the canvas reports as a sentence in a hint. It is never a
 * reason for an unhandled rejection in a monitoring tool.
 */
export class Shell {
  private readonly invoke: (
    command: string,
    args?: Record<string, unknown>,
  ) => Promise<unknown>;

  private readonly events: TauriGlobal['event'];

  private constructor(invoke: TauriGlobal['core'], events: TauriGlobal['event']) {
    this.invoke = invoke!.invoke.bind(invoke);
    this.events = events;
  }

  /** The shell hosting this page, or `undefined` outside the application (the demo canvas a script serves). */
  static detect(host: Window = window): Shell | undefined {
    const core = host.__TAURI__?.core;
    return typeof core?.invoke === 'function' ? new Shell(core, host.__TAURI__?.event) : undefined;
  }

  private async call<T>(command: string, args?: Record<string, unknown>): Promise<T | undefined> {
    try {
      return (await this.invoke(command, args)) as T;
    } catch {
      return undefined;
    }
  }

  /**
   * A data command. Its answer is a JSON string (`data.rs` says why a string), parsed here;
   * a failure is one of the two words the shell answers with, anything else `unavailable`.
   */
  private async data<T>(command: string, args?: Record<string, unknown>): Promise<DataAnswer<T>> {
    try {
      const text = await this.invoke(command, args);
      return { ok: true, value: JSON.parse(String(text)) as T };
    } catch (error) {
      return { ok: false, error: error === 'not-found' ? 'not-found' : 'unavailable' };
    }
  }

  /** The whole state now, and where the next {@link stateNext} continues from. */
  stateSubscribe(task: boolean): Promise<DataAnswer<StateDelivery>> {
    return this.data<StateDelivery>('state_subscribe', { task });
  }

  /** What happened after `cursor`: endings, then the newest state. Waits up to 20 s. */
  stateNext(cursor: number, task: boolean): Promise<DataAnswer<StateDelivery>> {
    return this.data<StateDelivery>('state_next', { cursor, task });
  }

  /** One page of past sessions. */
  historyList<T>(limit: number, offset: number): Promise<DataAnswer<T>> {
    return this.data<T>('history_list', { limit, offset });
  }

  /** Every past session id. */
  historyIds<T>(): Promise<DataAnswer<T>> {
    return this.data<T>('history_ids');
  }

  /** One past session. */
  historyOpen<T>(sessionId: string, task: boolean): Promise<DataAnswer<T>> {
    return this.data<T>('history_open', { sessionId, task });
  }

  /** Open one of the page's two links in the machine's browser, by name. */
  openLink(link: 'repository' | 'usage'): Promise<null | undefined> {
    return this.call<null>('open_link', { link });
  }

  /** What the shell is and what it can do. */
  info(): Promise<ShellInfo | undefined> {
    return this.call<ShellInfo>('shell_info');
  }

  /** Bring the terminal running this process to the front. */
  jump(pid: number): Promise<JumpOutcome | undefined> {
    return this.call<JumpOutcome>('jump_to_session', { pid });
  }

  /** Whether the machine starts Nazar at login. */
  autostart(): Promise<boolean | undefined> {
    return this.call<boolean>('get_autostart');
  }

  /** Turn the startup entry on or off; resolves with what it is now. */
  setAutostart(enabled: boolean): Promise<boolean | undefined> {
    return this.call<boolean>('set_autostart', { enabled });
  }

  /**
   * N-WP15a: is this machine in recording mode — task text hard-disabled?
   *
   * `true` means the data engine runs without task text, so this page cannot be
   * shown a task line however its own switch is set. `undefined` means the shell did
   * not answer, which the canvas reads as "not on": the safe direction here is the
   * one that leaves the page's own switch in charge, and that switch is itself off by
   * default.
   */
  taskTextOff(): Promise<boolean | undefined> {
    return this.call<boolean>('get_task_text_off');
  }

  /**
   * Turn recording mode on or off; resolves with what it is **now**.
   *
   * The shell rewrites `desktop.json` and restarts the data engine with its readers
   * built for the new answer, so this call takes about as long as a start and the
   * canvas subscribes again once it resolves. It answers with the state it reached
   * rather than the one it was asked for, so a restart that failed paints the switch
   * back instead of leaving a control that lies.
   */
  setTaskTextOff(off: boolean): Promise<boolean | undefined> {
    return this.call<boolean>('set_task_text_off', { off });
  }

  /** N-WP26: the terminals module's switch, its two agent switches and its view. */
  panes(): Promise<PanesState | undefined> {
    return this.call<PanesState>('get_panes');
  }

  /**
   * Change any of them; resolves with what they are **now**. Turning the module off while
   * a terminal is open is refused — `refused: 'terminals-open'` — and the answer says so
   * rather than ending somebody's work.
   */
  setPanes(change: PanesChange): Promise<PanesState | undefined> {
    return this.call<PanesState>('set_panes', { ...change });
  }

  /**
   * N-WP26: tell the shell the tabs and which one is active, so a terminal opened in a
   * project tab starts in that project's folder. The roots are the ones this page already
   * has — what the wire carried, home collapsed and long paths cut — and nothing more.
   */
  setTabs(active: string, tabs: readonly ShellTab[]): Promise<void> {
    return this.call<undefined>('set_tabs', { active, tabs: tabs.map((tab) => ({ ...tab })) }).then(() => {});
  }

  /**
   * N-WP27: tell the shell the live, local sessions this canvas draws, so it can link each
   * to the terminal pane it runs in and draw the card's name and state on that pane. The
   * list is `shellSessions`'s (`src/pane-link.ts`): metadata the page already has, the card
   * names included, and the shell keeps it in memory only.
   */
  setSessions(sessions: readonly ShellSession[]): Promise<void> {
    return this.call<undefined>('set_sessions', { sessions: sessions.map((one) => ({ ...one })) }).then(() => {});
  }

  /**
   * N-WP27: the jump for a session linked to a terminal pane — the shell shows the grid,
   * brings the pane's tab forward and puts the keyboard in it. `linked: false`, or no
   * answer, means the old jump is the one to run.
   */
  showInPanes(sessionId: string): Promise<PaneShown | undefined> {
    return this.call<PaneShown>('show_in_panes', { session: sessionId });
  }

  /** Call `handler` whenever the shell says the terminals module changed. */
  onPanesChanged(handler: () => void): void {
    void this.events?.listen('panes-changed', () => handler()).catch(() => {});
  }
}

/** What a browser is told when it double-clicks a card. */
export function jumpNeedsShell(): string {
  return t('hint.jumpNeedsShell');
}

/**
 * N-WP-L7: which sentence a shell that cannot jump has to say for itself.
 *
 * The message key rather than the message, for one reason worth stating: the canvas
 * paints this line by pointing its `data-nz-rich` attribute at a key, so a language
 * switch redraws it out of the new catalogue like every other sentence on the page. A
 * string captured here would be frozen in whatever language the shell answered in.
 *
 * `undefined` for every shell that has nothing to add — Windows, macOS, a Linux session
 * that would not say what it is running on, and an older shell whose `shell_info` has no
 * such field at all. The canvas falls back to what it did before N-WP-L7 in each case:
 * the sentence about double-clicking when the jump works, and no sentence when it does
 * not.
 */
export function jumpBlockedKey(blocker: string | null | undefined): string | undefined {
  if (blocker === 'wayland') return 'about.jump.wayland';
  if (blocker === 'x11') return 'about.jump.x11';
  return undefined;
}

/**
 * What to do about a terminal whose tabs Nazar could not tell apart.
 *
 * The shell matches a tab by its title, and a terminal's title is the session's own
 * generated one. A session that has not been titled yet — a brand new one, or one whose
 * terminal a shell prompt has overwritten — leaves nothing to match on, and `/rename` is
 * the one action that fixes it from where the user is sitting.
 */
export function tabNeedsAName(): string {
  return t('hint.tabNeedsAName');
}

/**
 * The sentence a jump produces, from either mode.
 *
 * One function so the hint reads the same wherever it came from, and so the "no shell"
 * case is a sentence rather than a missing feature nobody explains.
 *
 * The tip is added only when it would help. A terminal with one tab needed no matching, and
 * a terminal that published no tabs at all is not going to publish one because a session
 * was renamed — in both cases the advice would be noise on top of a jump that worked.
 */
export function jumpHint(outcome: JumpOutcome | undefined): string {
  if (outcome === undefined) return t('hint.shellSilent');
  const tab = outcome.tab;
  // `outcome.message` is the shell's own sentence about what it found, built in
  // `apps/desktop/src/jump.rs` from window titles and process names. It stays in
  // English for the same reason a reader's error does: no catalogue can know in
  // advance what a machine will say about its own windows.
  if (!tab || tab.matched || tab.candidates < 2) return outcome.message;
  return `${outcome.message} — ${tabNeedsAName()}`;
}
