# Release checklist

Every command on this page is **for the maintainer to run**. Nothing here is
run by CI or by any assistant: tagging, publishing a release and changing a
repository's visibility are one-way doors, and they belong to a person.

Read it top to bottom the first time. Steps 1 to 5 are reversible; step 6
onwards is not.

**A release has seven artifacts, and every one of them is cut from the same
commit:**

| Artifact | Platforms | Built by | Goes to |
|---|---|---|---|
| `nazar-desktop_<version>_x64-setup.exe` | Windows | `node scripts/build-desktop.mjs` on your own machine (step 4) | the GitHub Release |
| `nazar-desktop-macos-arm64` — one `.dmg` | macOS, Apple silicon | the `desktop bundle` job in CI, on the `v*` tag (step 6) | the GitHub Release |
| `nazar-desktop-macos-x64` — one `.dmg` | macOS, Intel | the same job, cross-compiled on the same runner | the GitHub Release |
| `nazar-desktop-linux-x64` — an `.AppImage` and a `.deb` | Linux, x86-64 | the same job | the GitHub Release |
| `nazar-desktop-linux-arm64` — an `.AppImage` and a `.deb` | Linux, arm64 | the same job, on an arm64 runner rather than a cross-compiler | the GitHub Release |

**There is no npm package any more.** Up to 0.2.0 a release also carried
`xfurqan0-nazar-<version>.tgz`, published to npm, which `npx @xfurqan0/nazar`
ran in a browser. Nazar is a desktop application now: the data engine is Rust
inside it, the canvas is its own page, and nothing in this repository is
publishable — the root `package.json` is a private workspace that builds the two
pages, and `test/packaging.test.ts` fails if it grows a `bin`, a `files` list or
a `publishConfig`, or if `packages/core`, `packages/server` or `bin/` comes
back. The versions already on npm stay where they are; nothing here publishes
another.

**One bundle per platform and per architecture**, and only one of them is built
where you are standing: the Windows installer in step 4, on your own machine.
The other six files come out of the `desktop bundle` job in
`.github/workflows/ci.yml`, which runs on a `v*` tag and on `workflow_dispatch`
and on nothing else — a macOS runner bills at ten times a Linux one and none of
those six files decides whether a change is correct, so they are built at the
moment a release actually needs them. You download them from the tag's own run
with `gh run download` (step 6) and attach them in step 9. `docs/PLATFORMS.md`
is the page that says what each platform gets, and it is the one to keep in step
with this table.

**Nothing here is signed by an authority a desktop trusts on sight**, and that
is a fact about the release rather than a step: the Windows installer is
unsigned, the two `.dmg` files are ad-hoc signed and not notarised, and the
Linux bundles are not signed at all, which is ordinary for both formats. The
release notes say each of those plainly instead of leaving people to guess.

Every bundle embeds the same two pages — the canvas built from `packages/ui`
and the terminals' grid from `packages/panes` — staged into
`apps/desktop/shell/` by `node scripts/build-desktop.mjs` and compiled into the
binary, so the window and its pages can never come from different commits.
There is one version number and step 1 sets it for all of them.

---

## 0. Preconditions

- The gate in the project notes is green — every functional and hygiene item,
  each one either ✅ or a ⚠ you have read and accepted.
- `main` is clean, and CI is green on it: the pages' build, type-check and tests
  on Windows, Ubuntu and macOS, `nazar-shell` and `nazar-core` on all three and
  on arm64, and the Windows and Linux desktop jobs.

```bash
git switch main
git pull --ff-only
git status --porcelain          # must print nothing
```

---

## 1. Set the version

The root `package.json` is the version of record. The two workspace packages
(`packages/ui`, `packages/panes`) are private and never published, but they are
kept in step by hand.

The application has two more: the Cargo workspace's `[workspace.package]`
version, which every crate inherits — `crates/nazar-core`,
`crates/nazar-shell` and `apps/desktop` all say `version.workspace = true`, so
they cannot drift on their own — and `apps/desktop/tauri.conf.json`, which is
what the installer's file name and the Windows *Installed apps* entry come
from.

The canvas's About panel shows the root manifest's version, compiled into the
page by `packages/ui/build.mjs`; `packages/ui/web/index.html` also carries a
literal, which is what shows if the page's script fails to load.
`test/packaging.test.ts` fails if `package-lock.json`, either workspace,
`Cargo.toml` or `tauri.conf.json` disagrees with the root manifest; the literal
in `index.html` and the prose are checked by the greps below and by nothing
else.

```bash
# Edit by hand, all in the same commit:
#   package.json                     -> "version": "0.3.0"
#   packages/ui/package.json         -> "version": "0.3.0"
#   packages/panes/package.json      -> "version": "0.3.0"
#   Cargo.toml                       -> [workspace.package] version = "0.3.0"
#   apps/desktop/tauri.conf.json     -> "version": "0.3.0"
#   packages/ui/web/index.html       -> <span id="version">0.3.0</span>
#   CHANGELOG.md                     -> ## [0.3.0] — YYYY-MM-DD
#   README.md                        -> the status line
#
# Then regenerate these two rather than hand-editing them, and commit both
# before tagging — cargo would otherwise rewrite Cargo.lock in step 4, after
# the release commit was already made:
#   package-lock.json                -> npm install --package-lock-only
#   Cargo.lock                       -> cargo metadata --offline >/dev/null
#
# Deliberately NOT bumped: fixtures/statusline-captures/*.json carries
# nazar-tray's wrapper version, and the fixtures under packages/ui and
# apps/desktop carry Claude Code's.

grep -rn '"version"' package.json packages/*/package.json apps/desktop/tauri.conf.json
grep -n '^version' Cargo.toml
grep -n 'id="version"' packages/ui/web/index.html
grep -n '"version"' package-lock.json | head -2
grep -n 'nazar-desktop_' README.md CHANGELOG.md
```

In `CHANGELOG.md`, fold everything under `## [Unreleased]` into the release
entry and date it — `## [0.3.0] — YYYY-MM-DD`, one `### Added`, one
`### Changed` and so on, the newer entries first — leaving an empty
`## [Unreleased]` on top, which is what Keep a Changelog asks for and what the
next change lands under. The date is the day you tag: if the tag slips to
another day, amend it. Then set the README status line to the released wording,
and sweep for the rest of it:

```bash
grep -ni "not yet\|first release\|unreleased\|last release" README.md docs/*.md
```

Add them by name. A release commit is the one commit whose contents you can
list before you make it, and `git add -A` is how a stray file rides along into
the thing you are about to tag:

```bash
git add package.json packages/ui/package.json packages/panes/package.json \
        Cargo.toml apps/desktop/tauri.conf.json packages/ui/web/index.html \
        CHANGELOG.md README.md package-lock.json Cargo.lock
git status --porcelain          # read it: nothing staged that you did not name
git commit -m "Release 0.3.0"
```

---

## 2. Build and test the pages from clean

A stale build is the classic way to ship something that does not match the
source. Start from nothing.

```bash
rm -rf node_modules packages/ui/dist apps/desktop/shell/canvas apps/desktop/shell/vendor
# PowerShell: Remove-Item -Recurse -Force node_modules, packages/ui/dist, apps/desktop/shell/canvas, apps/desktop/shell/vendor
npm ci
npm run clean
npm run build
npm run typecheck
npm test
```

`npm run clean` is `tsc --build --clean`, so it comes after `npm ci` rather
than before it: on a clone that starts from nothing there is no `tsc` to run
yet, and it is the stale `*.tsbuildinfo` of an existing tree it is there to
clear. Node is needed for this step and the next two and for nothing the release
contains.

---

## 3. Gate the application

```bash
node scripts/build-desktop.mjs --stage   # the pages the crate embeds; build.rs refuses to compile without them
node scripts/check-licenses.mjs          # every Rust and npm dependency, permissive only
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

`cargo test --workspace` includes the two static gates of the engine:
`crates/nazar-core/tests/no_writes.rs` (no write API anywhere in the engine or in
the shell's session-title reader, `apps/desktop/src/titles.rs`) and
`tests/pinned_paths.rs` (every home-relative path the engine names is a row in
`docs/pinned-internal-formats.md`). It also runs `tests/history_leak.rs` against
your own transcript store, which is the one place a release is checked against
real data: it opens ten of your past sessions through the history builder and
fails if any of their prose comes out. On a machine with no store it skips and
says so — run it on one that has one.

---

## 4. Build and smoke the desktop installer (Windows)

Needs the Rust toolchain `rust-toolchain.toml` pins and `cargo install
tauri-cli`. The NSIS toolchain is downloaded by the Tauri bundler on first use.

```powershell
node scripts/build-desktop.mjs           # npm build + stage + release bundle
```

The artifact is `target/release/bundle/nsis/nazar-desktop_<version>_x64-setup.exe`.
Check its size against the last release; an order of magnitude means something
got into `apps/desktop/shell/` that should not have.

Then install it and drive it as a user would. **This is the only part of a Nazar
release that puts a program on your machine, so it gets an uninstall check too:**

- it opens a window, the canvas says *connecting* for a moment and then draws
  your real sessions — with Node off `PATH`, if you can arrange it, because the
  release must not need it;
- installed over 0.2.0 or earlier, the canvas starts afresh once — no layout,
  tabs, notes or names from before. That is expected (the canvas moved origin,
  `CHANGELOG.md` says so); a *second* launch must keep what you arranged in the
  first;
- the History panel opens, lists past sessions, and opens one as a frozen tree;
- *recording mode* on and off: the canvas reconnects each time, and with it on
  no task line can be shown whatever the canvas's own switch says;
- the two links in the sidebar (the repository, and how to get usage limits)
  open in your browser;
- the tray bead is there — left click shows the window, right click gives
  Open · Refresh · Quit;
- the close button hides it to the tray rather than ending it;
- double-clicking a session card raises that session's terminal;
- *start with Windows* in the sidebar adds and removes the entry under
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (check both directions);
- **Quit leaves nothing**: no `nazar-desktop.exe` process, no window, no tray
  icon.

```powershell
Get-Process nazar-desktop -ErrorAction SilentlyContinue           # must be empty after Quit
Get-ItemProperty HKCU:\Software\Microsoft\Windows\CurrentVersion\Run |
  Select-Object nazar-desktop                                      # empty unless you asked for it
```

Uninstall from *Installed apps* and confirm the install directory is gone.
`%APPDATA%\nazar\desktop.json` is expected to remain — it is the user's setting,
and it is a different file from nazar-tray's `config.json` in the same folder.

---

## 5. Last read-through

```bash
# No AI attribution anywhere in the history or the tree.
git log --all --format=%B | grep -niE "generated with|co-authored-by|claude\.ai/"
git grep -niE "generated with|co-authored-by" -- . ':!package-lock.json'

# No personal data, no absolute paths, no leftover secrets.
git grep -niE "@gmail|C:\\\\Users|/Users/|/home/" -- . ':!package-lock.json'
git grep -nE "(sk-ant-|ghp_|xox[abprs]-|AIza)" -- . ':!package-lock.json'

# The tree is not the whole story: every commit's author and committer fields
# are public with the history, and no grep over files can see them.
git log --all --format='%an <%ae> | %cn <%ce>' | sort -u

# The fixture gate and the pinned-path gate, on their own.
node --import tsx --test test/fixtures.test.ts
cargo test -p nazar-core --test pinned_paths
```

Add your own account name to the second `git grep`; it is left out here so that
this page does not carry it.

**And inside the binary, which none of the greps above can see.** Panic locations
are compiled in as string literals, so `strip` does not remove them and a
release build carries the path every crate was compiled from. The build script
passes `--remap-path-prefix` and `-ffile-prefix-map` for exactly this reason;
`scripts/check-binary-paths.mjs` (N-WP-L8) is the check that they worked, and it
is the same check CI runs on every bundle:

```sh
# With no arguments: this tree's release binary and everything under
# target/release/bundle. Name paths instead to scan an artifact anywhere.
node scripts/check-binary-paths.mjs
node scripts/check-binary-paths.mjs target/release/bundle/nsis/*.exe target/release/nazar-desktop.exe
```

It reads the bytes in both encodings a compiler can leave a path in, unpacks a
`.deb` and an `.rpm` to read the binary inside them, and exits non-zero on the
first Windows profile, Linux home or macOS home directory it finds — including
this machine's own account name, matched on a word boundary so that a project
folder whose name merely contains it is not a false alarm. A library the AppImage
bundler copied out of the distribution is marked `note` rather than failed: those
carry their own builders' paths and nothing here can change them. **An NSIS installer
compresses its payload and the scan says so rather than passing it silently**:
run the scan over `target/release/nazar-desktop.exe` as well, which is the file
the installer carries.

All of them must come back empty or green. The only expected hits are the
maintainer's own name in `LICENSE`, and the forbidden patterns written into the
gate tests themselves.

The author scan is the exception, and it is the one to read carefully: it lists
identities rather than matches, and every one of them is public with the
history. A commit made before `user.email` was set to the GitHub noreply
address carries a real mailbox that no later commit can take back.

Also confirm by eye:

- `LICENSE` — MIT, the right year and name.
- `packages/ui/assets/LICENSE-lobehub.txt` — present, and referenced from the
  README's "Third-party assets" section.
- `.gitattributes` — present, so line endings do not turn a first contributor's
  pull request into a whole-repository diff.
- The README's screenshots render on github.com.

---

## 6. Tag

**From here on, nothing is reversible.**

```bash
git tag -a v0.3.0 -m "Nazar 0.3.0"
git push origin main
git push origin v0.3.0
```

**The tag is also what builds the macOS and Linux bundles.** Pushing it starts a
full CI run, and in that run — and in no run an ordinary push ever starts — the
`desktop bundle` job produces the two `.dmg` files and an `.AppImage` and a
`.deb` for each of the two Linux architectures. It is a release build on four
runners, so it is tens of minutes.

```bash
gh run list --workflow ci.yml --branch v0.3.0 --limit 1   # the tag's own run
gh run watch <run-id> --exit-status                       # every job green
gh run download <run-id> --dir bundles                    # one directory per artifact
ls bundles/nazar-desktop-macos-arm64 \
   bundles/nazar-desktop-macos-x64 \
   bundles/nazar-desktop-linux-x64 \
   bundles/nazar-desktop-linux-arm64
```

`gh run download` writes each artifact into a directory named after it, so the
six files land under those four. GitHub delivers an artifact as a zip and a
zip does not carry the executable bit, so the `.AppImage` arrives
non-executable — a fact about the download rather than about the build, and the
release notes tell the reader the `chmod +x` that answers it.

**Before attaching them, start one of each on a real desktop if you have one.**
The CI jobs compile, link and test the code; they do not open a window and
watch the canvas fill, and the desktop-only build has not been run by hand on
macOS or Linux yet (`docs/PLATFORMS.md`). A bundle nobody has started is a
claim, and the release notes should say which ones were.

---

## 7. (Retired: publish to npm)

Up to 0.2.0 this step was `npm publish`. There is no package to publish any
more, and nothing should be. The numbering is kept so that references to steps
8 to 10 elsewhere stay true.

---

## 8. Flip the repository to public

Done on 2026-09-08, and kept here for the record of what it took. Do it
deliberately, and only after step 5 came back clean: the history becomes public
with it, and a repository that has been public cannot be un-published from
anyone who cloned it.

```bash
gh repo view xfurqan0/nazar --json visibility
gh repo edit xfurqan0/nazar --visibility public --accept-visibility-change-consequences
gh api -X PATCH repos/xfurqan0/nazar -f has_issues=true
gh api -X PUT repos/xfurqan0/nazar/vulnerability-alerts
```

---

## 9. GitHub Release

All seven files go on the one release: the Windows installer you built in step
4, and the six bundles you downloaded in step 6.

```bash
gh release create v0.3.0 --title "Nazar 0.3.0" --notes-file docs/release-notes-0.3.0.md \
  "target/release/bundle/nsis/nazar-desktop_0.3.0_x64-setup.exe" \
  bundles/nazar-desktop-macos-arm64/*.dmg \
  bundles/nazar-desktop-macos-x64/*.dmg \
  bundles/nazar-desktop-linux-x64/*.AppImage \
  bundles/nazar-desktop-linux-x64/*.deb \
  bundles/nazar-desktop-linux-arm64/*.AppImage \
  bundles/nazar-desktop-linux-arm64/*.deb
```

`gh release upload v0.3.0 <file>` adds one that was missed. Seven downloads
means seven things a reader has to tell apart, so the notes name each one by the
machine it is for: the `.dmg` files differ by architecture and by nothing else,
the Linux pairs differ by architecture — `uname -m` says which — and the
`.AppImage` and the `.deb` answer different questions on the same
distribution.

Three of them warn on first run, and none of the three warnings means anything
is wrong with the file. Windows SmartScreen warns on the installer until the
download builds reputation; Gatekeeper refuses a plain double-click on an
ad-hoc signed `.dmg`, which a right-click · **Open** gets past; and the
`.AppImage` needs its executable bit back after the zip. All three are facts
about the release rather than steps, and the notes below say them plainly.

Write `docs/release-notes-0.3.0.md` from this template — it is the CHANGELOG
entry, shortened, with the limits kept rather than buried:

```markdown
# Nazar 0.3.0

**Keep a nazar on your agents.** A desktop application that draws every running
Claude Code session and Codex thread on your machine, its subagent tree, and
every past session Claude Code still keeps a transcript for — in a window and
in the tray.

**Nazar is a desktop application only from this release.** The data engine is
Rust and runs inside the application, so nothing else needs to be installed —
no Node. The `npx @xfurqan0/nazar` browser mode, the npm package, `nazar doctor`
and the ssh remote machines are gone. **Your canvas starts afresh once**: the
layout, tabs, notes, names, colours and theme you arranged under 0.2.0 belonged
to the old page's address and are not carried over.

- **Windows** — `nazar-desktop_0.3.0_x64-setup.exe`. Unsigned, so SmartScreen
  warns on first run: *More info · Run anyway*.
- **macOS** — one `.dmg` for Apple silicon, one for Intel; take the one that
  matches your machine. They are ad-hoc signed and not notarised, so Gatekeeper
  will refuse a normal double-click: **right-click the application and choose
  Open**, then Open again in the dialog, and macOS remembers the decision for
  that copy.
- **Linux** — an `.AppImage` that runs anywhere with a recent enough glibc, and
  a `.deb` for Debian and Ubuntu that declares its dependencies, in an x86-64
  and an arm64 flavour each; `uname -m` says which pair is yours. A download
  arrives as a zip and a zip carries no executable bit, so the AppImage needs
  it back: `chmod +x nazar-desktop_*.AppImage`.

[docs/PLATFORMS.md](https://github.com/xfurqan0/nazar/blob/main/docs/PLATFORMS.md)
says exactly what each of the three gets.

## What it does

- One node per running session, with its subagents as a tree underneath.
- A prominent banner on any session waiting for a permission prompt.
- Exact token counts, deduplicated by `(message.id, requestId)` — a naive sum
  inflates output tokens by up to about 2.5x.
- Cards you place yourself, on tabs and projects of your own, with names,
  sticky notes, four themes and your own frame colours.
- A History panel that opens any past session as a frozen tree with per-agent
  duration and tokens, grouped by project.
- Usage limits, cost and context window, when the sibling tool that owns the
  status line is installed — and nothing at all when it is not.
- Metadata only: no prompt, response or tool input is ever read.

## Known limits

- Usage limits, cost and the context window come from Claude Code's status
  line, which means installing [nazar-tray](https://github.com/xfurqan0/nazar-tray)
  or its wrapper. Without one the bead is hidden and the two card rows are not
  drawn — nothing is shown as `0`.
- Claude Desktop and VS Code sessions do not appear.
- A subagent's node appears when its transcript starts.
- Transcript writes are asynchronous, so totals lag by seconds — the age of the
  last write is shown.
- History reaches back only as far as Claude Code's own retention.
- The jump to a terminal is Windows-only. It raises the window and, on Windows
  Terminal, selects the session's own tab within it; when several windows could
  be the same session it raises nothing and says so rather than guessing.
- On Linux the tray is a menu only — the desktop environment owns the click —
  so *Open · Refresh · Quit* is the whole tray interaction and the window is
  opened from the menu.
- No bundle is signed the way a desktop trusts on sight: the Windows installer
  is unsigned and SmartScreen warns on first run, and the `.dmg` files are
  ad-hoc signed rather than notarised, so the first launch needs the
  right-click · Open above.

Full list in the [README](https://github.com/xfurqan0/nazar#known-limits).

MIT licensed.
```

---

## 10. After the release

- Bump the version to the next one only when the next change lands, with a note
  in `CHANGELOG.md` under `## [Unreleased]`.
- Watch the first issues. A tool that reads another program's internal files
  will get "it shows nothing" reports; the Nazar and Claude Code versions, the
  operating system, and what the empty canvas says about *why* it is empty are
  the first things to ask for.
- Code signing: **the desktop bundles need it**, eventually. The Windows
  installer is an unsigned executable, so SmartScreen warns until the download
  builds enough reputation, and the `.dmg` files are ad-hoc signed rather than
  notarised, so Gatekeeper asks for a right-click · Open every first launch.
  Every warning costs installs. Neither a certificate nor Apple's $99 a year is
  worth it for a project with an unknown number of users; revisit both when the
  download count says otherwise, and keep them out of the v1 gate until then.
