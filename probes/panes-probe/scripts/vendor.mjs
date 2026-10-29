// Copies the three built xterm.js files the probe pages load into `web/vendor/`.
//
// The pages are plain scripts with no bundler: xterm.js ships a UMD build that sets
// `globalThis.Terminal`, and the WebGL addon one that sets `globalThis.WebglAddon`. The
// folder is gitignored; `npm ci && npm run vendor` recreates it.
import { copyFileSync, mkdirSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const target = join(root, 'web', 'vendor');
mkdirSync(target, { recursive: true });

const files = [
  ['node_modules/@xterm/xterm/lib/xterm.js', 'xterm.js'],
  ['node_modules/@xterm/xterm/css/xterm.css', 'xterm.css'],
  ['node_modules/@xterm/addon-webgl/lib/addon-webgl.js', 'addon-webgl.js'],
];
for (const [from, to] of files) {
  copyFileSync(join(root, from), join(target, to));
  console.log(`web/vendor/${to}`);
}
