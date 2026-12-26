import { expect, it } from 'vitest';
import { overviewKey, overviewMarks, overviewScroll, overviewThumb, type ReviewOverviewModel } from '../lib/reviewOverview';

it('aligns replacements, wrapped rows, comment ticks and the current match without repeating split anchors', () => {
  const marks = overviewMarks([
    { top: 128, bottom: 160, change: 'remove', comment: true, find: 'match' },
    { top: 256, bottom: 320, change: 'add' },
    { top: 128, bottom: 160, change: 'add', comment: true, find: 'current' },
    { top: 261, bottom: 285, find: 'match' },
    { top: 300, bottom: 300, change: 'remove' },
    { top: 4120, bottom: 4130, comment: true },
  ], 4096);
  expect(marks.map(mark => [mark.kind, mark.anchor])).toEqual([
    ['mixed', 128], ['add', 256], ['comment', 128], ['current', 128], ['match', 261],
  ]);
  expect(marks[1].to - marks[1].from).toBe(64 / 4096);
  expect(overviewMarks([{ top: 0, bottom: 1, comment: true }], 0)).toEqual([]);
  expect(overviewMarks([
    { top: 100, bottom: 200, change: 'remove' }, { top: 200, bottom: 300, change: 'add' },
  ], 1000)).toEqual([{ from: 12 / 128, to: 39 / 128, kind: 'mixed', anchor: 100 }]);
});

it('bounds markers even when every displayed row has a change, a comment and Find highlighting', () => {
  const total = 32000;
  function* dense() {
    for (let i = 0; i < total; i++) yield {
      top: i, bottom: i + 1, change: i % 2 ? 'remove' as const : 'add' as const,
      comment: true, find: i === 17641 ? 'current' as const : 'match' as const,
    };
  }
  const marks = overviewMarks(dense(), total);
  expect(marks.length).toBeLessThanOrEqual(256);
  expect(marks.filter(mark => mark.kind === 'mixed')).toHaveLength(1);
  expect(marks.filter(mark => mark.kind === 'comment')).toHaveLength(64);
  expect(marks.filter(mark => mark.kind === 'match')).toHaveLength(63);
  expect(marks.find(mark => mark.kind === 'current')?.anchor).toBe(17641);
});

const model: ReviewOverviewModel = {
  header: 24, height: 200, thumb: 16, limit: 10000,
  marks: overviewMarks([
    { top: 3, bottom: 6, comment: true },
    { top: 20, bottom: 26, change: 'add' },
    { top: 301, bottom: 312, change: 'remove' },
    { top: 10000, bottom: 10004, change: 'add' },
  ], 10200),
};

it('maps the minimum viewport lens to the exact edges, clamping overscroll at any zoom', () => {
  for (const y of [0, 1, 313.75, 5000, 10000]) {
    expect(overviewScroll(model, overviewThumb(model, y))).toBeCloseTo(y, 8);
  }
  expect(overviewScroll(model, -30)).toBe(0);
  expect(overviewScroll(model, 201)).toBe(10000);
  expect(overviewThumb(model, 11000)).toBe(184);
});

it('moves between change bands or pages without cycling into other files', () => {
  expect(overviewKey(model, 0, 'ArrowDown')).toBe(20);
  expect(overviewKey(model, 19.5, 'ArrowDown')).toBe(301);
  expect(overviewKey(model, 18.75, 'ArrowDown')).toBe(301);
  expect(overviewKey(model, 301.5, 'ArrowUp')).toBe(20);
  expect(overviewKey(model, 302.25, 'ArrowUp')).toBe(20);
  expect(overviewKey(model, 20, 'ArrowUp')).toBe(0);
  expect(overviewKey(model, 10000, 'ArrowDown')).toBe(10000);
  expect(overviewKey(model, 200, 'PageUp')).toBe(20);
  expect(overviewKey(model, 9933, 'PageDown')).toBe(10000);
  expect(overviewKey(model, 400, 'Home')).toBe(0);
  expect(overviewKey(model, 400, 'End')).toBe(10000);
  expect(overviewKey(model, 400, ']')).toBeUndefined();
});
