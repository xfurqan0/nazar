/**
 * Serve the built canvas for a script that drives it in a browser: the screenshots, the
 * tour and `test/canvas-boot.test.ts`. **Development only**: the application shows the
 * canvas as its own page and serves nothing.
 *
 * The canvas is static files (`packages/ui/dist/web/`), and every script that loads it
 * outside the application loads it in demo mode (`?demo=1`), where it draws synthetic
 * fixtures and asks nobody for data — or, in the boot test, with a stand-in for the
 * application's commands installed into the page. So this is a static file server and
 * nothing more: 127.0.0.1 only, GET and HEAD only, files under the one directory only, the
 * page's own policy carried as a header too.
 */
import { createServer } from 'node:http';
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

/** Where `packages/ui/build.mjs` writes the canvas. */
export const CANVAS_DIR = path.join(REPO, 'packages', 'ui', 'dist', 'web');

const TYPES = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.wav': 'audio/wav',
  '.json': 'application/json; charset=utf-8',
};

/**
 * Serve `dir` on 127.0.0.1:`port`. Answers `{ origin, close() }`; `child.kill()` is the same
 * close, for the callers that used to start a server process.
 */
export async function serveCanvas(port, dir = CANVAS_DIR) {
  const root = path.resolve(dir);
  const server = createServer(async (request, response) => {
    if (request.method !== 'GET' && request.method !== 'HEAD') {
      response.writeHead(405, { Allow: 'GET, HEAD' }).end();
      return;
    }
    let pathname;
    try {
      pathname = decodeURIComponent(new URL(request.url ?? '/', 'http://127.0.0.1').pathname);
    } catch {
      response.writeHead(404).end();
      return;
    }
    if (pathname.includes('\0')) {
      response.writeHead(404).end();
      return;
    }
    const file = path.resolve(root, `.${pathname === '/' ? '/index.html' : pathname}`);
    if (file !== root && !file.startsWith(`${root}${path.sep}`)) {
      response.writeHead(404).end();
      return;
    }
    try {
      const body = await readFile(file);
      response.writeHead(200, {
        'Content-Type': TYPES[path.extname(file)] ?? 'application/octet-stream',
        'Cache-Control': 'no-store',
        'X-Content-Type-Options': 'nosniff',
      });
      response.end(request.method === 'HEAD' ? undefined : body);
    } catch {
      response.writeHead(404).end();
    }
  });
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(port, '127.0.0.1', resolve);
  });
  const close = () => new Promise((resolve) => server.close(() => resolve(undefined)));
  return { origin: `http://127.0.0.1:${port}`, close, child: { kill: () => void close() } };
}
