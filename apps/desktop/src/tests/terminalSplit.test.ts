import { describe, expect, it } from 'vitest';
import {
  TERMINAL_DIVIDER, TERMINAL_SPLIT_MIN_WIDTH, peerTerminal, selectTerminalSide, terminalSplitLayout,
} from '../lib/terminalSplit';

describe('terminal pane ownership', () => {
  const split = [9, 2] as const;

  it('keeps the tab pair and left/right order stable across activation', () => {
    expect(selectTerminalSide(split, 9, 2)).toBe(split);
    expect(selectTerminalSide(split, 2, 9)).toBe(split);
    expect(selectTerminalSide(split, 9, 9)).toBe(split);
    expect(peerTerminal(split, 9)).toBe(2);
    expect(peerTerminal(split, 2)).toBe(9);
    expect(peerTerminal(split, 3)).toBeNull();
    expect(peerTerminal(null, 9)).toBeNull();
  });

  it('swaps only the focused side for a hidden tab and drops stale pairs', () => {
    expect(selectTerminalSide(split, 9, 4)).toEqual([4, 2]);
    expect(selectTerminalSide(split, 2, 4)).toEqual([9, 4]);
    expect(selectTerminalSide(split, 7, 4)).toBeNull();
    expect(selectTerminalSide(split, 9, null)).toBeNull();
    expect(selectTerminalSide(null, 9, 4)).toBeNull();
  });

  it('collapses at tiny widths and respects both pane minimums at every ratio', () => {
    for (const width of [0, -1, Infinity, NaN, TERMINAL_SPLIT_MIN_WIDTH - 1]) {
      expect(terminalSplitLayout(width, 0.5)).toBeNull();
    }
    for (const width of [TERMINAL_SPLIT_MIN_WIDTH, 631, 780, 945.8, 1920, 4096]) {
      for (const preferred of [-1, 0, 0.25, 0.5, 0.92, 1, 2, NaN]) {
        const layout = terminalSplitLayout(width, preferred);
        if (!layout) throw new Error('Expected split panes');
        const { left, available, min, max, ratio } = layout;
        expect(available + TERMINAL_DIVIDER).toBe(Math.floor(width));
        expect(left).toBeGreaterThanOrEqual(min);
        expect(available - left).toBeGreaterThanOrEqual(min);
        expect(ratio(-80)).toBe(min / available);
        expect(ratio(9999)).toBe(max / available);
        expect(terminalSplitLayout(width, ratio(left))?.left).toBe(left);
      }
    }
  });
});
