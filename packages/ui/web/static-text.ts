/**
 * The words written into `index.html` by key (N-WP13, N-WP15).
 *
 * 1. **The static words.** Every visible string in the markup is an attribute
 *    naming a key of `packages/ui/strings.json`, and {@link applyStatic} walks
 *    them once before the first frame. The markup carries no sentence of its
 *    own, so every word on the page is in one file and `strings.test.ts` can
 *    check each key the page names exists.
 * 2. **Sentences with something inside them.** *Nazar 0.1.0 — empty canvas? Run
 *    `nazar doctor` in a terminal* has a version number and a `<code>` in the
 *    middle of it, so the template keeps its `{slot}` placeholders and
 *    {@link applyStatic} interleaves the real elements.
 * 3. **The tab title** (N-WP15): the tagline.
 */
import { t } from '../src/strings.ts';
import { clear, setText } from './dom.ts';

/** Text content. */
const TEXT = 'data-nz-t';
/** A `title` attribute. */
const TITLE = 'data-nz-title';
/** An `aria-label`. */
const LABEL = 'data-nz-label';
/** A template with `{slot}` holes, filled by the element's own children. */
const RICH = 'data-nz-rich';
/** Which hole a child fills. */
const SLOT = 'data-nz-slot';
/** The product's own name. */
const BRAND = 'Nazar';

/**
 * The slot elements of a rich line, kept from the first pass: the version number
 * `app.ts` writes into one of them has to survive the line being written again.
 */
const slots = new WeakMap<Element, ReadonlyMap<string, Element>>();

/** Remember (or recall) the slot children of a rich element. */
function slotsOf(element: Element): ReadonlyMap<string, Element> {
  const known = slots.get(element);
  if (known !== undefined) return known;
  const found = new Map<string, Element>();
  for (const child of element.querySelectorAll(`[${SLOT}]`)) {
    const name = child.getAttribute(SLOT);
    if (name !== null) found.set(name, child);
  }
  slots.set(element, found);
  return found;
}

/**
 * Rebuild one rich line from its template. `{version}` and `{command}` are
 * replaced by the elements that carry those slot names; a placeholder whose
 * element is missing is left as written, the rule `interpolate` follows.
 */
function fillRich(element: Element, template: string): void {
  const parts = slotsOf(element);
  const pieces = template.split(/(\{\w+\})/g);
  clear(element);
  for (const piece of pieces) {
    if (piece.length === 0) continue;
    const name = /^\{(\w+)\}$/.exec(piece)?.[1];
    const slot = name === undefined ? undefined : parts.get(name);
    if (slot !== undefined) element.append(slot);
    else element.append(document.createTextNode(piece));
  }
}

/**
 * N-WP-L7: point one rich line at a different template, and paint it now. The
 * About line about double-clicking a card says why the jump is off on Wayland
 * instead, which only the shell knows.
 */
export function setRichKey(element: Element, key: string): void {
  element.setAttribute(RICH, key);
  fillRich(element, t(key));
}

/** Write every static string in a tree. Called once, before the first frame. */
export function applyStatic(root: ParentNode = document): void {
  for (const element of root.querySelectorAll(`[${TEXT}]`)) {
    const key = element.getAttribute(TEXT);
    if (key !== null) setText(element, t(key));
  }
  for (const element of root.querySelectorAll(`[${RICH}]`)) {
    const key = element.getAttribute(RICH);
    if (key !== null) fillRich(element, t(key));
  }
  for (const element of root.querySelectorAll(`[${TITLE}]`)) {
    const key = element.getAttribute(TITLE);
    if (key !== null) element.setAttribute('title', t(key));
  }
  for (const element of root.querySelectorAll(`[${LABEL}]`)) {
    const key = element.getAttribute(LABEL);
    if (key !== null) element.setAttribute('aria-label', t(key));
  }
  // N-WP15: the tab title, which is where the tagline went when it came off the top bar.
  document.title = `${BRAND} — ${t('bar.tagline')}`;
}
