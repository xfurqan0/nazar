/**
 * The two files that describe the published package, checked against each other.
 *
 * `package-lock.json` is generated, so nobody reads it and everybody trusts it — which is
 * how it came to sit in the repository at version `0.0.0` with a `bin` path that had
 * moved in WP6, three work packages after the move. Neither error could break a build: the
 * lockfile's root entry is a description of the workspace, not an instruction to it, so
 * `npm ci` installs the same dependencies whatever it says. What it *would* have broken is
 * anyone reading the repository to find out what version this is, and any tooling that
 * takes a lockfile at its word.
 *
 * So the two facts a lockfile restates about its own package — the version and the
 * command it installs — are asserted rather than assumed. Regenerating after a version
 * bump is one command (`npm install --package-lock-only`); forgetting to is now a failing
 * test rather than something a release audit finds.
 *
 * This reads files and starts nothing. It is deliberately not a check that every
 * dependency in the lockfile resolves — that is `npm ci`, it needs a network, and CI runs
 * it on three platforms already.
 */
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.join(here, '..');

interface Manifest {
  readonly name?: string;
  readonly private?: boolean;
  readonly version?: string;
  readonly bin?: Readonly<Record<string, string>>;
  readonly files?: readonly string[];
  readonly workspaces?: readonly string[];
  readonly dependencies?: Readonly<Record<string, string>>;
  readonly devDependencies?: Readonly<Record<string, string>>;
  readonly optionalDependencies?: Readonly<Record<string, string>>;
  readonly peerDependencies?: Readonly<Record<string, string>>;
  readonly bundleDependencies?: readonly string[] | boolean;
}

interface Lockfile {
  readonly name?: string;
  readonly version?: string;
  readonly lockfileVersion?: number;
  readonly packages?: Readonly<Record<string, Manifest>>;
}

function read<T>(...relative: string[]): T {
  return JSON.parse(readFileSync(path.join(root, ...relative), 'utf8')) as T;
}

const manifest = read<Manifest>('package.json');
const lock = read<Lockfile>('package-lock.json');
const rootEntry = lock.packages?.[''];

test('the lockfile describes this package', () => {
  assert.equal(lock.name, manifest.name);
  assert.ok(rootEntry !== undefined, 'the lockfile has no root package entry');
  assert.equal(rootEntry.name, manifest.name);
});

test('the lockfile root version is the manifest version, in both places it appears', () => {
  assert.match(String(manifest.version), /^\d+\.\d+\.\d+/, 'the manifest has a real version');
  assert.equal(lock.version, manifest.version, 'the lockfile top-level version has drifted');
  assert.equal(rootEntry?.version, manifest.version, 'the lockfile root entry has drifted');
});

test('the lockfile bin is the manifest bin, entry for entry', () => {
  assert.deepEqual(rootEntry?.bin, manifest.bin);
  // The path WP6 moved it to, named here so a move has to be deliberate in two places.
  assert.equal(manifest.bin?.['nazar'], 'bin/nazar.mjs');
});

test('every workspace package is at the same version as the root', () => {
  for (const workspace of manifest.workspaces ?? []) {
    const own = read<Manifest>(...workspace.split('/'), 'package.json');
    assert.equal(
      own.version,
      manifest.version,
      `${workspace} is at ${String(own.version)}, the root is at ${String(manifest.version)}`,
    );
    const locked = lock.packages?.[workspace];
    assert.ok(locked !== undefined, `${workspace} is not in the lockfile`);
    assert.equal(locked.version, manifest.version, `${workspace} is stale in the lockfile`);
  }
});

test('the published package still has no runtime dependency', () => {
  // The claim `CONTRIBUTING.md` makes and the build asserts after bundling. Here it is
  // asserted before: a lockfile that grew a root `dependencies` block is the first
  // visible sign of one arriving.
  assert.deepEqual(manifest.dependencies ?? {}, {});
  assert.deepEqual(rootEntry?.dependencies ?? {}, {});
});

/** Every source that ends up in the published package, and the two scripts that build it. */
function shippedSources(): string[] {
  const shipped = ['packages/core/src', 'packages/server/src', 'packages/ui/src', 'packages/ui/web', 'bin'];
  const files: string[] = ['scripts/build-package.mjs', 'packages/ui/build.mjs'];
  for (const dir of shipped) {
    for (const entry of readdirSync(path.join(root, ...dir.split('/')), { recursive: true })) {
      const name = String(entry).replaceAll('\\', '/');
      if (/\.(?:[cm]?[jt]s|html)$/u.test(name)) files.push(`${dir}/${name}`);
    }
  }
  assert.ok(files.length > 50, `only ${files.length} shipped sources were found to check`);
  return files;
}

test('the panes module never reaches the published package', () => {
  // N-WP23. `packages/panes` is the desktop shell's terminal grid, and `docs/PANES.md`
  // promises the npm package does not change by a byte for it: browser mode ships no
  // terminal code. Being a workspace is what lets it build and test with the rest, and
  // it also puts it one `import` away from the bundle — so the import is what is checked.
  const panes = read<Manifest>('packages', 'panes', 'package.json');
  assert.equal(panes.private, true, '@nazar/panes must stay private');

  const files = shippedSources();
  for (const file of files) {
    const text = readFileSync(path.join(root, ...file.split('/')), 'utf8');
    assert.ok(
      !/@nazar\/panes|packages\/panes/u.test(text),
      `${file} reaches the panes module, which would put it in the npm package`,
    );
  }

  for (const workspace of manifest.workspaces ?? []) {
    if (workspace === 'packages/panes') continue;
    const own = read<Manifest>(...workspace.split('/'), 'package.json');
    assert.equal(own.dependencies?.['@nazar/panes'], undefined, `${workspace} depends on @nazar/panes`);
  }
});

test('xterm.js reaches the desktop shell and never the published package', () => {
  // N-WP24. The panes page runs xterm.js, and `scripts/build-desktop.mjs` copies it out of
  // `node_modules` into `apps/desktop/shell/vendor/`. Three things keep it out of the
  // tarball, and each is asserted: it is a dev dependency, which nobody installing the
  // package receives; the package's `files` list names nothing under `apps/`; and no
  // source that is bundled into `dist/` names it.
  //
  // N-WP25: the grid page draws with `@xterm/addon-webgl` and sizes its terminals itself
  // (`packages/panes/src/grid.ts`), so `@xterm/addon-fit` went. The list is exact: an addon
  // nobody loads is a file the staging step would still copy into the binary.
  const xterm = ['@xterm/addon-webgl', '@xterm/xterm'];
  assert.deepEqual(
    Object.keys(manifest.devDependencies ?? {})
      .filter((name) => name.startsWith('@xterm/'))
      .sort(),
    xterm,
    'the xterm packages the desktop shell stages, and no other',
  );
  for (const name of xterm) {
    assert.match(
      String(manifest.devDependencies?.[name]),
      /^\d+\.\d+\.\d+$/u,
      `${name} is a dev dependency pinned to one version`,
    );
  }
  for (const page of ['packages/panes/web', 'apps/desktop/shell']) {
    for (const entry of readdirSync(path.join(root, ...page.split('/')), { recursive: true })) {
      const name = String(entry).replaceAll('\\', '/');
      if (name.startsWith('vendor/') || !/\.(?:ts|js|html)$/u.test(name)) continue;
      const text = readFileSync(path.join(root, ...page.split('/'), name), 'utf8');
      assert.ok(!/addon-fit|FitAddon/u.test(text), `${page}/${name} still uses the fit addon`);
    }
  }

  const everyManifest: [string, Manifest][] = [
    ['package.json', manifest],
    ...(manifest.workspaces ?? []).map(
      (workspace): [string, Manifest] => [workspace, read<Manifest>(...workspace.split('/'), 'package.json')],
    ),
  ];
  for (const [where, own] of everyManifest) {
    for (const field of ['dependencies', 'optionalDependencies', 'peerDependencies'] as const) {
      for (const name of Object.keys(own[field] ?? {})) {
        assert.ok(!name.startsWith('@xterm/'), `${where} lists ${name} under ${field}`);
      }
    }
    const bundled = own.bundleDependencies;
    assert.ok(
      bundled === undefined || bundled === false || (Array.isArray(bundled) && bundled.length === 0),
      `${where} bundles dependencies into its tarball`,
    );
  }

  // The published layout, exactly. A wider `files` list — `apps`, say — would put the
  // copied vendor folder, and the shell's pages, in the tarball.
  assert.deepEqual(manifest.files, ['bin', 'dist', 'CHANGELOG.md']);

  for (const file of shippedSources()) {
    const text = readFileSync(path.join(root, ...file.split('/')), 'utf8');
    assert.ok(!/xterm/iu.test(text), `${file} names xterm, which would put it in the npm package`);
  }

  // And the built package, when there is one: the check above is on the sources, this is
  // on what `npm pack` would actually take.
  for (const built of [['dist', 'nazar.mjs'], ['dist', 'web', 'bundle.js']]) {
    let text: string;
    try {
      text = readFileSync(path.join(root, ...built), 'utf8');
    } catch {
      continue;
    }
    assert.ok(!/xterm/iu.test(text), `${built.join('/')} carries xterm`);
  }
});
