// Probe B's host: the app's own page, framing the canvas served on 127.0.0.1.
//
// Everything the frame reports is relayed to the shell over postMessage as well, marked
// `via`, because whether the frame can reach Tauri's IPC by itself is one of the questions.
import { attempt, invoke, label, report, stateOf, violations } from './shared.js';

const info = await invoke('probe_info');
const origin = `http://127.0.0.1:${info.port}`;
const input = document.getElementById('host-input');
const frame = document.getElementById('canvas-frame');
const none = document.getElementById('none-frame');
const log = (text) => {
  document.getElementById('log').textContent += `${text}\n`;
};

let layout = 'split';
const extra = () => {
  const r = frame.getBoundingClientRect();
  return { layout, frame: { x: r.x, y: r.y, w: r.width, h: r.height } };
};
const push = () => report('state', stateOf('host', input, extra()));
for (const name of ['input', 'focus', 'blur']) input.addEventListener(name, push);
for (const name of ['focus', 'blur', 'resize']) addEventListener(name, push);

let noneHello = null;
addEventListener('message', (event) => {
  if (event.origin !== origin || !event.data || !event.data.probe) return;
  const { kind, data } = event.data;
  if (kind === 'hello') {
    noneHello = data;
    return;
  }
  report(kind, { ...data, via: 'postMessage relay through the host page' });
});

frame.src = `${origin}/canvas.html?mode=b&fa=app`;
none.src = `${origin}/canvas.html?mode=b-none&fa=none`;

await report('page-ready', { where: 'host' });
const security = {
  where: 'host',
  webviewLabel: label(),
  href: location.href,
  privileged: await attempt('privileged'),
  ptyStats: await attempt('pty_stats', { id: 0 }),
  canvasPing: await attempt('canvas_ping'),
  cspViolations: violations.slice(),
};
log(JSON.stringify(security, null, 1));
await report('security', security);
push();

setTimeout(() => {
  report('frame-none', {
    frameRan: noneHello !== null,
    hello: noneHello,
    waitedMs: 5000,
    note: "the stand-in sends the real server's frame-ancestors 'none' on this request",
  });
}, 5000);

window.probeCommand = (command) => {
  if (command.cmd === 'layout') {
    layout = command.layout;
    document.body.className = `host ${layout}`;
    requestAnimationFrame(() =>
      requestAnimationFrame(() => {
        push();
        frame.contentWindow?.postMessage({ probeCommand: { cmd: 'state' } }, origin);
      }),
    );
    return;
  }
  frame.contentWindow?.postMessage({ probeCommand: command }, origin);
};
