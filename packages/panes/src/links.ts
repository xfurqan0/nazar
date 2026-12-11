/**
 * What a pane linked to a session shows (N-WP27), with no DOM in sight.
 *
 * The shell links a session's card to the terminal pane it runs in — the process tree for
 * Claude Code, folder and start time for Codex (`crates/nazar-shell/src/link.rs`) — and
 * tells this page, per terminal, the session to show: **the one waiting for the person
 * first, else the most recently started**, already chosen, and how many are linked. Never
 * a session id, a pid or a folder; never a byte the terminal printed.
 *
 * This file turns that into what the title bar draws: the card's name, which agent it is,
 * a state the bead is coloured by, and a count. The page also learns when the canvas asked
 * for a pane to be shown (*show this pane*): a serial that only goes up, so a request is
 * acted on once.
 *
 * Pure, like the tree: no DOM, no Node, no clock.
 */

/** One linked pane, as the shell describes it (`PaneLinkOut` in `apps/desktop/src/links.rs`). */
export interface PaneLink {
  readonly terminal: number;
  readonly name: string;
  readonly provider: string;
  readonly state: string;
  readonly count: number;
}

/** The pane the canvas last asked to be shown (`Reveal` in `apps/desktop/src/links.rs`). */
export interface Reveal {
  readonly terminal: number;
  readonly serial: number;
}

/** The five states a card's ring can be in (`packages/ui/src/activity.ts`). */
export type BadgeState = 'waiting' | 'working' | 'idle' | 'done' | 'unknown';

const STATES: readonly BadgeState[] = ['waiting', 'working', 'idle', 'done', 'unknown'];

/** What a linked pane's title bar draws. */
export interface PaneBadge {
  /** The card's name. */
  readonly name: string;
  /** The agent, as a word: `Claude` or `Codex`. */
  readonly mark: string;
  /** What the bead is coloured by; a waiting one also rings the pane. */
  readonly state: BadgeState;
  /** How many more sessions are linked to the pane than the one shown. */
  readonly more: number;
  /** The tooltip, in words, because a colour alone is not a state. */
  readonly title: string;
}

const MARKS: Readonly<Record<string, string>> = { claude: 'Claude', codex: 'Codex' };

/** The words a state is said in on the pane, beside its colour. */
const SAID: Readonly<Record<BadgeState, string>> = {
  waiting: 'waiting for you',
  working: 'working',
  idle: 'idle',
  done: 'finished',
  unknown: 'state unknown',
};

/** The title bar's session part, or `null` for a pane nothing is linked to. */
export function badgeFor(link: PaneLink | undefined): PaneBadge | null {
  if (link === undefined) return null;
  const state = (STATES as readonly string[]).includes(link.state) ? (link.state as BadgeState) : 'unknown';
  const mark = MARKS[link.provider] ?? link.provider;
  const count = Number.isSafeInteger(link.count) && link.count > 0 ? link.count : 1;
  const more = count - 1;
  const others = more === 0 ? '' : ` · ${count} sessions run in this terminal; the one shown ${state === 'waiting' ? 'waits for you' : 'started last'}`;
  return {
    name: link.name.length > 0 ? link.name : mark,
    mark,
    state,
    more,
    title: `${link.name} · ${mark} · ${SAID[state]}${others}`,
  };
}

/** The links by terminal id; a terminal listed twice keeps its first entry. */
export function linksByTerminal(links: readonly PaneLink[] | undefined): Map<number, PaneLink> {
  const found = new Map<number, PaneLink>();
  for (const link of links ?? []) if (!found.has(link.terminal)) found.set(link.terminal, link);
  return found;
}

/** A *show this pane* not acted on yet, or `null`: its serial is past the last one handled. */
export function freshReveal(reveal: Reveal | null | undefined, handled: number): Reveal | null {
  if (reveal === null || reveal === undefined) return null;
  return Number.isSafeInteger(reveal.serial) && reveal.serial > handled ? reveal : null;
}
