// Both pickers use a single 36px line per option and 6px of list
// padding. Work in local CSS pixels so interface zoom scales each jump.
export const PROMPT_HEIGHT = 36;
export const PROMPT_WINDOW_THRESHOLD = 96;
const PADDING = 6;
const EXTRA = 6;

export function promptTop(scrollTop: number) {
  return Math.max(0, Math.floor((scrollTop - PADDING) / PROMPT_HEIGHT));
}

export function promptViewport(scrollTop: number, height: number) {
  const top = Math.max(0, scrollTop);
  const first = Math.max(0, promptTop(top) - EXTRA);
  const end = Math.max(1, Math.ceil((top + height - PADDING) / PROMPT_HEIGHT)) + EXTRA;
  return { first, end };
}

export function promptPage(index: number, count: number, height: number, direction: -1 | 1) {
  const step = Math.max(1, Math.floor((height - 2 * PADDING) / PROMPT_HEIGHT) - 1);
  return Math.max(0, Math.min(count - 1, index + direction * step));
}

/** The active descendant must stay mounted even when scrolling with a
 * pointer. Pin that one option without widening the intervening range. */
export function promptIndices(count: number, active: number, viewport: ReturnType<typeof promptViewport> | null) {
  const first = viewport?.first ?? 0;
  const end = Math.min(count, viewport?.end ?? count);
  const indices: number[] = [];
  if (active < first && active >= 0 && active < count) indices.push(active);
  for (let i = first; i < end; i++) indices.push(i);
  if (active >= end && active < count) indices.push(active);
  return indices;
}
