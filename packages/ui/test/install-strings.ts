/**
 * `packages/ui/strings.json`, read off disk and installed for the tests. Not a
 * suite — a helper. Importing it installs the words, so every suite that
 * asserts on one gets the real text.
 *
 * The page gets the file through `web/app.ts`, which imports the JSON and lets
 * esbuild inline it. Node has no such import here (`packages/ui`'s build is
 * rooted at `src/`), and reading the file is the better contract for a test
 * anyway: it proves the shipped file parses.
 */
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import type { Strings } from '../src/strings.ts';
import { installStrings } from '../src/strings.ts';

const here = path.dirname(fileURLToPath(import.meta.url));

/** Where the words live. */
export const STRINGS_FILE = path.join(here, '..', 'strings.json');

/** The raw text of the file. */
export const stringsText = readFileSync(STRINGS_FILE, 'utf8');

/** The words, parsed. Throws on a file that is not a JSON object. */
export const strings: Strings = (() => {
  const parsed: unknown = JSON.parse(stringsText);
  if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) {
    throw new Error('strings.json is not an object');
  }
  return parsed as Strings;
})();

installStrings(strings);
