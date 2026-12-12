// Build the desktop shell, in the order the steps actually depend on each other.
//
// Four things have to happen and three of them are easy to forget, which is why this is
// one script rather than a list in a README:
//
// 1. **The pages are built.** `npm run build` builds the canvas (`packages/ui/dist/web/`)
//    and the grid page's sources; nothing else of the repository's TypeScript ships.
// 2. **They are staged where Tauri can see them.** The canvas is copied into
//    `apps/desktop/shell/canvas/`, beside the panes page, and xterm.js, its WebGL addon and
//    the bundled grid page into `apps/desktop/shell/vendor/`. `frontendDist` is `shell/`,
//    whose files are embedded into the binary while the crate *compiles*, so staging has to
//    happen before `cargo` runs; `build.rs` refuses to compile without them.
// 3. **The icons exist.** They are generated from `packages/ui/assets/nazar.svg` and
//    committed, so this only regenerates them on request (`--icons`). Not by
//    `cargo tauri icon` any more — see the header of `scripts/render-app-icons.mjs`: the
//    CLI resamples, and the mark is pixel art that must not be resampled.
// 4. **The bundler runs.** `cargo tauri build`, or `--debug` for a build whose feedback
//    is minutes rather than tens of minutes — and whose binary keeps its console, which
//    is what makes `nazar-desktop --jump <pid>` printable.
//
// **Three operating systems, one script (N-WP19a).** None of the four steps above is
// Windows-specific and none of the code below is either: `--bundles` and `--target` are
// handed straight to `cargo tauri build`, which is how the CI jobs ask for a `.dmg` on
// macOS and an `.AppImage` + `.deb` on Linux without this file having to know what any of
// those are. What the script does have to know is *where the bundler leaves its output* —
// a path that moves when `--target` is given — so the last step reads the bundle
// directory and prints what is actually in it, rather than an expected filename that
// would be a fiction on two platforms out of three.
//
// Usage:
//   node scripts/build-desktop.mjs            stage and bundle a release installer
//   node scripts/build-desktop.mjs --debug    stage and bundle a debug installer
//   node scripts/build-desktop.mjs --stage    stage only; no cargo, no bundler
//   node scripts/build-desktop.mjs --icons    regenerate apps/desktop/icons from the SVG
//   --skip-npm-build                          trust the build that is already there
//   --target <triple>                         cross-compile: x86_64-apple-darwin, …
//   --bundles <kind…>                         override the config's bundle targets,
//                                             space or comma separated: `--bundles dmg app`

import { execFileSync } from 'node:child_process';
import { appendFile, cp, mkdir, readFile, readdir, rm, stat } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const crate = path.join(root, 'apps', 'desktop');
const canvasStage = path.join(crate, 'shell', 'canvas');

/**
 * The arguments, split into switches and the two that carry values.
 *
 * `--bundles` is greedy in exactly the way `cargo tauri build --bundles` is greedy — it
 * takes every following word that is not itself an option, and a comma is a separator too
 * — so the CI matrix can write `--bundles appimage deb` or `--bundles dmg,app` and get
 * the same answer. Anything else stays a plain switch, which is what the four original
 * flags are.
 */
function parseArguments(argv) {
  const flags = new Set();
  let triple;
  let bundles = [];

  for (let at = 0; at < argv.length; at += 1) {
    const argument = argv[at];
    const equals = argument.startsWith('--') ? argument.indexOf('=') : -1;
    const name = equals === -1 ? argument : argument.slice(0, equals);
    const inlineValue = equals === -1 ? undefined : argument.slice(equals + 1);

    if (name === '--target') {
      const value = inlineValue ?? argv[++at];
      if (!value || value.startsWith('--')) throw new Error('--target needs a triple');
      triple = value;
      continue;
    }

    if (name === '--bundles') {
      const values = [];
      if (inlineValue !== undefined) values.push(inlineValue);
      while (at + 1 < argv.length && !argv[at + 1].startsWith('--')) values.push(argv[++at]);
      const kinds = values.flatMap((value) => value.split(',')).filter(Boolean);
      if (kinds.length === 0) throw new Error('--bundles needs at least one bundle kind');
      bundles = bundles.concat(kinds);
      continue;
    }

    flags.add(argument);
  }

  return { flags, triple, bundles };
}

const { flags, triple, bundles } = parseArguments(process.argv.slice(2));

function run(command, args, options = {}) {
  execFileSync(command, args, { cwd: root, stdio: 'inherit', shell: false, ...options });
}

/**
 * Keep the build machine's own paths out of the binary that gets distributed.
 *
 * Every `panic!` and every `#[track_caller]` location carries the source path it was
 * compiled from, as a *string literal* — so `strip = true` does not touch them. Measured
 * on the first release build here: **238 copies of `C:\Users\<account>\.cargo\registry\…`
 * inside a 4.3 MB executable**, which is the developer's account name shipped to every
 * user, and precisely what `docs/RELEASE.md` step 5 greps the working tree for while never
 * once looking inside the artifact.
 *
 * The tidy fix is `[profile.release] trim-paths = "all"`, and it is not available: the
 * option is still nightly-only on the toolchain `rust-toolchain.toml` pins (Cargo 1.98).
 * `--remap-path-prefix` does the same job on stable, and the prefixes have to be computed
 * here rather than written in a file because they are different on every machine.
 *
 * **Both profiles, since N-WP-L8.** This used to be release-only, on the grounds that
 * `RUSTFLAGS` gives Cargo a different fingerprint and a debug build sharing `target/debug`
 * with `cargo test` and `cargo clippy` would have the three recompiling ~550 crates for
 * each other. The measurement that changed it: the debug binary carried **3007 copies of
 * the building account's home directory**, and a debug binary is not a private thing —
 * `ci.yml` uploads a debug installer as a downloadable artifact, and anybody handing a
 * build to a tester hands over the same file. What this script produces is an artifact
 * that leaves the machine, whichever profile it was asked for. The alternation costs one
 * rebuild each way and is paid by the rare command — bundling an installer — rather than
 * by the common ones; CI pays nothing, because the `installer` job has a cache of its own
 * and never runs anything but this script.
 *
 * **`CFLAGS` beside `RUSTFLAGS`.** `--remap-path-prefix` is a rustc flag and reaches
 * nothing a `cc` build script compiles: a crate with C in it obeys `-ffile-prefix-map`
 * instead, which is how a sibling project's installer went on leaking an account name
 * after the Rust half of it was clean. Nothing in this dependency graph compiles C today
 * — `cargo tree -i cc` prints nothing — so these two variables are unexercised, and that
 * is the point of adding them now rather than after the dependency that needs them.
 */
function remappedEnvironment() {
  const home = process.env.HOME ?? process.env.USERPROFILE ?? '';
  const cargoHome = process.env.CARGO_HOME ?? path.join(home, '.cargo');

  // MSVC does not know `-ffile-prefix-map`; `/d1trimfile:` is the flag that does the same
  // thing there, and the `cc` crate hands both variables to whichever compiler it found.
  const cFlags =
    process.platform === 'win32'
      ? `/d1trimfile:${home}\\`
      : `-ffile-prefix-map=${home}=.`;

  const flagList = [
    // Dependency sources, which is where all 238 of them came from.
    `--remap-path-prefix=${path.join(cargoHome, 'registry', 'src')}=crates`,
    `--remap-path-prefix=${path.join(cargoHome, 'git', 'checkouts')}=git`,
    // This repository, so a panic in our own code says `nazar/apps/desktop/src/…`
    // wherever it was built.
    `--remap-path-prefix=${root}=nazar`,
  ];

  // `CARGO_ENCODED_RUSTFLAGS` and not `RUSTFLAGS`: the unencoded variable is split on
  // whitespace, and a Windows home directory with a space in it would break every flag
  // above in a way that looks like a compiler bug.
  return {
    ...process.env,
    CARGO_ENCODED_RUSTFLAGS: flagList.join('\u001f'),
    CFLAGS: [cFlags, process.env.CFLAGS].filter(Boolean).join(' '),
    CXXFLAGS: [cFlags, process.env.CXXFLAGS].filter(Boolean).join(' '),
  };
}

async function exists(target) {
  try {
    await stat(target);
    return true;
  } catch {
    return false;
  }
}

async function bytes(target) {
  return (await stat(target)).size;
}

/**
 * The canvas, copied into the shell's own assets as `canvas/index.html` and the files beside
 * it (`bundle.js`, `styles.css`, `assets/`): the application's own page, shown in the
 * webview labelled `canvas`. Copied rather than linked, so a cleaned `dist/` can never leave
 * the bundler following a dangling link into a silently empty page.
 */
async function stage() {
  const web = path.join(root, 'packages', 'ui', 'dist', 'web');
  if (!(await exists(path.join(web, 'index.html'))) || !(await exists(path.join(web, 'bundle.js')))) {
    throw new Error('the canvas is not built. Run "npm run build" first, or drop --skip-npm-build.');
  }
  // What an older build staged for its Node child. Nothing reads it any more.
  await rm(path.join(crate, 'resources'), { recursive: true, force: true });
  await rm(canvasStage, { recursive: true, force: true });
  await cp(web, canvasStage, { recursive: true });
  const size = (await bytes(path.join(canvasStage, 'bundle.js'))) / 1024;
  process.stdout.write(
    `desktop: staged the canvas (bundle.js ${size.toFixed(1)} KB + index.html, styles.css, assets/) into ${path.relative(root, canvasStage)}\n`,
  );

  await vendorPanes();
}

/**
 * The panes page's scripts (N-WP24, N-WP25): xterm.js and its WebGL addon copied out of
 * `node_modules`, and the grid page itself bundled from `packages/panes/web/`, all into the
 * shell's own assets.
 *
 * **Copied, not committed**, for the reason the canvas is staged rather than
 * committed: it is a build product of something the repository already pins —
 * `@xterm/xterm` and `@xterm/addon-webgl` are exact-version **dev** dependencies in the
 * root manifest, locked in `package-lock.json`, and so is `esbuild` — and a half-megabyte
 * minified file in the tree would be a second copy of a version nobody would remember to
 * bump. `apps/desktop/shell/vendor/` is gitignored, `build.rs` refuses to compile without
 * every file below, and every CI job that builds the shell runs this script first.
 *
 * **Never in the npm package.** Dev dependencies are not installed by anyone who installs
 * `@xfurqan0/nazar`, the package's `files` list names `bin`, `dist` and the changelog and
 * nothing under `apps/` or `packages/panes/`, and `test/packaging.test.ts` fails if a
 * shipped source names xterm or the panes module. xterm.js and the addon are plain copies:
 * their UMD builds set `globalThis.Terminal` and `globalThis.WebglAddon`, and the page
 * loads them as classic scripts. The grid page is TypeScript and is bundled, one IIFE with
 * no import left in it, which the page's `script-src 'self'` loads as it loads the rest.
 * The licences go with the copies, because the files are shipped inside the binary.
 */
async function vendorPanes() {
  const vendor = path.join(crate, 'shell', 'vendor');
  const files = [
    ['@xterm/xterm/lib/xterm.js', 'xterm.js'],
    ['@xterm/xterm/css/xterm.css', 'xterm.css'],
    ['@xterm/xterm/LICENSE', 'xterm.LICENSE.txt'],
    ['@xterm/addon-webgl/lib/addon-webgl.js', 'addon-webgl.js'],
    ['@xterm/addon-webgl/LICENSE', 'addon-webgl.LICENSE.txt'],
  ];
  await rm(vendor, { recursive: true, force: true });
  await mkdir(vendor, { recursive: true });
  for (const [from, to] of files) {
    const source = path.join(root, 'node_modules', ...from.split('/'));
    if (!(await exists(source))) {
      throw new Error(`${from} is not installed. Run "npm ci" first.`);
    }
    await cp(source, path.join(vendor, to));
  }
  const versions = [];
  for (const name of ['@xterm/xterm', '@xterm/addon-webgl']) {
    const own = JSON.parse(
      await readFile(path.join(root, 'node_modules', ...name.split('/'), 'package.json'), 'utf8'),
    );
    versions.push(`${name} ${own.version}`);
  }

  // Imported here rather than at the top, so `--icons` runs on a checkout without
  // `node_modules`.
  const esbuild = await import('esbuild');
  const bundle = path.join(vendor, 'panes.js');
  await esbuild.build({
    entryPoints: [path.join(root, 'packages', 'panes', 'web', 'main.ts')],
    outfile: bundle,
    bundle: true,
    format: 'iife',
    platform: 'browser',
    target: 'es2022',
    minify: false,
    legalComments: 'none',
    logLevel: 'warning',
  });
  const size = (await bytes(bundle)) / 1024;
  process.stdout.write(
    `desktop: copied ${versions.join(' and ')} and bundled the grid page (panes.js ${size.toFixed(1)} KB) into ${path.relative(root, vendor)}\n`,
  );
}

/**
 * Everything under a path, in bytes.
 *
 * A macOS `.app` is a *directory*, and the number worth reporting for it is the size of
 * the bundle rather than the size of its `Contents` entry — which is what a plain `stat`
 * would give and which is the same small number for every application ever built.
 */
async function treeBytes(target) {
  const info = await stat(target);
  if (!info.isDirectory()) return info.size;

  let total = 0;
  for (const entry of await readdir(target, { withFileTypes: true })) {
    total += await treeBytes(path.join(target, entry.name));
  }
  return total;
}

/**
 * What the bundler actually produced, read off disk rather than predicted.
 *
 * Three platforms produce five kinds of artefact between them and the CI matrix asks for
 * different ones on each, so a hard-coded `nazar-desktop_0.1.0_x64-setup.exe` would be
 * right on one runner and silently wrong on the others. `target/[<triple>/]<profile>/bundle`
 * has one directory per bundle kind — `nsis/`, `dmg/`, `macos/`, `appimage/`, `deb/` — and
 * listing them answers "what came out of this job, and how big is it" with the truth.
 *
 * The sizes go to `GITHUB_STEP_SUMMARY` when there is one, because the number a person
 * actually wants after a release build is the download size, and hunting for it in a log
 * that is mostly `Compiling` lines is how it ends up unchecked.
 */
async function reportBundles(profile) {
  const directory = path.join(root, 'target', ...(triple ? [triple] : []), profile, 'bundle');
  if (!(await exists(directory))) {
    process.stdout.write(`desktop: no bundle directory at ${path.relative(root, directory)}\n`);
    return;
  }

  const produced = [];
  for (const kind of await readdir(directory, { withFileTypes: true })) {
    if (!kind.isDirectory()) continue;
    const inside = path.join(directory, kind.name);
    for (const entry of await readdir(inside, { withFileTypes: true })) {
      // A deliverable is a file — `.exe`, `.dmg`, `.deb`, `.AppImage` — with one
      // exception: a macOS `.app` is a directory, and it is the thing the `.dmg` carries.
      // Everything else in these directories is scaffolding the bundler left behind: the
      // `AppDir` an AppImage is squashed from, the unpacked tree a `.deb` is built out of,
      // and the `linuxdeploy` binaries the AppImage bundler downloads for itself.
      const isBundleDirectory = entry.isDirectory() && entry.name.endsWith('.app');
      if (!entry.isFile() && !isBundleDirectory) continue;
      if (entry.name.startsWith('linuxdeploy')) continue;
      produced.push({
        kind: kind.name,
        name: entry.name,
        path: path.join(inside, entry.name),
      });
    }
  }

  if (produced.length === 0) {
    process.stdout.write(`desktop: ${path.relative(root, directory)} is empty\n`);
    return;
  }

  const rows = [];
  for (const item of produced) {
    const megabytes = (await treeBytes(item.path)) / (1024 * 1024);
    rows.push({ ...item, size: `${megabytes.toFixed(1)} MB` });
  }
  rows.sort((left, right) => left.name.localeCompare(right.name));

  for (const row of rows) {
    process.stdout.write(`desktop: ${row.kind}/${row.name} — ${row.size}\n`);
  }

  const summary = process.env.GITHUB_STEP_SUMMARY;
  if (!summary) return;
  const heading = triple ? `\`${triple}\`, ${profile}` : profile;
  const lines = [
    `### Desktop bundles (${heading})`,
    '',
    '| Bundle | File | Size |',
    '| --- | --- | --- |',
    ...rows.map((row) => `| ${row.kind} | \`${row.name}\` | ${row.size} |`),
    '',
  ];
  await appendFile(summary, `${lines.join('\n')}\n`, 'utf8');
}

async function main() {
  if (flags.has('--icons')) {
    run(process.execPath, ['scripts/render-app-icons.mjs']);
    process.stdout.write('desktop: icons regenerated from packages/ui/assets/nazar.svg\n');
    return;
  }

  if (!flags.has('--skip-npm-build')) {
    run('npm', ['run', 'build'], { shell: process.platform === 'win32' });
  }
  await stage();

  if (flags.has('--stage')) return;

  const debug = flags.has('--debug');
  const args = ['tauri', 'build'];
  if (debug) args.push('--debug');
  if (triple) args.push('--target', triple);
  // Last, and deliberately: `--bundles` takes every following word that is not an option,
  // so anything placed after it would be eaten as a bundle kind.
  if (bundles.length > 0) args.push('--bundles', ...bundles);
  run('cargo', args, { env: remappedEnvironment() });

  await reportBundles(debug ? 'debug' : 'release');
}

await main();
