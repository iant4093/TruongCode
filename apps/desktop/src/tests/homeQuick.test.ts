import { expect, it } from 'vitest';
import { quickMatches, QUICK_TITLE_LIMIT } from '../lib/homeQuick';
import { NOW, session } from './fixtures';

const local = '/work/one';
const away = '/work/two';
const rows = Array.from({ length: 15 }, (_, i) => ({
  ...session({ id: String(10000000 + i) + '-1111-4111-8111-111111111111',
    title: i === 0 || i === 8 ? 'Café notes' : 'Note ' + i, updated_at: NOW - i }),
  workspace_path: i === 0 ? local : away,
}));
const names = new Map([[local, 'Studio'], [away, '雪 Café']]);

it('orders titles before project matches, then pins before recency without repeats', () => {
  const pinned = [rows[13]!.id, rows[8]!.id];
  const found = quickMatches(rows, ' CAFÉ ', pinned, names);
  expect(found).toEqual([8, 0, 13, 1, 2, 3, 4, 5].map(i => rows[i]));
  expect(found).toHaveLength(QUICK_TITLE_LIMIT);
  expect(new Set(found).size).toBe(found.length);
  expect(found[0]).toBe(rows[8]);
});

it.each(['雪', '  雪 CAFE ', '雪 Cafe\u0301', '雪 café'])('matches just a visible project with %s', text => {
  expect(quickMatches(rows, text, [], names)).toEqual(rows.slice(1, 9));
});

it('keeps explicit accents, paths, blank names and pasted references distinct', () => {
  const target = rows[1]!;
  expect(quickMatches(rows, '雪 Cafè', [], names)).toEqual([]);
  expect(quickMatches(rows, 'work', [], names)).toEqual([]);
  expect(quickMatches(rows, 'work', [], new Map([[away, away]]))).toEqual([]);
  expect(quickMatches(rows, ' ', [], names)).toEqual([]);
  for (const text of [target.id, '@session:' + target.id]) {
    const spoof = new Map([[local, text], [away, text]]);
    expect(quickMatches(rows, text, [], spoof)).toEqual([target]);
    expect(quickMatches(rows.slice(2), text, [], spoof)).toEqual([]);
  }
});
