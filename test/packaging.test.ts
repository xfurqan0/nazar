/**
 * What the repository builds and ships, and what it no longer does.
 *
 * Nazar is a desktop application. The npm package, its launcher and the browser mode it
 * served are gone (`CHANGELOG.md`), and the root manifest is a private workspace that
 * builds the application's two pages and runs their tests. These gates keep it that way —
 * a manifest that grew a `bin` or lost `private` would be one `npm publish` away from a
 * package with nothing behind it — and keep the one version every part reports in step.
 */
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const root = path.join(path.dirname(fileURLToPath(import.meta.url)), '..');
const read = (file: string): string => readFileSync(path.join(root, file), 'utf8');
const json = (file: string): Record<string, unknown> => JSON.parse(read(file)) as Record<string, unknown>;

const manifest = json('package.json');

test('the root manifest is a private workspace with nothing to publish', () => {
  assert.equal(manifest['private'], true);
  for (const key of ['bin', 'files', 'publishConfig', 'main', 'exports']) {
    assert.equal(manifest[key], undefined, `package.json has "${key}"`);
  }
  assert.notEqual(manifest['name'], '@xfurqan0/nazar', 'the published name is not reused');
  assert.deepEqual(manifest['workspaces'], ['packages/ui', 'packages/panes']);
  for (const gone of ['bin', 'packages/core', 'packages/server', 'scripts/build-package.mjs']) {
    assert.equal(existsSync(path.join(root, gone)), false, `${gone} is back`);
  }
});

test('every part reports one version', () => {
  const version = manifest['version'];
  const lock = json('package-lock.json') as { version?: string; packages?: Record<string, { version?: string }> };
  assert.equal(lock.version, version, 'package-lock.json');
  assert.equal(lock.packages?.['']?.version, version, 'package-lock.json, the root package');
  for (const workspace of ['packages/ui', 'packages/panes']) {
    assert.equal(json(`${workspace}/package.json`)['version'], version, workspace);
  }
  const cargo = /\[workspace\.package\][\s\S]*?\nversion = "([^"]+)"/u.exec(read('Cargo.toml'));
  assert.equal(cargo?.[1], version, 'Cargo.toml [workspace.package]');
  assert.equal(json('apps/desktop/tauri.conf.json')['version'], version, 'tauri.conf.json');
});

test('the pages have no runtime dependency', () => {
  for (const workspace of ['packages/ui', 'packages/panes']) {
    const own = json(`${workspace}/package.json`);
    assert.deepEqual(own['dependencies'] ?? {}, {}, `${workspace} depends on something at run time`);
  }
});
