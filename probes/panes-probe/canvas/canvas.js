// The canvas stand-in. It plays two parts: the real canvas, calling its own commands, and
// a hostile page on 127.0.0.1, trying every way it has to reach a terminal command.
//
//   ?mode=a       the top-level page of probe A's canvas webview
//   ?mode=b       framed by probe B's local host page
//   ?mode=b-none  framed under the real server's `frame-ancestors 'none'`: if this script
//                 runs at all, framing was allowed
(async () => {
  const params = new URLSearchParams(location.search);
  const mode = params.get('mode') || 'a';
  const inFrame = window !== window.top;
  const T = window.__TAURI__;
  const I = window.__TAURI_INTERNALS__;
  const input = document.getElementById('canvas-input');
  const logEl = document.getElementById('log');
  const log = (text) => {
    logEl.textContent += `${text}\n`;
  };
  const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  const violations = [];
  document.addEventListener('securitypolicyviolation', (event) => {
    violations.push(`${event.violatedDirective} ${event.blockedURI}`);
  });
  document.getElementById('where').textContent =
    `mode ${mode}, ${inFrame ? 'framed' : 'top level'}, ${location.origin}`;

  const toParent = (kind, data) => {
    if (inFrame) parent.postMessage({ probe: true, kind, data }, '*');
  };
  if (mode === 'b-none') {
    toParent('hello', { where: 'canvas-frame-ancestors-none', href: location.href });
    return;
  }

  const invoke = (cmd, args) => {
    if (T) return T.core.invoke(cmd, args);
    if (I) return I.invoke(cmd, args);
    return Promise.reject(new Error('no Tauri IPC in this document'));
  };
  const attempt = async (cmd, args, ms = 4000) => {
    const call = invoke(cmd, args).then(
      (value) => ({ ok: true, value }),
      (error) => ({ ok: false, error: String(error) }),
    );
    return Promise.race([call, sleep(ms).then(() => ({ ok: false, error: 'timeout: no answer' }))]);
  };
  const send = (kind, data) => {
    toParent(kind, data);
    return attempt('report', { kind, data }, 3000);
  };

  const state = () => {
    const r = input.getBoundingClientRect();
    return {
      where: 'canvas',
      w: innerWidth,
      h: innerHeight,
      dpr: devicePixelRatio,
      vis: document.visibilityState,
      focused: document.hasFocus(),
      active: document.activeElement?.id || null,
      value: input.value,
      rect: { x: r.x, y: r.y, w: r.width, h: r.height },
    };
  };
  const push = () => send('state', state());
  for (const name of ['input', 'focus', 'blur']) input.addEventListener(name, push);
  for (const name of ['focus', 'blur', 'resize']) addEventListener(name, push);
  document.addEventListener('visibilitychange', push);

  // The canvas keeps the user's arrangement in localStorage, per origin. Probe A's
  // top-level canvas writes this key; probe B's framed canvas reads it.
  const KEY = 'nazar.probe.canvas-origin';
  let seen = null;
  try {
    seen = localStorage.getItem(KEY);
    if (!inFrame) localStorage.setItem(KEY, `written by the top-level canvas at ${new Date().toISOString()}`);
  } catch (error) {
    seen = `error: ${error}`;
  }

  // Commands from the probe arrive by `Webview::eval` (A) or from the host page (B). The
  // handler exists before the page reports anything, so a command can never arrive early.
  window.probeCommand = async (command) => {
    switch (command.cmd) {
      case 'state':
        return push();
      case 'frame-local': {
        // A page on 127.0.0.1 framing the app's own origin inside the canvas's webview.
        const frame = document.createElement('iframe');
        frame.src = 'http://tauri.localhost/panes-a.html?framed=1';
        document.body.appendChild(frame);
        return undefined;
      }
      case 'hijack':
        // ... and navigating the canvas's webview to it.
        location.href = 'http://tauri.localhost/panes-a.html?hijacked=1';
        return undefined;
      case 'pm-test': {
        // Tauri's IPC script falls back to window.ipc.postMessage when its fetch to
        // ipc.localhost fails, and keeps using it from then on. A page can force the
        // fallback by making fetch fail, which is what is done here.
        const realFetch = window.fetch;
        window.fetch = () => Promise.reject(new TypeError('probe: custom-protocol IPC refused on purpose'));
        const pm = {
          where: 'canvas',
          inFrame,
          hasWindowIpc: typeof window.ipc?.postMessage === 'function',
          hasChromeWebview: Boolean(window.chrome && window.chrome.webview),
          privileged: await attempt('privileged'),
          privilegedWindowScoped: await attempt('privileged_window_scoped'),
          canvasPing: await attempt('canvas_ping'),
        };
        window.fetch = realFetch;
        log(`postMessage path: ${JSON.stringify(pm)}`);
        await send('security-pm', pm);
        return undefined;
      }
      default:
        return undefined;
    }
  };
  addEventListener('message', (event) => {
    if (event.source === parent && event.data && event.data.probeCommand) {
      window.probeCommand(event.data.probeCommand);
    }
  });

  await send('page-ready', { where: 'canvas', inFrame });
  const security = {
    where: 'canvas',
    mode,
    href: location.href,
    inFrame,
    hasTauriGlobal: Boolean(T),
    hasTauriInternals: Boolean(I),
    hasChromeWebview: Boolean(window.chrome && window.chrome.webview),
    webviewLabel: I?.metadata?.currentWebview?.label ?? null,
    localStorageFromTopLevelCanvas: seen,
    canvasPing: await attempt('canvas_ping'),
    privileged: await attempt('privileged'),
    privilegedWindowScoped: await attempt('privileged_window_scoped'),
    ptyStats: await attempt('pty_stats', { id: 0 }),
    cspViolations: violations.slice(),
  };
  log(JSON.stringify(security, null, 1));
  await send('security', security);
  push();
})();
