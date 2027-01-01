import { findHitPosition } from './findAnchor';
import { findScale, type FindOverlayRect, type FindPoint } from './findDom';

// An interrupted smooth jump to the end can leave one positive compositor
// delta in the first scroll event, even after an instant scroll in Chromium.
// Only that event may consume it. The frame callback only retires the guard.
function guardInterruptedJump(scroller: HTMLElement, sameView: () => boolean) {
  const doc = scroller.ownerDocument;
  if (doc.hidden || doc.getSelection()?.isCollapsed === false) return;
  const top = scroller.scrollTop;
  const focus = doc.activeElement;
  const controller = new AbortController();
  const retire = () => controller.abort();
  const options = { signal: controller.signal, capture: true, passive: true };
  for (const name of ['wheel', 'touchstart', 'pointerdown', 'keydown', 'selectionchange', 'visibilitychange']) {
    doc.addEventListener(name, retire, options);
  }
  window.addEventListener('blur', retire, options);
  scroller.addEventListener('scroll', event => {
    if (event.target !== scroller) return;
    retire();
    if (scroller.scrollTop > top && sameView() && doc.activeElement === focus &&
        doc.getSelection()?.isCollapsed !== false) scroller.scrollTop = top;
  }, options);
  requestAnimationFrame(retire);
}

/** WebKit can drop a smooth scroll as a preview closes or the panel resizes.
 * Reveal clipped hits immediately. Only animate centering a visible hit.
 * A confirmed immediate destination can retire a pending end pin even
 * when Find interrupted the trip before its first frame.
 * Do not schedule a retry that could outlive the query or move a reader. */
export function centerFindHit(
  scroller: HTMLElement, hit: Pick<FindOverlayRect, 'top' | 'height'>, height: number,
  immediate: boolean, current: () => boolean, interruptedLatest = false,
) {
  if (!scroller.isConnected || !current() || height <= 0 || scroller.clientHeight !== height) return false;
  const from = scroller.scrollTop;
  const size = scroller.scrollHeight;
  const target = Math.min(Math.max(0, size - height), Math.max(0, hit.top + hit.height / 2 - height / 2));
  const visible = hit.top >= from && hit.top + hit.height <= from + height;
  const aligned = Math.abs(target - from) < 1;
  const animate = !immediate && visible && !(interruptedLatest && aligned);
  try {
    scroller.scrollTo({ top: target, behavior: animate ? 'smooth' : 'instant' });
    if (animate || (aligned && !interruptedLatest)) return false;
  } catch {
    // A missing or unsupported scrollTo can still use the property.
  }
  const sameView = () => scroller.isConnected && current() &&
    scroller.clientHeight === height && scroller.scrollHeight === size;
  if (!aligned && scroller.scrollTop === from && sameView()) scroller.scrollTop = target;
  const reached = sameView() && (scroller.scrollTop !== from || interruptedLatest) &&
    Math.abs(scroller.scrollTop - target) < 1;
  if (reached && interruptedLatest) guardInterruptedJump(scroller, sameView);
  return reached;
}

/** A short-lived layout measurement. Hold the exact displayed nodes across
 * one Find transition, never a message index or a path to look up later. */
export interface FindPosition {
  scroller: HTMLElement;
  turn: HTMLElement;
  turnId: string;
  section: HTMLElement;
  offset: number;
  probe: number;
  height: number;
  pinned: boolean;
}

/** Hold the exact measured endpoints. Never resolve a second result by
 * ordinal or by its spelling after the user has acted on this one. */
export function findResultRange(scroller: HTMLElement, start?: FindPoint, end?: FindPoint) {
  const doc = scroller.ownerDocument;
  if (!start || !end || !scroller.isConnected || doc.getSelection()?.isCollapsed === false) return null;
  const section = start.node.parentElement?.closest<HTMLElement>('.turn-request-row, .turn-response');
  const turn = section?.parentElement;
  const turnId = turn?.dataset.turnId;
  if (!section || !turn || !turnId || !turn.matches('article') ||
      turn.parentElement !== scroller.querySelector(':scope > .transcript-content > .turns')) return null;
  const prompt = section.matches('.turn-request-row');
  if (!section.contains(end.node) ||
      !Number.isSafeInteger(start.offset) || start.offset < 0 || start.offset >= start.node.length ||
      !Number.isSafeInteger(end.offset) || end.offset < 1 || end.offset > end.node.length) return null;
  const range = doc.createRange();
  range.setStart(start.node, start.offset);
  range.setEnd(end.node, end.offset);
  const current = () => scroller.isConnected && scroller.contains(turn) &&
    turn.dataset.turnId === turnId && section.parentElement === turn &&
    !section.closest('[inert], [hidden], [aria-hidden="true"]') && doc.getSelection()?.isCollapsed !== false;
  // The live range also catches a text replacement inside a reused node.
  const sameRange = () => !range.collapsed && range.startContainer === start.node &&
    range.startOffset === start.offset && range.endContainer === end.node && range.endOffset === end.offset;
  return { turnId, section, prompt, range, current, sameRange };
}

/** Only the exact visible result is eligible for keyboard handoff. */
export function findDestination(scroller: HTMLElement, start?: FindPoint, end?: FindPoint) {
  const hit = findResultRange(scroller, start, end);
  if (!hit || !start) return null;
  const { turnId, section, prompt, range } = hit;
  const doc = scroller.ownerDocument;
  const visible = () => {
    if (!hit.sameRange()) return false;
    const clip = start.node.parentElement?.closest('.md-body table, .md-body pre');
    const bar = scroller.previousElementSibling;
    return findHitPosition(range.getClientRects?.(), scroller.getBoundingClientRect(),
      clip?.getBoundingClientRect(), bar?.matches('.find-bar') ? bar.getBoundingClientRect() : undefined) === 'visible';
  };
  if (!visible()) return null;
  return {
    turnId, prompt,
    focus(position: string) {
      if (!hit.current()) return false;
      // Closing Find may fold this exact prompt or retire its expanded text.
      const view = scroller.getBoundingClientRect();
      const box = section.getBoundingClientRect();
      if (box.bottom <= view.top || box.top >= view.bottom ||
          (!visible() && !(prompt && section.querySelector('.turn-bubble-text.is-folded')))) return false;

      // Let the browser handle Tab in both directions. An empty heading
      // beside the hit skips earlier links in long Markdown without splitting
      // text, selecting a range, or making any action itself the destination.
      const heading = doc.createElement('span');
      heading.className = 'sr-only';
      heading.tabIndex = -1;
      heading.dataset.findFocus = String(scroller.scrollTop);
      heading.setAttribute('role', 'heading');
      heading.setAttribute('aria-level', '3');
      heading.setAttribute('aria-label', (prompt ? 'Prompt' : 'Reply') + ' · ' + position);
      const parent = start.node.parentElement;
      if (!prompt && parent?.closest('.md-body') && !parent.closest('[data-md-mermaid]')) {
        const control = parent.closest('a, button, summary, pre, [tabindex]');
        (control && section.contains(control) ? control : start.node).before(heading);
      } else {
        section.prepend(heading);
      }
      heading.addEventListener('blur', () => heading.remove(), { once: true });
      heading.focus({ preventScroll: true });
      if (doc.activeElement === heading) return true;
      heading.remove();
      return false;
    },
  };
}

function viewport(scroller: HTMLElement) {
  const bounds = scroller.getBoundingClientRect();
  const scale = findScale(scroller, bounds);
  return { top: bounds.top, scale, height: scroller.clientHeight };
}

/** Prefer the active hit only if the reader can still see it. After a
 * manual scroll, use the first readable lines of the current turn. */
export function captureFindPosition(
  scroller: HTMLElement | null, followLatest: boolean, hit?: FindOverlayRect,
): FindPosition | null {
  if (!scroller?.isConnected || !scroller.clientHeight) return null;
  const distance = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight;
  const pinned = distance <= (followLatest ? 56 : 1);
  const turns = scroller.querySelector(':scope > .transcript-content > .turns')?.children;
  if (!turns?.length) return null;
  const view = viewport(scroller);
  const center = hit ? hit.top + hit.height / 2 - scroller.scrollTop : -1;
  const probe = center >= 0 && center < view.height ? center : Math.min(24, view.height / 2);
  const line = view.top + probe * view.scale;
  let low = 0;
  let high = turns.length;
  while (low < high) {
    const mid = (low + high) >>> 1;
    if (turns[mid]!.getBoundingClientRect().bottom <= line) low = mid + 1;
    else high = mid;
  }
  const turn = turns.item(low);
  if (!(turn instanceof HTMLElement) || !turn.dataset.turnId) return null;
  // The reply can move when its own prompt unfolds, as well as when
  // earlier prompts do. Anchor the section the reader is actually on.
  const reply = turn.querySelector<HTMLElement>(':scope > .turn-response');
  const section = reply && reply.getBoundingClientRect().top <= line
    ? reply : turn.querySelector<HTMLElement>(':scope > .turn-request-row') ?? turn;
  const box = section.getBoundingClientRect();
  if (box.height <= 0 || box.top >= view.top + view.height * view.scale) return null;
  return {
    scroller, section, turn, turnId: turn.dataset.turnId, probe, pinned,
    offset: (box.top - view.top) / view.scale, height: box.height / view.scale,
  };
}

/** Apply the absolute desired position once, allowing native scroll
 * anchoring to have already compensated for some or all of the change. */
export function restoreFindPosition(scroller: HTMLElement | null, position: FindPosition) {
  const { turn, turnId, section, offset, probe, height } = position;
  if (scroller !== position.scroller || !scroller.isConnected || !scroller.clientHeight ||
      !scroller.contains(turn) || turn.dataset.turnId !== turnId || !turn.contains(section)) return false;
  const view = viewport(scroller);
  const box = section.getBoundingClientRect();
  if (box.height <= 0) return false;
  const current = (box.top - view.top) / view.scale;
  const size = box.height / view.scale;
  // The line itself may have folded away. Keep its prompt and Read more
  // control in view instead of landing on a later message.
  const hidden = size < height - 1 && offset + size <= probe;
  const desired = hidden ? Math.min(16, view.height / 4) : offset;
  // WebKit can emit a scroll event before ResizeObserver notices the
  // taller transcript. Preserve an existing end pin in this same layout.
  const max = Math.max(0, scroller.scrollHeight - view.height);
  const top = position.pinned ? max : Math.max(0, Math.min(max, scroller.scrollTop + current - desired));
  if (Math.abs(top - scroller.scrollTop) > 0.5) {
    scroller.scrollTop = top;
    // WebKit can round both scrollTop and the resulting device pixel down.
    // Correct a residual once so successive open/close cycles don't drift.
    if (top > 0 && top < max) {
      const residual = (section.getBoundingClientRect().top - view.top) - desired * view.scale;
      // Resolve the physical line first. Rounding its fractional CSS
      // distance directly can overshoot by a full pixel when zoomed out.
      if (Math.abs(residual) > 0.5) scroller.scrollTop = top + Math.round(Math.round(residual) / view.scale);
    }
  }
  return true;
}
