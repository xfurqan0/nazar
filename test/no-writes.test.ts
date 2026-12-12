/**
 * "Nazar writes nothing of yours" is the promise the design rests on: no hooks, no settings
 * change, no copy of a transcript. Everything that reads the agents' stores is Rust now, and
 * `crates/nazar-core/tests/no_writes.rs` is the gate that fails the build on any write API in
 * it (and in the shell's own session-file reader, `apps/desktop/src/titles.rs`).
 *
 * This is the TypeScript half, and it is the simpler one: the two pages are browser code and
 * must not reach for Node at all. A page that imported `node:fs` or `node:child_process`
 * would be a page that had stopped being a page; a static gate proves none can.
 */
import assert from 'node:assert/strict';
import { readFileSync, readdirSync, statSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const root = path.join(path.dirname(fileURLToPath(import.meta.url)), '..');

/** What ends up in the application, by way of the bundler. */
const SHIPPED = ['packages/ui/src', 'packages/ui/web', 'packages/panes/src', 'packages/panes/web'];

function sources(dir: string): string[] {
  const out: string[] = [];
  for (const name of readdirSync(path.join(root, dir))) {
    const rel = path.join(dir, name);
    if (statSync(path.join(root, rel)).isDirectory()) out.push(...sources(rel));
    else if (name.endsWith('.ts')) out.push(rel);
  }
  return out;
}

test('the shipped pages import nothing from Node', () => {
  const files = SHIPPED.flatMap(sources);
  assert.ok(files.length > 20, `only ${files.length} sources were found`);
  const node = /(?:from|import)\s*\(?\s*['"](?:node:)?(?:fs|fs\/promises|child_process|net|http|os|path)['"]/u;
  const offenders = files.filter((file) => node.test(readFileSync(path.join(root, file), 'utf8')));
  assert.deepEqual(offenders, []);
});
