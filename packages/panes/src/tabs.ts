/**
 * Which tab each terminal belongs to (N-WP26), with no DOM in sight.
 *
 * `docs/PANES.md`, answer 4: **a terminal belongs to the tab it was opened in.** A project
 * tab shows its own terminals; the All tab shows every terminal, each titled with its tab;
 * a terminal reflows only in its own tab and is drawn scaled anywhere else. The canvas owns
 * the tabs — the shell passes them on as ids, names and kinds, never as folders — and this
 * file is the grid page's record of them:
 *
 * - **a tab of the grid** ({@link GridTab}) is one canvas tab *as long as it lives*. The
 *   canvas reuses an id once its tab is gone (`t3` removed, then a new `t3`), and a new tab
 *   must not inherit the old one's terminals, so the grid keys a tab by its id **and** the
 *   moment it appeared;
 * - **a tab removed in the canvas does not end its terminals.** They stay alive, move to
 *   All — which owns them from then on, so they reflow there — and keep the removed tab's
 *   last name in their titles ({@link TabBook.reconcile}).
 *
 * Pure, like the tree: no DOM, no Node, no clock.
 */

/** The canvas's All tab (`packages/ui/src/workspace.ts`, `ALL_TAB`). */
export const ALL_TAB = 'all';

/** What a canvas tab is: All, one filed by hand, or one that owns a folder. */
export type TabKind = 'all' | 'manual' | 'project';

/** A canvas tab as the shell describes it to the grid page. */
export interface ShellTab {
  readonly id: string;
  readonly name: string;
  readonly kind: TabKind;
  /** A project tab whose folder could not be found: its terminals open at home. */
  readonly fellBack: boolean;
}

/** One tab of the grid. `key` is unique for the life of the page; `id` is the canvas's. */
export interface GridTab {
  readonly key: string;
  readonly id: string;
  readonly name: string;
  readonly kind: TabKind;
  readonly fellBack: boolean;
}

/** A terminal that moved to All because its tab went, and the tab it left. */
export interface Adopted {
  readonly terminal: string;
  readonly from: string;
}

export class TabBook {
  /** Live tabs by key, in the canvas's order (All first). */
  private live = new Map<string, GridTab>();
  /** A live canvas id to its key. */
  private byId = new Map<string, string>();
  /** Each terminal's tab, by key. */
  private readonly owners = new Map<string, string>();
  /** The name a terminal's tab had when it went, for the title it keeps on All. */
  private readonly former = new Map<string, string>();
  private made = 0;

  constructor() {
    const all: GridTab = { key: ALL_TAB, id: ALL_TAB, name: 'All', kind: 'all', fellBack: false };
    this.live.set(ALL_TAB, all);
    this.byId.set(ALL_TAB, ALL_TAB);
  }

  /** The live tabs, All first, then in the canvas's order. */
  tabs(): GridTab[] {
    return [...this.live.values()];
  }

  /** A live tab, by key. */
  tab(key: string): GridTab | undefined {
    return this.live.get(key);
  }

  /** The key of the live tab the canvas calls `id`. */
  keyOf(id: string): string | undefined {
    return this.byId.get(id);
  }

  /**
   * The canvas's tabs as they are now. A known id keeps its key and takes the new name;
   * an id not seen before — or seen before and gone since — becomes a new tab; a tab that
   * is no longer listed goes, and its terminals move to All, keeping its name.
   */
  reconcile(list: readonly ShellTab[]): { readonly adopted: readonly Adopted[]; readonly gone: readonly string[] } {
    const next = new Map<string, GridTab>();
    const byId = new Map<string, string>();
    const allName = list.find((one) => one.id === ALL_TAB)?.name;
    next.set(ALL_TAB, { key: ALL_TAB, id: ALL_TAB, name: allName ?? this.live.get(ALL_TAB)?.name ?? 'All', kind: 'all', fellBack: false });
    byId.set(ALL_TAB, ALL_TAB);
    for (const one of list) {
      if (one.id === ALL_TAB || one.id.length === 0 || byId.has(one.id)) continue;
      const known = this.byId.get(one.id);
      const key = known ?? `${one.id}~${(this.made += 1)}`;
      const kind: TabKind = one.kind === 'project' ? 'project' : 'manual';
      next.set(key, { key, id: one.id, name: one.name, kind, fellBack: kind === 'project' && one.fellBack });
      byId.set(one.id, key);
    }

    const gone = [...this.live.keys()].filter((key) => !next.has(key));
    const adopted: Adopted[] = [];
    for (const key of gone) {
      const name = this.live.get(key)?.name ?? key;
      for (const [terminal, owner] of this.owners) {
        if (owner !== key) continue;
        this.owners.set(terminal, ALL_TAB);
        if (!this.former.has(terminal)) this.former.set(terminal, name);
        adopted.push({ terminal, from: key });
      }
    }
    this.live = next;
    this.byId = byId;
    return { adopted, gone };
  }

  /** A terminal opened in tab `key`. A tab that is not live is All. */
  open(terminal: string, key: string): string {
    const owner = this.live.has(key) ? key : ALL_TAB;
    this.owners.set(terminal, owner);
    this.former.delete(terminal);
    return owner;
  }

  /** A terminal closed. */
  close(terminal: string): void {
    this.owners.delete(terminal);
    this.former.delete(terminal);
  }

  /** The tab a terminal belongs to, by key. */
  owner(terminal: string): string | undefined {
    return this.owners.get(terminal);
  }

  /** The terminals tab `key` owns, in the order they were opened. */
  members(key: string): string[] {
    return [...this.owners].filter(([, owner]) => owner === key).map(([terminal]) => terminal);
  }

  /** What a terminal's title names: its tab, or the tab it had before that tab went. */
  label(terminal: string): string {
    const former = this.former.get(terminal);
    if (former !== undefined) return former;
    const owner = this.owners.get(terminal);
    return (owner === undefined ? undefined : this.live.get(owner)?.name) ?? '';
  }

  /** Whether a terminal's tab went and All took it in. */
  orphaned(terminal: string): boolean {
    return this.former.has(terminal);
  }
}
