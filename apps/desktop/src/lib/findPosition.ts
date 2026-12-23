import { findScale, type FindOverlayRect } from './findDom';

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
