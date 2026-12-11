/**
 * The grid on screen: panes laid out by `GridModel`, the gestures that change it, and the
 * renderer budget (N-WP25).
 *
 * Everything this file decides is asked of `../src/grid.ts`; what is here is the DOM. Each
 * pane is a title bar over a body, and the body holds the terminal's own box — sized to
 * the pseudo-terminal's cells and drawn at the pane's scale, `transform: scale(…)`, so a
 * pane under the floor shows its whole 80 × 24 or more, smaller, and a pane above it shows
 * more cells at the same font.
 *
 * **Gestures** (`docs/PANES.md`, "Decided"):
 * - a title bar dragged onto another pane swaps the two;
 * - a shared edge, or a corner where borders cross, dragged: neighbours give way; the
 *   panes are redrawn under the pointer at their old size, shrunk to fit, and the
 *   pseudo-terminals are told once, when the pointer is let go;
 * - a double-click on a title bar zooms that terminal over the whole grid, and a second
 *   one — or Escape, when the keyboard is not in a terminal — restores it. The others are
 *   hidden and keep running.
 *
 * **Tabs (N-WP26, `docs/PANES.md` answer 4).** One grid per canvas tab, plus All's, which
 * holds every terminal. A terminal belongs to the tab it was opened in and reflows only in
 * that tab's grid; on All it is *foreign* — laid out with the others and drawn shrunk to
 * its slot, never resized — unless it was opened on All, or its tab went and All took it
 * in. Which tab is shown follows the canvas's active tab, and the bar's own tab strip
 * shows another one without telling the canvas. Showing a tab resizes nothing: every grid
 * is kept at the current box and told its sizes when its layout changes, shown or not.
 *
 * **Linked sessions (N-WP27).** A pane the shell linked to a session wears the session's
 * card: its name, which agent it is, a bead in the card's state colour, and a ring round the
 * whole pane while the session waits for the person (`../src/links.ts`). The title still
 * names the terminal's tab first. And when the canvas jumps to a linked card, the shell
 * asks this page to *show this pane*: its tab comes forward, a zoom that hides it is undone,
 * the pane is marked for a moment and the keyboard goes into its terminal.
 */
import type { Grip, Metrics, PaneFit, PtySize, Resize } from '../src/grid.ts';
import { foreignScale, GridModel, paneAt, previewScale, ptyBox, WEBGL_BUDGET } from '../src/grid.ts';
import { badgeFor, freshReveal, linksByTerminal } from '../src/links.ts';
import type { PaneLink, Reveal } from '../src/links.ts';
import { ALL_TAB, TabBook } from '../src/tabs.ts';
import type { ShellTab } from '../src/tabs.ts';
import type { Rect } from '../src/tree.ts';
import { ids, readPaneTab, renameLeaves, toStored } from '../src/tree.ts';
import { Asker } from './ask.ts';
import type { AskElements, Question } from './ask.ts';
import { calls, generation, invoke } from './ipc.ts';
import { PaneTerminal, webglContexts } from './terminal.ts';

/** What the shell tells the page (`pane_context`): never a folder, only tabs by id and name. */
export interface PaneContext {
  readonly view: 'canvas' | 'split' | 'grid';
  readonly agent: 'none' | 'claude' | 'codex';
  readonly debug: boolean;
  readonly active: string;
  readonly tabs: readonly ShellTab[];
  /** N-WP27: the linked panes, by terminal id — the card's name and state, nothing more. */
  readonly links?: readonly PaneLink[];
  /** N-WP27: the pane the canvas last asked to be shown. */
  readonly reveal?: Reveal | null;
  /**
   * N-WP26s: this page's generation, named when it opens a terminal. A request a page made
   * before it reloaded opens nothing.
   */
  readonly generation?: number;
  /** N-WP28: whether the grid is on screen — the only time a tab is brought back. */
  readonly shown?: boolean;
  /** N-WP28: the quit question, while one is out. */
  readonly ask?: Question | null;
  /** N-WP28: the words of the bar's Close all, from the shell. */
  readonly strings?: { readonly closeAll: string; readonly closeAllTitle: string };
}

/** What `pane_restore` answers (N-WP28): a tab's grid with a slot at each leaf, or why not. */
interface Restored {
  readonly state: 'restored' | 'nothing' | 'later';
  readonly manual?: boolean;
  readonly tree?: unknown;
}

/** What `pane_close` answers (N-WP28). */
interface Closing {
  readonly closed: boolean;
  readonly ask?: Question | null;
}

/** How long after a finished change the arrangement is proposed, so a burst is one write. */
const PROPOSE_MS = 150;

/**
 * How long a pane shown by a jump glows: two pulses of `pane-revealed` (`panes.css`),
 * 750 ms each, or the static highlight that replaces them when the person asked for less
 * motion.
 */
export const REVEAL_MS = 1500;

/** The chrome the page draws, in CSS pixels. `panes.css` reads these as custom properties. */
export const CHROME = {
  /** The title bar. */
  title: 22,
  /** The border each pane draws on its right and bottom. */
  border: 1,
  /** The terminal's padding inside its own box, left and top. */
  padLeft: 4,
  padTop: 2,
  /** xterm.js's scrollbar, which it lays beside the cells (`DEFAULT_SCROLL_BAR_WIDTH`). */
  scrollbar: 14,
} as const;

/** How far either side of a border a press still takes it. */
const REACH = 4;
/** How far a title bar must move before a press becomes a drag. */
const DRAG_START = 5;
/** How long the grid's box must be still before the pseudo-terminals are told (N-WP24). */
const SETTLE_MS = 120;

export function metricsFor(cell: { readonly w: number; readonly h: number }): Metrics {
  return {
    cell,
    frame: { w: CHROME.border, h: CHROME.title + CHROME.border },
    inset: { w: CHROME.padLeft + CHROME.scrollbar, h: CHROME.padTop },
  };
}

interface Pane {
  readonly terminal: PaneTerminal;
  readonly root: HTMLElement;
  readonly title: HTMLElement;
  /** N-WP27: the linked session's part of the title bar. */
  readonly session: HTMLElement;
  readonly meta: HTMLElement;
  readonly body: HTMLElement;
  readonly host: HTMLElement;
  /** What the terminal was last drawn as, at the end of the last gesture. */
  drawn: PaneFit | null;
}

type Gesture =
  | { readonly kind: 'resize'; readonly pointer: number; readonly x: number; readonly y: number; readonly grip: Grip }
  | {
      readonly kind: 'title';
      readonly pointer: number;
      readonly x: number;
      readonly y: number;
      readonly key: string;
      moving: boolean;
      target: string | undefined;
    };

export interface GridElements {
  readonly grid: HTMLElement;
  readonly status: HTMLElement;
  readonly empty: HTMLElement;
  /** N-WP26: the tab strip and the view control in the bar. */
  readonly tabs: HTMLElement;
  readonly views: HTMLElement;
  /** N-WP28: Close all, and the question asked before an agent is ended. */
  readonly closeAll: HTMLButtonElement;
  readonly ask: AskElements;
}

export class GridPage {
  /** Each terminal's tab, and the canvas's tabs as the grid knows them (N-WP26). */
  private readonly book = new TabBook();
  /** One grid per tab, by the tab's key; All's holds every terminal. */
  private readonly models = new Map<string, GridModel>();
  /** The tab on screen. */
  private shownTab = ALL_TAB;
  /** The canvas's active tab, as last told; a change of it moves the grid there. */
  private canvasActive: string | null = null;
  private context: PaneContext | null = null;
  private readonly panes = new Map<string, Pane>();
  private readonly grips: HTMLElement;
  private readonly ghost: HTMLElement;
  private shown: Grip[] = [];
  private gesture: Gesture | null = null;
  private active: string | null = null;
  private settle = 0;
  private made = 0;
  /** N-WP27: what each linked terminal shows, by its shell-side id. */
  private links = new Map<number, PaneLink>();
  /** N-WP27: the last *show this pane* acted on, and how many have been. */
  private revealSerial = 0;
  private revealed = 0;
  /** The timer that takes each glowing pane's mark off, so a second jump restarts it. */
  private readonly revealTimers = new Map<string, number>();
  /** N-WP28: the canvas tabs this page has asked to bring back, by id. */
  private readonly asked = new Set<string>();
  /** N-WP28: restores in flight; the arrangement is not proposed while one is. */
  private restoring = 0;
  /** N-WP28: how many terminals restores opened, for the acceptance script. */
  private restoredCount = 0;
  private proposing = 0;
  private proposals = 0;
  /** N-WP28: the question asked before an agent is ended, and the last quit it asked. */
  private readonly asker: Asker;
  private quitSerial = 0;

  constructor(
    private readonly elements: GridElements,
    metrics: Metrics,
  ) {
    this.asker = new Asker(elements.ask);
    this.models.set(ALL_TAB, new GridModel(this.measureBox(), metrics));
    this.grips = document.createElement('div');
    this.grips.className = 'grips';
    this.ghost = document.createElement('div');
    this.ghost.className = 'ghost';
    this.ghost.hidden = true;
    elements.grid.append(this.grips, this.ghost);
    this.listen();
    this.render(false);
  }

  /* ---- the grids ---------------------------------------------------- */

  /** All's grid, which holds every terminal. */
  private get everything(): GridModel {
    return this.gridOf(ALL_TAB);
  }

  /** The grid on screen. */
  private get model(): GridModel {
    return this.gridOf(this.shownTab);
  }

  /** A tab's grid, made at the current box and cell the first time it is needed. */
  private gridOf(key: string): GridModel {
    let model = this.models.get(key);
    if (model === undefined) {
      const all = this.models.get(ALL_TAB);
      model = new GridModel(all?.box ?? this.measureBox(), all?.metrics ?? this.model.metrics);
      this.models.set(key, model);
    }
    return model;
  }

  /* ---- tabs and the view (N-WP26) ----------------------------------- */

  /**
   * What the shell said: the canvas's tabs, the active one, the view and the agent switch.
   * A tab the canvas removed takes no terminal with it — All takes them in — and a new
   * active tab in the canvas brings the grid along.
   */
  setContext(context: PaneContext): void {
    this.context = context;
    const { adopted, gone } = this.book.reconcile(context.tabs);
    const resizes: Resize[] = [];
    for (const { terminal, from } of adopted) {
      resizes.push(...this.everything.adopt(terminal, this.models.get(from)?.told(terminal)).resizes);
    }
    for (const key of gone) this.models.delete(key);
    if (this.book.tab(this.shownTab) === undefined) this.shownTab = ALL_TAB;
    if (context.active !== this.canvasActive) {
      this.canvasActive = context.active;
      const key = this.book.keyOf(context.active);
      if (key !== undefined && key !== this.shownTab) this.show(key);
    }
    this.links = linksByTerminal(context.links);
    for (const key of this.panes.keys()) this.describe(key);
    this.paintTabs();
    this.paintViews();
    this.apply(resizes);
    const reveal = freshReveal(context.reveal, this.revealSerial);
    if (reveal !== null) {
      this.revealSerial = reveal.serial;
      this.reveal(reveal.terminal);
    }
    // N-WP28.
    if (context.strings !== undefined) {
      this.elements.closeAll.textContent = context.strings.closeAll;
      this.elements.closeAll.title = context.strings.closeAllTitle;
      this.elements.closeAll.hidden = false;
    }
    // A tab the canvas removed: its terminals moved to All, and the arrangement says so.
    if (adopted.length > 0 || gone.length > 0) this.scheduleProposal();
    this.askToQuit(context.ask ?? null);
    this.maybeRestore();
  }

  /* ---- what is remembered (N-WP28) ---------------------------------- */

  /**
   * Bring the tab on screen back as it was arranged — once per tab in this page's life, and
   * only while the grid is on screen and no quit is being asked. The shell decides the rest
   * (`apps/desktop/src/remember.rs`): it answers `later` when it is not the time after all,
   * and the tab is asked again next time.
   */
  private maybeRestore(): void {
    const context = this.context;
    if (context?.shown !== true || (context.ask ?? null) !== null) return;
    const tab = this.book.tab(this.shownTab);
    if (tab === undefined || this.asked.has(tab.id)) return;
    this.asked.add(tab.id);
    this.restoring += 1;
    void invoke<Restored | null>('pane_restore', { generation: generation(), tab: tab.id })
      .then((restored) => {
        if (restored === null || restored.state === 'later') {
          this.asked.delete(tab.id);
          return;
        }
        if (restored.state === 'restored') this.restoreTab(tab.key, tab.id, restored);
      })
      .catch(() => this.asked.delete(tab.id))
      .finally(() => {
        this.restoring -= 1;
        this.scheduleProposal();
      });
  }

  /**
   * Put a restored tab's panes on the page and open each one's terminal from its slot. The
   * tree is read as the stored form is (`readPaneTab`), its slots become this page's keys,
   * and every terminal opens as a plain shell in the folder the shell kept — the page never
   * learns which. Nothing takes the keyboard: nobody asked for these by typing.
   */
  private restoreTab(key: string, tabId: string, restored: Restored): void {
    if (this.book.tab(key) === undefined) return;
    const read = readPaneTab({ manual: restored.manual === true, tree: restored.tree });
    const slots = ids(read.tree).filter((slot) => /^\d{1,10}$/u.test(slot));
    if (slots.length === 0) return;
    const keys = new Map<string, string>();
    for (const slot of slots) {
      this.made += 1;
      keys.set(slot, `p${this.made}`);
    }
    const tree = renameLeaves(read.tree, (slot) => keys.get(slot));
    for (const pane of keys.values()) this.book.open(pane, key);
    const { opened, resizes: own } = this.gridOf(key).restore({ tree, manual: read.manual });
    const resizes = [...own];
    if (key !== ALL_TAB) {
      for (const pane of keys.values()) resizes.push(...this.everything.add(pane, { foreign: true }).resizes);
    }
    const terminals: PaneTerminal[] = [];
    for (const [slot, pane] of keys) {
      const size = opened.get(pane);
      if (size === undefined) continue;
      terminals.push(this.mount(pane, tabId, size, Number(slot)));
    }
    this.restoredCount += terminals.length;
    this.paintTabs();
    this.apply(resizes);
    for (const terminal of terminals) {
      void terminal.open().then(() => {
        this.describe(terminal.key);
        this.scheduleProposal();
      });
    }
  }

  /**
   * Tell the shell how the grids are arranged now, a moment after a finished change: a
   * terminal opened or closed, a drag let go, a swap, *even out*, a tab the canvas removed.
   * Never during a gesture — its end proposes — and not while a terminal is still opening
   * or a tab is being brought back, whose ends propose too. Each leaf is the shell's id for
   * the terminal; All sends only the terminals it owns, never another tab's. The shell keeps
   * what it can check and decides each terminal's folder itself.
   */
  private scheduleProposal(): void {
    clearTimeout(this.proposing);
    this.proposing = window.setTimeout(() => this.propose(), PROPOSE_MS);
  }

  private propose(): void {
    if (this.gesture !== null || this.restoring > 0) return;
    for (const pane of this.panes.values()) {
      if (pane.terminal.id === null && !pane.terminal.failed && !pane.terminal.closed) return;
    }
    const tabs: { tab: string; manual: boolean; tree: unknown }[] = [];
    for (const [key, model] of this.models) {
      const tab = this.book.tab(key);
      if (tab === undefined) continue;
      const tree = renameLeaves(model.tab.tree, (pane) => {
        if (model.isForeign(pane)) return undefined;
        const id = this.panes.get(pane)?.terminal.id;
        return id === null || id === undefined ? undefined : String(id);
      });
      tabs.push({ tab: tab.id, manual: model.tab.manual, tree: toStored({ tree, manual: model.tab.manual }).tree });
    }
    this.proposals += 1;
    void invoke('pane_arrange', { generation: generation(), tabs }).catch(() => {});
  }

  /* ---- asking before an agent ends (N-WP28) ------------------------- */

  /** Whether a question is on screen; the grid's shortcuts wait until it is answered. */
  get asking(): boolean {
    return this.asker.open;
  }

  /**
   * The quit question, as the shell holds it: drawn when it is new, said to be on screen,
   * and answered; taken away when the shell called it off.
   */
  private askToQuit(question: Question | null): void {
    if (question === null) {
      if (this.asker.isShowing('quit')) this.asker.dismiss();
      return;
    }
    if (question.serial <= this.quitSerial) return;
    this.quitSerial = question.serial;
    this.cancelGesture();
    const answer = this.asker.ask(question);
    void invoke('pane_answer', { serial: question.serial, answer: 'shown' }).catch(() => {});
    void answer.then((end) => {
      void invoke('pane_answer', { serial: question.serial, answer: end ? 'end' : 'keep' }).catch(() => {});
    });
  }

  /**
   * Close terminals, asking first when the shell says an agent would end. A terminal still
   * opening has nothing in it yet, and closes here; the shell ends it as it opens.
   */
  private closeAsking(keys: readonly string[], confirmed = false): void {
    const opening = keys.filter((key) => this.panes.get(key)?.terminal.id === null);
    if (opening.length > 0) this.remove(opening, true);
    const live = keys.filter((key) => !opening.includes(key) && this.panes.has(key));
    const terminalIds = live.map((key) => this.panes.get(key)?.terminal.id).filter((id): id is number => typeof id === 'number');
    if (terminalIds.length === 0) return;
    const args = terminalIds.length === 1 ? { id: terminalIds[0], confirmed } : { ids: terminalIds, confirmed };
    void invoke<Closing>('pane_close', args)
      .then((answer) => {
        if (answer.closed) {
          this.remove(live, false);
          return;
        }
        const question = answer.ask;
        if (question === null || question === undefined) return;
        this.cancelGesture();
        void this.asker.ask(question).then((end) => {
          if (end) this.closeAsking(live, true);
        });
      })
      // The shell no longer has them: there is nothing left to end, only the panes to take away.
      .catch(() => this.remove(live, false));
  }

  /** Close all: every terminal the tab on screen owns — on All, every terminal. */
  closeTab(): void {
    this.cancelGesture();
    const keys = this.shownTab === ALL_TAB ? [...this.panes.keys()] : this.book.members(this.shownTab);
    if (keys.length > 0) this.closeAsking(keys);
  }

  /**
   * *Show this pane* (N-WP27): the canvas jumped to a card whose session runs in this
   * terminal. Its own tab comes forward — where it is drawn at its own size — a zoom on
   * another pane is undone, the pane is marked for a moment and the keyboard goes into it.
   */
  private reveal(terminalId: number): void {
    const key = this.keyOf(terminalId);
    if (key === undefined) return;
    const pane = this.panes.get(key);
    if (pane === undefined) return;
    const owner = this.book.owner(key) ?? ALL_TAB;
    if (owner !== this.shownTab) this.show(owner);
    const zoomed = this.model.zoomed;
    if (zoomed !== null && zoomed !== key) this.unzoom();
    this.revealed += 1;
    this.activate(key);
    pane.root.classList.remove('pane--revealed');
    // A reflow between the two, so a second jump to the same pane marks it again — and
    // the first jump's timer must not take the second one's mark off early.
    void pane.root.offsetWidth;
    pane.root.classList.add('pane--revealed');
    window.clearTimeout(this.revealTimers.get(key));
    this.revealTimers.set(
      key,
      window.setTimeout(() => {
        this.revealTimers.delete(key);
        pane.root.classList.remove('pane--revealed');
      }, REVEAL_MS),
    );
    pane.terminal.focus();
  }

  /** Show another tab's grid. Nothing is resized: every grid is already at its size. */
  show(key: string): void {
    if (this.book.tab(key) === undefined) return;
    this.cancelGesture();
    this.shownTab = key;
    this.render(false);
    this.renderers();
    this.paintTabs();
    // N-WP28: the first time a tab is shown, it comes back as it was arranged.
    this.maybeRestore();
  }

  /** The grid's own view control: the shell answers with what it is now. */
  private chooseView(view: PaneContext['view']): void {
    void invoke<PaneContext>('pane_set_view', { view })
      .then((context) => this.setContext(context))
      .catch(() => this.paintViews());
  }

  private paintTabs(): void {
    const made: HTMLElement[] = [];
    for (const tab of this.book.tabs()) {
      const button = document.createElement('button');
      button.type = 'button';
      button.className = 'bar__tab';
      button.dataset['tab'] = tab.id;
      const count = tab.key === ALL_TAB ? this.panes.size : this.book.members(tab.key).length;
      button.textContent = count > 0 ? `${tab.name} ${count}` : tab.name;
      const current = tab.key === this.shownTab;
      button.classList.toggle('is-current', current);
      button.classList.toggle('bar__tab--fell-back', tab.fellBack);
      button.setAttribute('aria-pressed', current ? 'true' : 'false');
      button.title = tab.fellBack
        ? `${tab.name}: its folder was not found, so new terminals open in the home folder`
        : tab.kind === 'project'
          ? `${tab.name}: new terminals open in its folder`
          : `${tab.name}: new terminals open in the home folder`;
      button.addEventListener('click', () => this.show(tab.key));
      made.push(button);
    }
    this.elements.tabs.replaceChildren(...made);
  }

  private paintViews(): void {
    const view = this.context?.view;
    for (const button of this.elements.views.querySelectorAll<HTMLButtonElement>('button[data-view]')) {
      const current = button.dataset['view'] === view;
      button.classList.toggle('is-current', current);
      button.setAttribute('aria-pressed', current ? 'true' : 'false');
    }
  }

  /** Wire the view control's three buttons. */
  wireViews(): void {
    for (const button of this.elements.views.querySelectorAll<HTMLButtonElement>('button[data-view]')) {
      const view = button.dataset['view'];
      if (view !== 'canvas' && view !== 'split' && view !== 'grid') continue;
      button.addEventListener('click', () => this.chooseView(view));
    }
  }

  /* ---- actions ------------------------------------------------------ */

  /**
   * A new terminal in the tab on screen, which the shell opens in that tab's folder. While
   * the tab is automatic, every pane of it re-tiles; All's grid takes it in too.
   */
  add(): string {
    this.cancelGesture();
    this.made += 1;
    const key = `p${this.made}`;
    const owner = this.book.open(key, this.shownTab);
    const tabId = this.book.tab(owner)?.id ?? ALL_TAB;
    const { opened, resizes: own } = this.gridOf(owner).add(key);
    const resizes = [...own];
    if (owner !== ALL_TAB) resizes.push(...this.everything.add(key, { foreign: true }).resizes);
    const terminal = this.mount(key, tabId, opened);
    this.paintTabs();
    this.apply(resizes);
    void terminal.open().then(() => {
      this.describe(key);
      // N-WP28: a new terminal is a change to the arrangement.
      this.scheduleProposal();
    });
    terminal.focus();
    return key;
  }

  /** A pane on the page and its terminal, not opened yet. `slot`: a restored one (N-WP28). */
  private mount(key: string, tabId: string, size: PtySize, slot?: number): PaneTerminal {
    const pane = this.build(key);
    const terminal = new PaneTerminal(
      key,
      tabId,
      size,
      pane.host,
      {
        onOpened: (error) => {
          if (error !== undefined) pane.meta.textContent = `could not open: ${error}`;
          this.describe(key);
        },
        onExit: () => this.describe(key),
        onContextLoss: () => this.renderers(),
        onFocus: () => this.activate(key),
      },
      slot,
    );
    // The grid's shortcuts reach it from inside a terminal too, and the terminal never
    // sees them; every other key is the program's.
    terminal.term.attachCustomKeyEventHandler((event) => !this.shortcut(event));
    this.panes.set(key, { ...pane, terminal, drawn: null });
    this.describe(key);
    return terminal;
  }

  /**
   * Close a terminal: its shell and everything under it end; its space goes to the others.
   * N-WP28: when an agent runs in it, the shell says so and the person is asked first.
   */
  close(key: string | null = this.active): void {
    if (key === null || !this.panes.has(key)) return;
    this.cancelGesture();
    this.closeAsking([key]);
  }

  /**
   * Take panes off the page. `tell`: their terminals still have to be closed in the shell —
   * a terminal still opening; otherwise the shell has closed them already.
   */
  private remove(keys: readonly string[], tell: boolean): void {
    const resizes: Resize[] = [];
    let removed = false;
    for (const key of keys) {
      const pane = this.panes.get(key);
      if (pane === undefined) continue;
      removed = true;
      window.clearTimeout(this.revealTimers.get(key));
      this.revealTimers.delete(key);
      pane.terminal.close({ tell });
      pane.root.remove();
      this.panes.delete(key);
      if (this.active === key) this.active = null;
      const owner = this.book.owner(key);
      if (owner !== undefined && owner !== ALL_TAB) resizes.push(...(this.models.get(owner)?.close(key).resizes ?? []));
      resizes.push(...this.everything.close(key).resizes);
      this.book.close(key);
    }
    if (!removed) return;
    this.paintTabs();
    this.apply(resizes);
    const next = this.model.ids[0];
    if (next !== undefined) this.panes.get(next)?.terminal.focus();
    this.scheduleProposal();
  }

  /** *Even out*: the tab lays itself out again. */
  evenOut(): void {
    this.apply(this.model.evenOut().resizes);
    this.scheduleProposal();
  }

  /** Zoom a terminal over the whole grid, or restore it. */
  toggleZoom(key: string | null = this.active ?? this.model.zoomed): void {
    if (key === null) return;
    this.apply(this.model.zoom(key).resizes);
  }

  unzoom(): void {
    this.apply(this.model.unzoom().resizes);
  }

  get zoomed(): string | null {
    return this.model.zoomed;
  }

  /** A new cell size: the page moved to a screen with another pixel ratio. Every grid. */
  remeasure(metrics: Metrics): void {
    const resizes: Resize[] = [];
    for (const model of this.models.values()) resizes.push(...model.remeasure(metrics).resizes);
    this.apply(resizes);
  }

  /* ---- drawing ------------------------------------------------------ */

  /** Tell the terminals whose size changed, then draw everything at its committed size. */
  private apply(resizes: readonly Resize[]): void {
    for (const resize of resizes) this.panes.get(resize.id)?.terminal.resize(resize);
    this.render(false);
    this.renderers();
  }

  /**
   * Put every pane where the model says. `preview`: a gesture is still going on, so each
   * terminal keeps the box it was last given and is shrunk to fit its pane — nothing
   * reflows and nothing is told.
   */
  private render(preview: boolean): void {
    const model = this.model;
    const placed = model.placed();
    for (const [key, pane] of this.panes) {
      const at = placed.get(key);
      if (at === undefined) {
        pane.root.hidden = true;
        continue;
      }
      pane.root.hidden = false;
      const { rect, fit } = at;
      place(pane.root, rect);
      pane.body.style.width = `${fit.body.w}px`;
      pane.body.style.height = `${fit.body.h}px`;
      let box;
      let scale;
      const foreign = model.isForeign(key);
      if (foreign) {
        // Another tab's terminal (N-WP26): its own size, shrunk to the slot, never reflowed.
        box = ptyBox({ cols: pane.terminal.term.cols, rows: pane.terminal.term.rows }, model.metrics);
        scale = foreignScale(box, fit.body);
      } else {
        if (!preview || pane.drawn === null) pane.drawn = fit;
        box = pane.drawn.box;
        scale = preview ? previewScale(pane.drawn, fit.body) : pane.drawn.scale;
      }
      pane.host.style.width = `${box.w}px`;
      pane.host.style.height = `${box.h}px`;
      pane.host.style.transform = scale === 1 ? '' : `scale(${scale})`;
      pane.root.classList.toggle('pane--scaled', scale < 1);
      pane.root.classList.toggle('pane--foreign', foreign);
    }
    this.renderGrips();
    this.elements.empty.hidden = model.ids.length > 0;
    this.describeGrid();
  }

  private renderGrips(): void {
    this.shown = this.gesture?.kind === 'title' ? [] : this.model.grips(REACH);
    const made: HTMLElement[] = [];
    this.shown.forEach((grip, index) => {
      const element = document.createElement('div');
      element.className =
        grip.kind === 'corner'
          ? 'grip grip--corner'
          : grip.edge === 'right' || grip.edge === 'left'
            ? 'grip grip--x'
            : 'grip grip--y';
      element.dataset['grip'] = String(index);
      place(element, grip.hit);
      made.push(element);
    });
    this.grips.replaceChildren(...made);
  }

  /** WebGL for the fourteen largest visible terminals, the DOM for the rest. */
  private renderers(): void {
    const chosen = this.model.webgl((key) => this.panes.get(key)?.terminal.webglLost !== true, WEBGL_BUDGET);
    // Contexts are given back before new ones are asked for, so the page never holds more
    // than the budget at once.
    for (const [key, pane] of this.panes) if (!chosen.has(key)) pane.terminal.useWebgl(false);
    for (const [key, pane] of this.panes) if (chosen.has(key)) pane.terminal.useWebgl(true);
  }

  private build(key: string): Omit<Pane, 'terminal' | 'drawn'> {
    const root = document.createElement('section');
    root.className = 'pane';
    root.dataset['key'] = key;
    const title = document.createElement('header');
    title.className = 'pane__title';
    title.title = 'Drag onto another terminal to swap · double-click to zoom';
    const name = document.createElement('span');
    name.className = 'pane__name';
    name.textContent = this.book.label(key);
    // N-WP27: the linked session — a bead in its state's colour, its agent, its card's name.
    const session = document.createElement('span');
    session.className = 'pane__session';
    session.hidden = true;
    const meta = document.createElement('span');
    meta.className = 'pane__meta';
    const close = document.createElement('button');
    close.className = 'pane__close';
    close.type = 'button';
    close.textContent = '×';
    close.title = 'Close this terminal (Ctrl+Shift+W)';
    close.setAttribute('aria-label', 'Close this terminal');
    close.addEventListener('click', (event) => {
      event.stopPropagation();
      this.close(key);
    });
    title.append(name, session, meta, close);
    const body = document.createElement('div');
    body.className = 'pane__body';
    const host = document.createElement('div');
    host.className = 'pane__host';
    body.append(host);
    root.append(title, body);
    this.elements.grid.insertBefore(root, this.grips);
    return { root, title, session, meta, body, host };
  }

  /**
   * N-WP27: the linked session's part of the title bar, and the ring round a pane whose
   * session waits for the person. From the shell's links alone; no terminal byte is read.
   */
  private paintSession(pane: Pane): void {
    const id = pane.terminal.id;
    const badge = badgeFor(id === null ? undefined : this.links.get(id));
    pane.root.classList.toggle('pane--linked', badge !== null);
    pane.root.classList.toggle('pane--waiting', badge?.state === 'waiting');
    pane.session.hidden = badge === null;
    if (badge === null) {
      pane.session.replaceChildren();
      delete pane.root.dataset['state'];
      return;
    }
    pane.root.dataset['state'] = badge.state;
    const bead = document.createElement('span');
    bead.className = 'pane__bead';
    bead.setAttribute('aria-hidden', 'true');
    const mark = document.createElement('span');
    mark.className = 'pane__provider';
    mark.textContent = badge.mark;
    const agent = document.createElement('span');
    agent.className = 'pane__agent';
    agent.textContent = badge.name;
    const parts: HTMLElement[] = [bead, mark, agent];
    if (badge.state === 'waiting') {
      // Colour alone is not a state: the word goes beside the ring.
      const asks = document.createElement('span');
      asks.className = 'pane__asks';
      asks.textContent = 'waiting';
      parts.push(asks);
    }
    if (badge.more > 0) {
      const more = document.createElement('span');
      more.className = 'pane__more';
      more.textContent = `+${badge.more}`;
      parts.push(more);
    }
    pane.session.replaceChildren(...parts);
    pane.session.title = badge.title;
  }

  private describe(key: string): void {
    const pane = this.panes.get(key);
    if (pane === undefined) return;
    const { terminal } = pane;
    // The title names the terminal's tab — on All too, where that is what tells them apart
    // — and a tab the canvas removed keeps its last name (N-WP26).
    const name = pane.title.querySelector('.pane__name');
    if (name !== null) name.textContent = this.book.label(key);
    const id = terminal.id === null ? '…' : `#${terminal.id}`;
    const home = terminal.fellBack ? ' · home: the tab’s folder was not found' : '';
    const exit =
      terminal.exit === undefined ? '' : ` · exited ${terminal.exit === null ? '(unknown)' : terminal.exit}`;
    if (!pane.meta.textContent?.startsWith('could not open')) pane.meta.textContent = `${id}${home}${exit}`;
    pane.root.classList.toggle('pane--exited', terminal.exit !== undefined);
    pane.root.classList.toggle('pane--fell-back', terminal.fellBack);
    this.paintSession(pane);
  }

  private describeGrid(): void {
    const count = this.model.ids.length;
    const tab = this.book.tab(this.shownTab);
    const mode = this.model.tab.manual ? 'manual' : 'automatic';
    const zoom = this.model.zoomed === null ? '' : ' · zoomed (Esc restores)';
    const where = tab?.fellBack === true ? ' · folder not found: new terminals open at home' : '';
    const agent = this.context?.agent;
    const starts = agent === undefined || agent === 'none' ? '' : ` · new terminals start ${agent}`;
    this.elements.status.textContent = `${count} terminal${count === 1 ? '' : 's'} · ${mode}${zoom}${where}${starts}`;
  }

  private activate(key: string): void {
    if (this.active !== null) this.panes.get(this.active)?.root.classList.remove('pane--active');
    this.active = key;
    this.panes.get(key)?.root.classList.add('pane--active');
  }

  /* ---- the box ------------------------------------------------------ */

  private measureBox(): Rect {
    const { grid } = this.elements;
    return { x: 0, y: 0, w: Math.floor(grid.clientWidth), h: Math.floor(grid.clientHeight) };
  }

  /**
   * The window, or the split beside the canvas, changed size: redraw now, tell once it
   * settles. Every tab's grid follows the box, shown or not, so that showing a tab later
   * resizes nothing (N-WP26).
   */
  private boxChanged(): void {
    const next = this.measureBox();
    const was = this.model.box;
    if (next.w === was.w && next.h === was.h) return;
    this.cancelGesture();
    for (const model of this.models.values()) model.resizeBox(next);
    this.render(true);
    clearTimeout(this.settle);
    this.settle = window.setTimeout(() => {
      const resizes: Resize[] = [];
      for (const model of this.models.values()) resizes.push(...model.commit().resizes);
      this.apply(resizes);
    }, SETTLE_MS);
  }

  /* ---- gestures ----------------------------------------------------- */

  private listen(): void {
    const { grid } = this.elements;
    new ResizeObserver(() => this.boxChanged()).observe(grid);

    this.grips.addEventListener('pointerdown', (event) => {
      if (event.button !== 0 || this.gesture !== null) return;
      const target = event.target;
      if (!(target instanceof HTMLElement)) return;
      const grip = this.shown[Number(target.dataset['grip'])];
      if (grip === undefined) return;
      event.preventDefault();
      this.model.beginDrag(grip);
      if (!this.model.dragging) return;
      this.gesture = { kind: 'resize', pointer: event.pointerId, x: event.clientX, y: event.clientY, grip };
      grid.setPointerCapture(event.pointerId);
      document.body.dataset['dragging'] = target.classList.contains('grip--corner')
        ? 'corner'
        : target.classList.contains('grip--x')
          ? 'x'
          : 'y';
    });

    grid.addEventListener('pointerdown', (event) => {
      if (event.button !== 0 || this.gesture !== null || this.model.zoomed !== null) return;
      const target = event.target;
      if (!(target instanceof HTMLElement) || target.closest('.pane__close') !== null) return;
      const title = target.closest('.pane__title');
      const key = title?.parentElement?.dataset['key'];
      if (key === undefined) return;
      // A press on a title bar takes no focus from the terminal, and selects no text. The
      // pointer is captured only once the press becomes a drag: captured from the start,
      // the click pair would be retargeted to the grid and the double-click that zooms
      // would never reach the title bar.
      event.preventDefault();
      this.gesture = { kind: 'title', pointer: event.pointerId, x: event.clientX, y: event.clientY, key, moving: false, target: undefined };
    });

    // On the document rather than the grid: a captured pointer's events still bubble here,
    // and a title press let go outside the grid before it became a drag is still seen.
    document.addEventListener('pointermove', (event) => {
      const gesture = this.gesture;
      if (gesture === null || event.pointerId !== gesture.pointer) return;
      if (gesture.kind === 'resize') {
        this.model.dragTo(event.clientX - gesture.x, event.clientY - gesture.y);
        this.render(true);
        return;
      }
      if (!gesture.moving) {
        if (Math.hypot(event.clientX - gesture.x, event.clientY - gesture.y) < DRAG_START) return;
        gesture.moving = true;
        grid.setPointerCapture(event.pointerId);
        document.body.dataset['dragging'] = 'swap';
        this.ghost.textContent = this.panes.get(gesture.key)?.title.querySelector('.pane__name')?.textContent ?? '';
        this.ghost.hidden = false;
        this.panes.get(gesture.key)?.root.classList.add('pane--lifted');
        this.renderGrips();
      }
      const local = this.local(event);
      const over = paneAt(this.model.tiled(), local.x, local.y);
      const target = over === gesture.key ? undefined : over;
      if (target !== gesture.target) {
        if (gesture.target !== undefined) this.panes.get(gesture.target)?.root.classList.remove('pane--drop');
        if (target !== undefined) this.panes.get(target)?.root.classList.add('pane--drop');
        gesture.target = target;
      }
      this.ghost.style.transform = `translate(${local.x + 12}px, ${local.y + 12}px)`;
    });

    const finish = (event: PointerEvent, cancelled: boolean): void => {
      const gesture = this.gesture;
      if (gesture === null || event.pointerId !== gesture.pointer) return;
      this.gesture = null;
      delete document.body.dataset['dragging'];
      if (grid.hasPointerCapture(event.pointerId)) grid.releasePointerCapture(event.pointerId);
      if (gesture.kind === 'resize') {
        if (cancelled) {
          this.model.cancelDrag();
          this.render(false);
        } else {
          this.apply(this.model.endDrag().resizes);
          // N-WP28: the drag ended; never before.
          this.scheduleProposal();
        }
        return;
      }
      this.endLift(gesture);
      if (!cancelled && gesture.moving && gesture.target !== undefined) {
        this.apply(this.model.swap(gesture.key, gesture.target).resizes);
        this.scheduleProposal();
      } else {
        this.renderGrips();
      }
    };
    document.addEventListener('pointerup', (event) => finish(event, false));
    document.addEventListener('pointercancel', (event) => finish(event, true));
    grid.addEventListener('lostpointercapture', (event) => finish(event, true));

    grid.addEventListener('dblclick', (event) => {
      const target = event.target;
      if (!(target instanceof HTMLElement) || target.closest('.pane__close') !== null) return;
      const key = target.closest('.pane__title')?.parentElement?.dataset['key'];
      if (key === undefined) return;
      event.preventDefault();
      this.toggleZoom(key);
      // The keyboard leaves the terminal, so Escape restores; a click in the terminal
      // gives it back, and from there Escape is the program's again.
      if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
    });
  }

  /**
   * The grid's keyboard shortcuts, wherever the keyboard is: Ctrl+Shift+T a new terminal,
   * Ctrl+Shift+W close the active one, Ctrl+Shift+E even out, Ctrl+Shift+Z zoom or
   * restore the active one. Escape cancels a drag in progress. Returns whether it was one.
   */
  shortcut(event: KeyboardEvent): boolean {
    // N-WP28: a question on screen has the keyboard until it is answered.
    if (event.type !== 'keydown' || this.asker.open) return false;
    if (event.key === 'Escape' && this.gesture !== null) {
      this.cancelGesture();
      event.preventDefault();
      return true;
    }
    if (!event.ctrlKey || !event.shiftKey || event.altKey || event.metaKey) return false;
    switch (event.code) {
      case 'KeyT':
        this.add();
        break;
      case 'KeyW':
        this.close();
        break;
      case 'KeyE':
        this.evenOut();
        break;
      case 'KeyZ':
        this.toggleZoom();
        break;
      default:
        return false;
    }
    event.preventDefault();
    return true;
  }

  private endLift(gesture: Extract<Gesture, { kind: 'title' }>): void {
    this.ghost.hidden = true;
    this.panes.get(gesture.key)?.root.classList.remove('pane--lifted');
    if (gesture.target !== undefined) this.panes.get(gesture.target)?.root.classList.remove('pane--drop');
  }

  /** Abandon a gesture in progress: Escape, or something that changes the grid under it. */
  cancelGesture(): boolean {
    const gesture = this.gesture;
    if (gesture === null) return false;
    this.gesture = null;
    delete document.body.dataset['dragging'];
    if (this.elements.grid.hasPointerCapture(gesture.pointer)) this.elements.grid.releasePointerCapture(gesture.pointer);
    if (gesture.kind === 'resize') {
      this.model.cancelDrag();
      this.render(false);
    } else {
      this.endLift(gesture);
      this.renderGrips();
    }
    return true;
  }

  private local(event: PointerEvent): { x: number; y: number } {
    const rect = this.elements.grid.getBoundingClientRect();
    return { x: event.clientX - rect.left, y: event.clientY - rect.top };
  }

  /* ---- what the acceptance script reads ----------------------------- */

  /** A picture of the grid: geometry, sizes and counters. Nothing a terminal printed. */
  snapshot(): unknown {
    const placed = this.model.placed();
    const tiled = this.model.tiled();
    const gridRect = this.elements.grid.getBoundingClientRect();
    return {
      box: this.model.box,
      gridOnPage: { x: gridRect.left, y: gridRect.top, w: gridRect.width, h: gridRect.height },
      metrics: this.model.metrics,
      floor: this.model.floor,
      min: this.model.min,
      manual: this.model.tab.manual,
      zoomed: this.model.zoomed,
      dragging: this.model.dragging,
      tree: toStored(this.model.tab).tree,
      order: this.model.ids,
      active: this.active,
      grips: this.shown,
      calls: calls().total,
      webgl: webglContexts(),
      // N-WP26: which tab is on screen, the tabs, the view, and every terminal's tab.
      shownTab: this.book.tab(this.shownTab)?.id ?? null,
      canvasActive: this.canvasActive,
      view: this.context?.view ?? null,
      agent: this.context?.agent ?? null,
      // N-WP27: the links as the page holds them, and the jumps it acted on.
      links: [...this.links.values()],
      revealSerial: this.revealSerial,
      revealed: this.revealed,
      // N-WP28: what was brought back, what was proposed, and the question on screen.
      shown: this.context?.shown ?? null,
      restoreAsked: [...this.asked],
      restoredTerminals: this.restoredCount,
      proposals: this.proposals,
      asking: this.asker.shown,
      tabs: this.book.tabs().map((tab) => ({ ...tab, members: tab.key === ALL_TAB ? [...this.panes.keys()] : this.book.members(tab.key) })),
      terminals: [...this.panes].map(([key, pane]) => {
        const owner = this.book.owner(key);
        const grid = owner === undefined ? undefined : this.models.get(owner);
        return {
          key,
          id: pane.terminal.id,
          tab: owner === undefined ? null : (this.book.tab(owner)?.id ?? null),
          label: this.book.label(key),
          orphaned: this.book.orphaned(key),
          fellBack: pane.terminal.fellBack,
          told: grid?.told(key) ?? null,
          cols: pane.terminal.term.cols,
          rows: pane.terminal.term.rows,
          hidden: pane.root.hidden,
          // N-WP27: what the title bar shows of a linked session, as drawn.
          session: pane.session.hidden ? null : pane.session.textContent,
          state: pane.root.dataset['state'] ?? null,
          waitingRing: pane.root.classList.contains('pane--waiting'),
          marked: pane.root.classList.contains('pane--revealed'),
          active: pane.root.classList.contains('pane--active'),
          focused: pane.host.contains(document.activeElement),
        };
      }),
      panes: this.model.ids.map((key) => {
        const pane = this.panes.get(key);
        const shown = placed.get(key);
        const terminal = pane?.terminal;
        const onPage = pane?.root.hidden === false ? pane.root.getBoundingClientRect() : null;
        const drawnBox = pane?.host.getBoundingClientRect();
        const foreign = this.model.isForeign(key);
        return {
          key,
          id: terminal?.id ?? null,
          tab: terminal?.tab ?? null,
          label: this.book.label(key),
          foreign,
          fellBack: terminal?.fellBack ?? null,
          title: pane?.title.textContent ?? null,
          visible: shown !== undefined,
          rect: shown?.rect ?? tiled.get(key) ?? null,
          onPage: onPage === null ? null : { x: onPage.left - gridRect.left, y: onPage.top - gridRect.top, w: onPage.width, h: onPage.height },
          drawn: drawnBox === undefined ? null : { x: drawnBox.left - gridRect.left, y: drawnBox.top - gridRect.top, w: drawnBox.width, h: drawnBox.height },
          scale: foreign ? null : (pane?.drawn?.scale ?? null),
          drawnScale: pane === undefined ? null : drawnScale(pane.host),
          fit: shown?.fit ?? null,
          told: this.model.told(key) ?? null,
          cols: terminal?.term.cols ?? null,
          rows: terminal?.term.rows ?? null,
          renderer: terminal?.renderer ?? null,
          webglLost: terminal?.webglLost ?? null,
          canvases: pane?.host.querySelectorAll('canvas').length ?? 0,
          domRows: pane?.host.querySelector('.xterm-rows') !== null,
          exit: terminal?.exit,
          stats: terminal?.counts() ?? null,
        };
      }),
    };
  }

  /** The last lines a terminal shows, for the acceptance script's shell questions. */
  text(key: string, count = 20): string[] {
    return this.panes.get(key)?.terminal.lines(count) ?? [];
  }

  /** One terminal's counters, cheaply: what arrived, what xterm has parsed, and when. */
  stats(key: string): unknown {
    return this.panes.get(key)?.terminal.counts() ?? null;
  }

  /** The key of the terminal the shell knows by `id`. */
  keyOf(id: number): string | undefined {
    for (const [key, pane] of this.panes) if (pane.terminal.id === id) return key;
    return undefined;
  }
}

/** The scale a terminal's box is drawn at, read back off its `transform`. */
function drawnScale(host: HTMLElement): number {
  const found = /scale\(([\d.e-]+)\)/u.exec(host.style.transform);
  return found === null ? 1 : Number(found[1]);
}

function place(element: HTMLElement, rect: Rect): void {
  element.style.left = `${rect.x}px`;
  element.style.top = `${rect.y}px`;
  element.style.width = `${rect.w}px`;
  element.style.height = `${rect.h}px`;
}
