import { expect, it, vi } from 'vitest';
import { findAnchor, FIND_ANCHOR_LIMIT } from '../lib/findAnchor';

it('selects the first visible occurrence or keeps a still visible source offset', () => {
  const measure = (i: number) => i < 4 ? 'above' : i > 6 ? 'below' : 'visible';
  expect(findAnchor(8, measure)).toEqual({ index: 4, visible: true });
  expect(findAnchor(8, measure, 5)).toEqual({ index: 5, visible: true });
  expect(findAnchor(8, measure, 3)).toEqual({ index: 4, visible: true });
  expect(findAnchor(8, measure, 7)).toEqual({ index: 4, visible: true });
});

it('prefers the next occurrence below the viewport before the last above it', () => {
  expect(findAnchor(6, (i) => i < 4 ? 'above' : 'below')).toEqual({ index: 4, visible: false });
  expect(findAnchor(6, () => 'above')).toEqual({ index: 5, visible: false });
  expect(findAnchor(6, () => 'below')).toEqual({ index: 0, visible: false });
  expect(findAnchor(6, () => 'missing')).toBeUndefined();
});

it('skips clipped or missing fragments when another visible hit is available', () => {
  const positions = ['above', 'clipped', 'missing', 'visible', 'below'] as const;
  expect(findAnchor(5, (i) => positions[i]!, 1)).toEqual({ index: 3, visible: true });
  expect(findAnchor(3, (i) => positions[i]!)).toEqual({ index: 1, visible: false });
  expect(findAnchor(400, (i) => i === 200 ? 'missing' : i > 30 ? 'below' : 'visible'))
    .toEqual({ index: 0, visible: true });
});

it.each([0, 1, 9, 12, 48, 99, 1024, 12_663, 11_500_000])(
  'uses bounded measurements in a transcript with %i hits, independent of scroll depth',
  (count) => {
    for (const line of new Set([0, Math.floor(count / 3), Math.max(0, count - 1), count])) {
      const probe = vi.fn((i: number) => i < line ? 'above' as const : i === line ? 'visible' as const : 'below' as const);
      expect(findAnchor(count, probe, 1)).toEqual(count
        ? { index: Math.min(line, count - 1), visible: line < count } : undefined);
      expect(probe.mock.calls.length).toBeLessThanOrEqual(FIND_ANCHOR_LIMIT);
      const visited = probe.mock.calls.map(([i]) => i);
      expect(new Set(visited).size).toBe(visited.length);
      expect(visited.every((i) => i >= 0 && i < count)).toBe(true);
    }
  },
);
