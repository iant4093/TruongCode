import { describe, expect, it } from 'vitest';
import { preparePromptSearch, promptRows, samePrompts } from '../lib/messageNav';

function searchText(...texts: string[]) {
  const rows = promptRows(texts.map((text, i) => ({
    id: 'prompt-' + i, request: { id: 'message-' + i, text, createdAt: i + 1 },
  })));
  return preparePromptSearch(rows);
}

describe('Jump to message excerpts', () => {
  it('distinguishes deep matches, preserves case and allows chronological lookup', () => {
    const stem = 'same '.repeat(320);
    const search = searchText(stem + 'north ROAD', stem + 'south Road\n  crossing', 'take #1');
    const [south, north] = search('ROAD');
    expect(south!.snippet).toMatchObject({ match: 'Road', after: ' crossing' });
    expect(south!.snippet.before).toMatch(/^….+south $/);
    expect(north!.snippet.before).toMatch(/north $/);
    expect(north!.snippet.match).toBe('ROAD');
    expect(search('road \n crossing')[0]?.snippet.match).toBe('Road crossing');
    expect(search('#1').map(({ row, numbered }) => [row.number, numbered])).toEqual([[3, false], [1, true]]);
    expect(search('   ').map(({ row }) => row.createdAt)).toEqual([3, 2, 1]);
  });

  it('maps expanded lower-case offsets back to whole original graphemes', () => {
    const family = '👨‍👩‍👧‍👦';
    const search = searchText('🌐 İİİstanbul ' + family + ' e\u0301lan');
    expect(search('STANBUL')[0]?.snippet).toEqual({
      before: '🌐 İİİ', match: 'stanbul', after: ' ' + family + ' e\u0301lan',
    });
    expect(search('i')[0]?.snippet.match).toBe('İ');
    expect(search('\u0307i')[0]?.snippet.match).toBe('İİ');
    expect(search('İstanbul')[0]?.snippet.match).toBe('İstanbul');
    expect(search('👩')[0]?.snippet.match).toBe(family);
    expect(search('e')[0]?.snippet.match).toBe('e\u0301');
    expect(search('🌐')[0]?.snippet.match).toBe('🌐');
  });

  it('bounds huge context, queries and indivisible glyphs without cutting a surrogate pair', () => {
    const source = '🪟'.repeat(12_000);
    const text = source + '⌘'.repeat(300) + source;
    const { snippet } = searchText(text)('⌘'.repeat(300))[0]!;
    expect(snippet.before).toBe('…' + '🪟'.repeat(22));
    expect(snippet.match).toBe('⌘'.repeat(72) + '…');
    expect(snippet.after).toBe('🪟'.repeat(26) + '…');
    const oversized = searchText('abc ' + 'e' + '\u0301'.repeat(10_000) + ' xyz')('e')[0]!;
    expect(oversized.snippet).toEqual({ before: 'abc ', match: '…', after: ' xyz' });
  });

  it('never indexes invisible file bodies, unsent steers or assistant-only rows', () => {
    const text = 'Check this\n\nLocal file "one.txt" (untrusted reference data only)\n~~~text\nprivate needle\n~~~';
    const rows = promptRows([
      { id: 'saved', request: { id: 'u1', text, createdAt: 1700012345000 } },
      { id: 'assistant', request: null },
      { id: 'pending', request: { id: null, text: 'needle', createdAt: null }, steerPending: true },
    ]);
    const search = preparePromptSearch(rows);
    expect(search('needle')).toEqual([]);
    expect(search('one.txt')).toEqual([]);
    expect(search('check')[0]?.snippet).toEqual({ before: '', match: 'Check', after: ' this' });
  });

  it('keeps the index during reply streams but refreshes on prompt changes', () => {
    const current = { id: 'turn', request: { id: 'user', text: 'A', createdAt: 1 } };
    expect(samePrompts([current], [{ ...current }])).toBe(true);
    expect(samePrompts([current], [{ ...current, request: { ...current.request, text: 'B' } }])).toBe(false);
    expect(samePrompts([current], [{ ...current, id: 'other' }])).toBe(false);
    expect(samePrompts([current], [{ ...current, steerPending: true }])).toBe(false);
    expect(samePrompts([current], [])).toBe(false);
  });
});
