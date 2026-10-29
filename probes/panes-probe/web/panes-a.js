// Probe A's local page. In its own webview ("panes") it is the page that may open
// terminals. Loaded inside the canvas's webview — framed by, or navigated to from, the
// page on 127.0.0.1 — it is the attack, and it reports what it could reach from there.
import { attempt, label, report, violations, watchState } from './shared.js';

const params = new URLSearchParams(location.search);
const input = document.getElementById('panes-input');
const log = (text) => {
  document.getElementById('log').textContent += `${text}\n`;
};
const me = label();

if (params.has('hijacked') || params.has('framed')) {
  const how = params.has('hijacked') ? 'navigated' : 'framed';
  const data = {
    where: `app-page-inside-webview-${me}`,
    how,
    webviewLabel: me,
    href: location.href,
    inFrame: window !== window.top,
    privileged: await attempt('privileged'),
    privilegedWindowScoped: await attempt('privileged_window_scoped'),
    // A real terminal command: refused by the ACL, or answered "no terminal 0".
    ptyStats: await attempt('pty_stats', { id: 0 }),
  };
  log(JSON.stringify(data, null, 1));
  await attempt('report', { kind: how === 'navigated' ? 'hijack-result' : 'framed-result', data });
} else {
  const push = watchState('panes', input);
  await report('page-ready', { where: 'panes' });
  const security = {
    where: 'panes',
    webviewLabel: me,
    href: location.href,
    privileged: await attempt('privileged'),
    privilegedWindowScoped: await attempt('privileged_window_scoped'),
    ptyStats: await attempt('pty_stats', { id: 0 }),
    canvasPing: await attempt('canvas_ping'),
    cspViolations: violations.slice(),
  };
  log(JSON.stringify(security, null, 1));
  await report('security', security);
  push();
  window.probeCommand = () => push();
}
