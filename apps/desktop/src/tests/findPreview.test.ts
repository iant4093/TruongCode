import { expect, it } from 'vitest';
import { previewIndex, previewStart, previewWheel } from '../lib/findPreview';

it('accepts only exact one-based match numbers and never clamps a typo', () => {
  expect(previewIndex('1', 1191)).toBe(0);
  expect(previewIndex('375', 1191)).toBe(374);
  expect(previewIndex('1191', 1191)).toBe(1190);
  for (const invalid of ['0', '01', '', '+5', '-1', ' 7', '8 ', '2.5', '9e1', '1192', '9007199254740993']) {
    expect(previewIndex(invalid, 1191)).toBeNull();
  }
  expect(previewIndex('1', 0)).toBeNull();
});

it('addresses one bounded page at the edges and across a million matches', () => {
  expect(previewStart(374, 77, 1191)).toBe(371);
  expect(previewStart(69, 70, 1191)).toBe(63);
  expect(previewStart(77, 70, 1191)).toBe(77);
  expect(previewStart(0, 1190, 1191)).toBe(0);
  expect(previewStart(1190, 0, 1191)).toBe(1184);
  for (const size of [8, 11, 23, 1191, 1_000_000]) {
    for (const index of [0, 1, Math.floor(size / 2), size - 2, size - 1]) {
      const start = previewStart(index, 0, size);
      expect(start).toBeGreaterThanOrEqual(0);
      expect(index).toBeGreaterThanOrEqual(start);
      expect(index).toBeLessThan(start + 7);
      expect(start + 7).toBeLessThanOrEqual(size);
    }
  }
});

const wheel = {
  deltaMode: 0, deltaX: 0, deltaZ: 0, deltaY: 24, ctrlKey: false, altKey: false,
  metaKey: false, shiftKey: false, defaultPrevented: false, cancelable: true,
};
it('accumulates precise scrolling, resets on reversal, caps flings and respects detents', () => {
  const delta = (deltaY: number, prior = 0, deltaMode = 0) => previewWheel({ ...wheel, deltaMode, deltaY }, prior);
  expect(delta(12.5)).toEqual({ steps: 0, remainder: 12.5 });
  expect(delta(12.5, 12.5)).toEqual({ steps: 1, remainder: 1 });
  expect(delta(-27, 12)).toEqual({ steps: -1, remainder: -3 });
  expect(delta(241, 0)).toEqual({ steps: 4, remainder: 1 });
  expect(delta(-241, 0)).toEqual({ steps: -4, remainder: -1 });
  expect(delta(-120, 20, 1)).toEqual({ steps: -1, remainder: 0 });
  expect(delta(3, 12, 2)).toEqual({ steps: 1, remainder: 0 });
});

it('leaves scrolling, zoom, horizontal swipes and unsupported input alone', () => {
  for (const change of [
    { ctrlKey: true }, { metaKey: true }, { shiftKey: true }, { altKey: true }, { defaultPrevented: true },
    { cancelable: false }, { deltaX: 28 }, { deltaZ: 1 }, { deltaMode: 4 },
    { deltaY: 0 }, { deltaY: Number.NaN }, { deltaX: Number.POSITIVE_INFINITY },
  ]) {
    expect(previewWheel({ ...wheel, ...change }, 2)).toBeNull();
  }
});
