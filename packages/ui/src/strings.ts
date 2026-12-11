/**
 * Every word the canvas draws, looked up by key: a table, `{placeholder}`
 * substitution and English's plural rule.
 *
 * **One language.** Nazar is English only. The words live in one flat JSON
 * file, `packages/ui/strings.json`, and nowhere else: the canvas bundles it and
 * the desktop shell compiles the same file in (`apps/desktop/src/strings.rs`)
 * for its tray menu, its window title and the question asked before an agent
 * ends, so the two cannot drift apart. The keys stay because a hundred call
 * sites name them and the tests check every one of them exists; what went with
 * the other languages is everything that only chose between them (N-WP13 had
 * six; they were removed on 2026-12-12).
 *
 * **The table is installed rather than imported.** This module is compiled for
 * the package as well as bundled for the browser, and
 * `packages/ui/tsconfig.json` roots its build at `src/`, so it cannot reach
 * `../strings.json`. The page (`web/app.ts`) imports the file and installs it
 * before the first frame; the tests read it off disk and install it too. With
 * nothing installed `t()` returns the key, which is loud rather than blank.
 *
 * **Flat strings only.** Every value is a string: the shell parses the file as
 * `BTreeMap<String, String>`, and one nested object would make the whole file
 * fail to parse there. `strings.test.ts` fails on a non-string value.
 */

/** A flat map of message key to message template. */
export type Strings = Readonly<Record<string, string>>;

/** Values substituted into `{placeholder}` slots. */
export type Params = Readonly<Record<string, string | number>>;

/**
 * Replace `{name}` with `params.name`.
 *
 * A placeholder with no matching parameter is left as written rather than
 * blanked, so a missing value shows up as `{count}` on screen instead of
 * disappearing quietly.
 */
export function interpolate(template: string, params?: Params): string {
  if (params === undefined) return template;
  return template.replace(/\{(\w+)\}/g, (whole, name: string) => {
    const value = params[name];
    return value === undefined ? whole : String(value);
  });
}

/**
 * The message key for a counted word: `x.sessions` becomes `x.sessions.one`
 * for exactly one and `x.sessions.other` for every other count, zero included.
 */
export function pluralKey(key: string, count: number): string {
  return `${key}.${Math.abs(Math.trunc(count)) === 1 ? 'one' : 'other'}`;
}

const EMPTY: Strings = {};

let table: Strings = EMPTY;

/** Bind the table. Called once, before the first frame. */
export function installStrings(next: Strings): void {
  table = next;
}

/**
 * The message for a key, with its placeholders filled in. A key nobody wrote
 * is returned as itself — a menu entry reading `menu.jump` — rather than as a
 * gap nobody notices.
 */
export function t(key: string, params?: Params): string {
  return interpolate(table[key] ?? key, params);
}

/** {@link t}, for a counted word: picks the form and fills `{count}` in. */
export function tCount(key: string, count: number, params?: Params): string {
  return t(pluralKey(key, count), { count, ...params });
}
