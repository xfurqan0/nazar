/**
 * N-WP27: what the desktop shell is told about the sessions this canvas draws.
 *
 * The desktop shell's terminals module (`docs/PANES.md`) links a session's card to the
 * terminal pane the session runs in: a `claude` typed into a pane is found by its process
 * tree, a Codex by its folder and its start time. The shell knows the terminals and not the
 * sessions, so the canvas tells it — and this is everything it tells:
 *
 * - **only live, local sessions.** Nothing while a history tree is on screen, and never a
 *   session read off another machine (`host`), whose pid and folder mean nothing here;
 * - **only the two providers that can be linked**, Claude Code by its pid and Codex by
 *   its folder and start time;
 * - per session: its id, provider and pid, **the card's name** — the person's rename
 *   (`names.ts`) or the folder's basename, exactly what the card shows — the card's state
 *   word (`sessionActivity`, the same answer the ring draws), the start time, and for Codex
 *   the folder **as the wire carried it**: redacted, home collapsed to `~`, long paths cut.
 *
 * Nothing from a prompt, a reply or a task line, and nothing the canvas did not already
 * have. The shell keeps it in memory, never on disk (`apps/desktop/src/links.rs`).
 *
 * The list is a pure function of the live state, the names and the clock, so the page can
 * send it only when it changed: `activity.ts`'s thirty-second write window means a state
 * word can change with no new snapshot, which is why the page asks again once a second
 * and sends only a difference.
 */
import { sessionActivity } from './activity.js';
import type { Activity, SessionActivityLike } from './activity.js';
import { basename } from './format.js';

/** The most sessions sent at once; the shell keeps no more than this either. */
export const MAX_SHELL_SESSIONS = 256;

/** The fields of a session this reads. `SessionView` satisfies it. */
export interface PaneSessionLike extends SessionActivityLike {
  readonly id: string;
  readonly provider: string;
  readonly pid: number;
  readonly cwd?: string;
  readonly host?: string;
  readonly startedAt?: number;
}

/** One session as the shell is told it. Mirrors `SessionIn` in `apps/desktop/src/links.rs`. */
export interface ShellSession {
  readonly id: string;
  readonly provider: 'claude' | 'codex';
  /** Claude Code's process id; 0 for Codex, which has none. */
  readonly pid: number;
  /** The card's name: the person's rename, or the folder's basename. */
  readonly name: string;
  readonly state: Activity;
  /** Codex only: the redacted folder, as the wire carried it. */
  readonly cwd?: string;
  /** When the session started, in milliseconds since 1970. */
  readonly startedAt?: number;
}

/**
 * The sessions to tell the shell about. `frozen` is true while a history tree is on screen:
 * the canvas then tells it nothing new, and the caller passes the live state, never the
 * frozen one.
 */
export function shellSessions(
  sessions: readonly PaneSessionLike[],
  names: Readonly<Record<string, string>>,
  now: number,
  frozen = false,
): ShellSession[] {
  if (frozen) return [];
  const out: ShellSession[] = [];
  for (const session of sessions) {
    if (out.length >= MAX_SHELL_SESSIONS) break;
    if (session.host !== undefined) continue;
    const provider = session.provider;
    if (provider !== 'claude' && provider !== 'codex') continue;
    if (provider === 'claude' && !(Number.isSafeInteger(session.pid) && session.pid > 0)) continue;
    const startedAt =
      session.startedAt !== undefined && Number.isFinite(session.startedAt) ? session.startedAt : undefined;
    out.push({
      id: session.id,
      provider,
      pid: provider === 'claude' ? session.pid : 0,
      name: names[session.id] ?? basename(session.cwd),
      state: sessionActivity(session, now),
      ...(provider === 'codex' && session.cwd !== undefined ? { cwd: session.cwd } : {}),
      ...(startedAt === undefined ? {} : { startedAt }),
    });
  }
  return out;
}
