import { WORKSPACE_DOCK_OVERLAY_BREAKPOINT } from './workspaceDock';

export const DOCK_DIVIDER_HEIGHT = 30;
export const DEFAULT_TOP_SHARE = 0.56;
const MIN_TOP = 224;
const MIN_INSPECTOR = 152;
const MIN_SOURCE = 210;

export function splitSpace(viewport: number, height: number, source = false) {
  const available = Math.floor(height) - DOCK_DIVIDER_HEIGHT;
  const minimum = source ? MIN_SOURCE : MIN_INSPECTOR;
  // Allow at least two ordinary keyboard steps, even at maximum app zoom.
  if (!Number.isFinite(viewport) || viewport <= WORKSPACE_DOCK_OVERLAY_BREAKPOINT ||
      !Number.isFinite(available) || available < MIN_TOP + minimum + 48) return null;
  return { min: MIN_TOP, max: available - minimum, available };
}

export type SplitSpace = NonNullable<ReturnType<typeof splitSpace>>;
export function topPixels(space: SplitSpace, requested: number) {
  const value = Number.isFinite(requested) ? requested : DEFAULT_TOP_SHARE * space.available;
  return Math.min(space.max, Math.max(space.min, Math.round(value)));
}

export function moveDivider(space: SplitSpace, top: number, from: number, to: number, scale: number) {
  if (![from, to, scale].every(Number.isFinite) || scale <= 0) return top;
  return topPixels(space, top + (to - from) / scale);
}

export function stepDivider(space: SplitSpace, top: number, key: string, large: boolean) {
  const amount = large ? 64 : 24;
  switch (key) {
    case 'Home': return space.min;
    case 'End': return space.max;
    case 'ArrowUp': return topPixels(space, top - amount);
    case 'ArrowDown': return topPixels(space, top + amount);
    case 'Enter': return topPixels(space, DEFAULT_TOP_SHARE * space.available);
    default: return null;
  }
}
