// Helpers every local probe page uses. The canvas stand-in (../canvas/canvas.js) is served
// from another origin and carries its own copy of the few it needs.

export const tauri = window.__TAURI__;
export const internals = window.__TAURI_INTERNALS__;

export const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export const frames = (n = 1) =>
  new Promise((resolve) => {
    const step = (left) => (left <= 0 ? resolve() : requestAnimationFrame(() => step(left - 1)));
    step(n);
  });

export const invoke = (cmd, args) => tauri.core.invoke(cmd, args);

/** A command's outcome as data: granted, refused, or never answered. */
export async function attempt(cmd, args, ms = 4000) {
  let timer;
  const timeout = new Promise((resolve) => {
    timer = setTimeout(() => resolve({ ok: false, error: 'timeout: no answer' }), ms);
  });
  const call = invoke(cmd, args).then(
    (value) => ({ ok: true, value }),
    (error) => ({ ok: false, error: String(error) }),
  );
  const outcome = await Promise.race([call, timeout]);
  clearTimeout(timer);
  return outcome;
}

export const report = (kind, data) => invoke('report', { kind, data }).catch(() => {});

export const label = () => internals?.metadata?.currentWebview?.label ?? null;

export const violations = [];
document.addEventListener('securitypolicyviolation', (event) => {
  violations.push(`${event.violatedDirective} ${event.blockedURI}`);
});

/** What the focus and layout tests read: sizes, focus, the input's value and rectangle. */
export function stateOf(where, input, extra = {}) {
  const r = input.getBoundingClientRect();
  return {
    where,
    w: innerWidth,
    h: innerHeight,
    dpr: devicePixelRatio,
    vis: document.visibilityState,
    focused: document.hasFocus(),
    active: document.activeElement?.id || null,
    value: input.value,
    rect: { x: r.x, y: r.y, w: r.width, h: r.height },
    ...extra,
  };
}

/** Push the page's state on every change the tests care about. Returns the pusher. */
export function watchState(where, input, extra = () => ({})) {
  const push = () => report('state', stateOf(where, input, extra()));
  for (const name of ['input', 'focus', 'blur']) input.addEventListener(name, push);
  for (const name of ['focus', 'blur', 'resize']) addEventListener(name, push);
  document.addEventListener('visibilitychange', push);
  return push;
}
