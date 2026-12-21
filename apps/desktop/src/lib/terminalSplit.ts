/** Stable tab keys, independent of strip order, PTY IDs and shell restarts. */
export type TerminalSplit = readonly [number, number];

export function peerTerminal(pair: TerminalSplit | null, key: number): number | null {
  if (pair?.[0] === key) return pair[1];
  if (pair?.[1] === key) return pair[0];
  return null;
}

/** Switching to a third tab replaces only the focused side, even while compact. */
export function selectTerminalSide(
  pair: TerminalSplit | null,
  previous: number | null,
  next: number | null,
): TerminalSplit | null {
  if (!pair || previous === null || next === null || !pair.includes(previous)) return null;
  if (pair.includes(next)) return pair;
  return previous === pair[0] ? [next, pair[1]] : [pair[0], next];
}

// Leave room for the shell and the Restart / Close actions at either extreme.
const MIN_PANE = 256;
export const TERMINAL_DIVIDER = 8;
export const TERMINAL_SPLIT_MIN_WIDTH = 2 * MIN_PANE + TERMINAL_DIVIDER;

export function terminalSplitLayout(width: number, preferred: number) {
  if (!Number.isFinite(width) || width < TERMINAL_SPLIT_MIN_WIDTH) return null;
  const available = Math.floor(width) - TERMINAL_DIVIDER;
  const max = available - MIN_PANE;
  const clamp = (left: number) => Math.min(max, Math.max(MIN_PANE, Math.round(left)));
  const left = clamp(available * (Number.isFinite(preferred) ? preferred : 0.5));
  return { left, available, min: MIN_PANE, max, ratio: (pixels: number) => clamp(pixels) / available };
}

export type TerminalSplitLayout = NonNullable<ReturnType<typeof terminalSplitLayout>>;
