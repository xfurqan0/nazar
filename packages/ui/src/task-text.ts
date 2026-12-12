/**
 * N-WP15a: whether this browser shows the task line, and where that is kept.
 *
 * Nazar's rule has always been *metadata only* — how much and how long, never
 * what. This is the one place the rule is relaxed, and the shape of the relaxing
 * is the point:
 *
 * - **Off, always, until somebody switches it on.** A fresh install, a
 *   machine where storage was cleared, the one-time reset when the canvas moved
 *   to the application's own origin: all of them show no task text. The default
 *   is never inherited from anywhere.
 * - **The canvas's own.** It lives in `localStorage` on the canvas's own
 *   origin, like the layout, the tabs, the notes and the card names. It is not
 *   sent anywhere and not written to disk.
 * - **The canvas only gets to *ask*.** The engine adds task text only to an
 *   answer the canvas asked for it (`task` on `state_subscribe`, `state_next`
 *   and `history_open`), and only when the machine's switch — recording mode,
 *   `taskText` in `desktop.json` — has not built it without the text. A switch
 *   that is on here while recording mode is on simply shows nothing, which is
 *   the correct precedence: the machine's owner outranks the page.
 *
 * The storage shape is the one every other preference in this package uses — a
 * versioned object rather than a bare `"true"` — so a later setting can join it
 * without a migration, and a value written by something else reads as off.
 */
import type { StorageLike } from './workspace.js';

/** Where the choice is kept. Absent until somebody makes one. */
export const TASK_TEXT_KEY = 'nazar.taskText.v1';

/**
 * Whether this browser wants the task line.
 *
 * Anything other than a document this function itself wrote reads as **off**: a
 * missing key, unparseable JSON, a value of the wrong shape, or a storage that
 * threw. "Off" is the safe answer to every question this can fail to answer,
 * which is why there is no third state and no error to report.
 */
export function readTaskText(storage: StorageLike): boolean {
  let raw: string | null;
  try {
    raw = storage.getItem(TASK_TEXT_KEY);
  } catch {
    return false;
  }
  if (raw === null) return false;
  try {
    const parsed = JSON.parse(raw) as unknown;
    return (
      typeof parsed === 'object' &&
      parsed !== null &&
      (parsed as { on?: unknown }).on === true
    );
  } catch {
    return false;
  }
}

/** Remember the choice. A storage that refuses is not worth an error here. */
export function writeTaskText(storage: StorageLike, on: boolean): void {
  try {
    storage.setItem(TASK_TEXT_KEY, JSON.stringify({ v: 1, on }));
  } catch {
    // A private window with storage disabled still gets a working canvas; it
    // just forgets the switch on reload, which is the harmless half of the
    // trade and the same one `notes.ts` and `names.ts` make.
  }
}
