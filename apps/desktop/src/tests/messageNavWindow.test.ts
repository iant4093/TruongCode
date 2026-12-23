import { expect, it } from 'vitest';
import { PROMPT_HEIGHT, promptIndices, promptPage, promptTop, promptViewport } from '../lib/messageNavWindow';

it('covers every partially visible prompt and exactly one pinned option regardless of scroll position', () => {
  const count = 10_000;
  for (const top of [0, 0.5, 6, 7.33, 3091.2, 100_000, 359_915]) {
    for (const height of [91, 164, 403]) {
      const view = promptViewport(top, height);
      for (const active of [0, 742, Math.min(count - 1, promptTop(top)), count - 1]) {
        const positions = promptIndices(count, active, view);
        expect(positions).toEqual([...new Set(positions)].sort((a, b) => a - b));
        expect(positions).toContain(active);
        expect(positions.length).toBeLessThan(28);
        for (let i = promptTop(top); i < count && 6 + i * PROMPT_HEIGHT < top + height; i++) {
          expect(positions).toContain(i);
        }
      }
    }
  }
});

it('never picks a row outside a shorter result set while the layout is changing', () => {
  expect(promptViewport(-325.5, 360)).toEqual(promptViewport(0, 360));
  const previous = promptViewport(20_000, 360);
  expect(promptIndices(0, 0, previous)).toEqual([]);
  expect(promptIndices(130, 100, previous)).toEqual([100]);
  expect(promptIndices(3, 2, null)).toEqual([0, 1, 2]);
  expect(promptPage(0, 800, 408, 1)).toBe(10);
  expect(promptPage(10, 800, 408, -1)).toBe(0);
  expect(promptPage(2, 3, 408, 1)).toBe(2);
  expect(promptPage(2, 3, 408, -1)).toBe(0);
  expect(promptPage(0, 3, 0, 1)).toBe(1);
});
