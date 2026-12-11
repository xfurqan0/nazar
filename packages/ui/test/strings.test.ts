/**
 * Every word the canvas draws is in `packages/ui/strings.json`, and the two
 * gates that keep it there.
 *
 * The first came with N-WP13 from nazar-tray (`docs/PROJECT.md` WP6: *two tests
 * that grep the sources*): **no visible string is written in code**. It greps
 * `web/*.ts` and `index.html` for Latin prose and fails on anything not in the
 * allow-list, so every word stays in one file the shell reads too.
 *
 * The second is the file itself: flat strings, a full pair of forms for every
 * counted word, and every key the page and the shell name present.
 *
 * Nazar is English only. The five other languages, the picker and the stored
 * choice were removed on 2026-12-12; the last test here checks they stay gone.
 */
import assert from 'node:assert/strict';
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { strings, stringsText } from '../test/install-strings.ts';
import { interpolate, pluralKey, t, tCount } from '../src/strings.ts';

const here = path.dirname(fileURLToPath(import.meta.url));
const webDir = path.join(here, '..', 'web');
const html = readFileSync(path.join(webDir, 'index.html'), 'utf8');

/** Every key that carries a count, taken from the `.one/.other` pairs. */
function countedKeys(): string[] {
  const stems = new Set<string>();
  for (const key of Object.keys(strings)) {
    const match = /^(.*)\.(one|other)$/.exec(key);
    if (match !== null) stems.add(match[1]!);
  }
  return [...stems].sort();
}

/* ------------------------------------------------------------------ *
 * The file itself
 * ------------------------------------------------------------------ */

test('every value is a plain, non-empty, unpadded string', () => {
  /*
   * Not a style rule. `apps/desktop/src/strings.rs` parses this same file as
   * `BTreeMap<String, String>` for the tray menu, and **one nested object makes
   * the whole file fail to parse** there.
   */
  const parsed: unknown = JSON.parse(stringsText);
  assert.ok(typeof parsed === 'object' && parsed !== null && !Array.isArray(parsed));
  for (const [key, value] of Object.entries(parsed as Record<string, unknown>)) {
    assert.equal(typeof value, 'string', `${key} is not a string`);
    const text = value as string;
    assert.ok(text.length > 0, `${key} is empty — an invisible label`);
    assert.equal(text.trim(), text, `${key} is padded with whitespace`);
  }
});

test('every counted word has its one and its other form, and the one prints the count', () => {
  const counted = countedKeys();
  assert.ok(counted.length > 5, `only ${counted.length} counted keys — the scan has broken`);
  for (const stem of counted) {
    for (const form of ['one', 'other']) {
      assert.ok(strings[`${stem}.${form}`] !== undefined, `no ${form} form for ${stem}`);
    }
    assert.equal(strings[`${stem}.few`], undefined, `${stem}.few is a form English does not use`);
    assert.match(strings[`${stem}.one`]!, /\{count\}/, `${stem}.one prints no count`);
  }
});

test('the product names are written as themselves', () => {
  for (const brand of ['Nazar', 'nazar-tray', 'Claude']) {
    assert.ok(Object.values(strings).some((line) => line.includes(brand)), `nothing writes ${brand}`);
  }
});

/* ------------------------------------------------------------------ *
 * The sweep: no visible string is written in code
 * ------------------------------------------------------------------ */

/**
 * Runs of Latin prose that are not user-visible text. Every entry is a
 * *category*, not an exception for one string.
 */
const ALLOWED = [
  /^[\w$-]*$/, // one bare word: a class, an id, an attribute, a property
  /^[\w-]+(?:\s+[\w-]+)*$/u, // several — `nz-note is-current`, `M 4 7 L 9 12`
  /^[\d\s.,%:;/#()+-]*$/, // pure geometry and numbers
  /^[a-z][\w.]*\.[\w.]+$/, // a message key: `card.metaLive`
  /^[.#]?nz-/, // a class name or a selector for one
  /^nazar[.-]/, // a storage key, an id prefix
  /^--nz-/, // a custom property
  /^https?:\/\//, // an address
  /^[.\w/-]+\.(?:ts|json|css|html|mjs)$/, // a module specifier
  /^@[\w/-]+$/, // a package name
  /^\/api\//, // an endpoint
  /^[\w-]+\/[\w-]+$/, // a MIME type or a path fragment
  /^[a-z-]+(?::\s*[\w%.-]+)?$/, // a CSS declaration: `pointer-events: none`
  /^[[#.][\w[\]"=.-]*$/, // a selector: `[data-action="menu"]`, `#history`
  /^\s*[\w-]+(?:\s+[\w-]+)*\s*$/, // a class list with padding: ` nz-resize__grip--edge`
  /^[a-z]+\([\d\s,.-]*\)$/, // an SVG transform: `translate(0,42)`
  /^assets\//, // a shipped asset
];

/** Is this literal something a user could read? */
function looksVisible(text: string): boolean {
  if (text.length < 4) return false;
  if (!/[A-Za-z]{2}/.test(text)) return false;
  return !ALLOWED.some((pattern) => pattern.test(text));
}

test('no page module writes a user-visible string of its own', () => {
  // `t(...)` keys are literals and are exactly what should be there; comments carry
  // English on purpose, for whoever reads the code.
  const files = readdirSync(webDir).filter((name) => name.endsWith('.ts'));
  assert.ok(files.length >= 10, `only ${files.length} page modules — the scan has broken`);
  const offences: string[] = [];
  for (const name of files) {
    const source = readFileSync(path.join(webDir, name), 'utf8')
      .replace(/\/\*[\s\S]*?\*\//g, '')
      .replace(/(^|[^:])\/\/[^\n]*/g, '$1')
      .replace(/from\s*'[^']*'/g, '')
      .replace(/import\s*'[^']*'/g, '');
    for (const match of source.matchAll(/'((?:[^'\\\n]|\\.)*)'/g)) {
      const text = match[1]!;
      if (looksVisible(text)) offences.push(`${name}: '${text}'`);
    }
  }
  assert.deepEqual(offences, [], 'these strings must come from strings.json');
});

test('the page markup carries no words either', () => {
  // Every visible string in `index.html` is a `data-nz-*` attribute naming a key,
  // and `web/static-text.ts` writes them.
  const body = html
    .replace(/<!--[\s\S]*?-->/g, '')
    .replace(/<(script|style)[\s\S]*?<\/\1>/g, '')
    .replace(/<svg[\s\S]*?<\/svg>/g, '');
  const words: string[] = [];
  for (const match of body.matchAll(/>([^<>]+)</g)) {
    const text = match[1]!.trim();
    if (text.length === 0) continue;
    if (['Nazar', 'nazar doctor', 'Enter', 'claude', '⋯'].includes(text)) continue;
    if (/^[\w.-]+\.[a-z]{2,}\//.test(text)) continue;
    if (looksVisible(text)) words.push(text);
  }
  assert.deepEqual(words, [], 'index.html still says these words itself');
  for (const attribute of ['title', 'aria-label', 'placeholder']) {
    const written = [...html.matchAll(new RegExp(`\\s${attribute}="([^"]+)"`, 'g'))].map((one) => one[1]!);
    assert.deepEqual(written.filter(looksVisible), [], `index.html writes ${attribute} instead of naming a key`);
  }
});

test('every key the page names exists', () => {
  const named = new Set<string>();
  for (const match of html.matchAll(/data-nz-(?:t|title|label|rich)="([\w.]+)"/g)) named.add(match[1]!);
  assert.ok(named.size > 20, `only ${named.size} keys in the markup — the scan has broken`);
  for (const key of named) assert.ok(strings[key] !== undefined, `index.html names ${key}, which strings.json does not define`);
});

test('a rich line fills its slots from its own children', () => {
  for (const match of html.matchAll(/data-nz-rich="([\w.]+)"([\s\S]*?)<\/p>/g)) {
    const [, key, inner] = match;
    const slots = [...inner!.matchAll(/data-nz-slot="(\w+)"/g)].map((one) => one[1]!);
    const holes = [...strings[key!]!.matchAll(/\{(\w+)\}/g)].map((one) => one[1]!);
    for (const hole of holes) assert.ok(slots.includes(hole), `${key} has a {${hole}} that no child fills`);
  }
});

/* ------------------------------------------------------------------ *
 * The runtime
 * ------------------------------------------------------------------ */

test('a placeholder is filled, and one with no value is left visible', () => {
  assert.equal(interpolate('{a} and {b}', { a: 1, b: 2 }), '1 and 2');
  assert.equal(interpolate('{a} and {b}', { a: 1 }), '1 and {b}', 'a missing value must be visible, not silently blank');
  assert.equal(interpolate('nothing to fill'), 'nothing to fill');
  assert.equal(interpolate('{unclosed', { unclosed: 1 }), '{unclosed');
});

test('a key nobody wrote reads as the key', () => {
  assert.equal(t('nothing.like.this'), 'nothing.like.this');
  assert.equal(t('state.working'), strings['state.working']);
});

test('a counted word is one for exactly one and other for everything else', () => {
  assert.equal(pluralKey('bar.sessions', 1), 'bar.sessions.one');
  assert.equal(pluralKey('bar.sessions', -1), 'bar.sessions.one');
  for (const count of [0, 2, 5, 11, 21]) assert.equal(pluralKey('bar.sessions', count), 'bar.sessions.other');
  assert.equal(tCount('bar.sessions', 1, { count: '1' }), '1 session');
  assert.equal(tCount('bar.sessions', 4, { count: '4' }), '4 sessions');
  assert.equal(tCount('bar.sessions', 0), '0 sessions');
});

test('the shell draws keys the file defines, and compiles in the file itself', () => {
  // `apps/desktop/src/strings.rs` compiles this very file in with `include_str!`.
  const sources = path.join(here, '..', '..', '..', 'apps', 'desktop', 'src');
  const rust = readdirSync(sources)
    .filter((name) => name.endsWith('.rs'))
    .map((name) => readFileSync(path.join(sources, name), 'utf8'))
    .join('\n');
  const used = [...rust.matchAll(/\.text\("([\w.]+)"\)|\.format\(\s*"([\w.]+)"/g)]
    .map((one) => one[1] ?? one[2]!)
    .filter((key) => key !== 'nothing.like.this');
  assert.ok(used.length >= 4, `the scan found only ${used.length} keys in the shell`);
  for (const key of used) assert.ok(strings[key] !== undefined, `the shell draws ${key}, which strings.json does not define`);
  assert.ok(rust.includes('include_str!("../../../packages/ui/strings.json")'), 'the shell does not compile in strings.json');
});

test('English only: no other language, picker or stored choice is left', () => {
  assert.equal(existsSync(path.join(here, '..', 'locales')), false, 'packages/ui/locales/ is back');
  assert.equal(existsSync(path.join(webDir, 'lang.ts')), false);
  for (const key of Object.keys(strings)) {
    assert.equal(key.startsWith('settings.language'), false, `${key} names a language setting`);
  }
  const app = readFileSync(path.join(webDir, 'app.ts'), 'utf8');
  assert.equal(app.includes('nazar.locale.v1') && !app.includes('never read'), false, 'the stored language is read again');
  assert.equal(readFileSync(path.join(here, '..', 'src', 'strings.ts'), 'utf8').includes('localStorage'), false);
});
