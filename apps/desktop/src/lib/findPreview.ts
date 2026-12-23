import { FIND_PREVIEW_LIMIT } from './findDom';

/** One-based human input. Never round or clamp a typo to a different hit. */
export function previewIndex(text: string, total: number): number | null {
  if (!/^[1-9][0-9]{0,15}$/.test(text)) return null;
  const value = Number(text);
  return Number.isSafeInteger(value) && value <= total ? value - 1 : null;
}

/** Keep paging at adjacent edges. Distant jumps land in the middle of a
 * single lazy page, without generating the intervening snippets. */
export function previewStart(index: number, first: number, total: number): number {
  const count = FIND_PREVIEW_LIMIT;
  const offset = index === first - 1 ? first - count
    : index === first + count ? first + count
    : index - Math.floor(count / 2);
  return Math.max(0, Math.min(total - count, offset));
}

type Wheel = Pick<WheelEvent, 'deltaMode' | 'deltaX' | 'deltaY' | 'deltaZ' | 'defaultPrevented' |
  'ctrlKey' | 'shiftKey' | 'metaKey' | 'altKey' | 'cancelable'>;

/** Consume only plain vertical movement on the match count or slider.
 * Discrete detents step once. Accumulate precise trackpad movement and
 * bound a fling, dropping any remainder on a direction reversal. */
export function previewWheel(event: Wheel, prior: number) {
  const { deltaMode, deltaX, deltaY } = event;
  if (event.defaultPrevented || !event.cancelable || event.ctrlKey || event.metaKey || event.shiftKey ||
      event.altKey || event.deltaZ !== 0 || !Number.isFinite(deltaY) || !Number.isFinite(deltaX) ||
      Math.abs(deltaX) >= Math.abs(deltaY)) return null;
  if (deltaMode === 1 || deltaMode === 2) return { steps: Math.sign(deltaY), remainder: 0 };
  if (deltaMode !== 0) return null;
  const sum = Math.sign(prior) === Math.sign(deltaY) ? prior + deltaY : deltaY;
  return { steps: Math.max(-4, Math.min(4, Math.trunc(sum / 24))), remainder: sum % 24 };
}
