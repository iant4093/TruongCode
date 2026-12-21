import { describe, expect, it } from 'vitest';
import { MAX_HISTORY_PROMPT_LENGTH, MAX_PROMPT_HISTORY } from '../lib/drafts';
import { promptHits, searchablePrompts } from '../lib/promptHistory';

describe('prompt search', () => {
  it('only searches validated plain text in newest-first order', () => {
    const rows = searchablePrompts([
      '', ' /secret TOKEN=value', '/connect secret', ' /help', '/worktree create branch',
      ' !ls', 'Quoted context:\n> from another chat\n\nExplain this',
      'a'.repeat(MAX_HISTORY_PROMPT_LENGTH + 1), 'First', ' First ', 'Second', 'First',
      ...Array.from({ length: 80 }, (_, i) => String(i)),
    ]);
    expect(rows.slice(0, 4)).toEqual(['First', 'Second', 'First', '0']);
    expect(rows.length).toBeLessThanOrEqual(MAX_PROMPT_HISTORY);
    expect(searchablePrompts(['/work/src/main.rs has a bug'])).toEqual(['/work/src/main.rs has a bug']);
  });

  it('treats a query literally, preserves source offsets and highlights beyond the initial snippet', () => {
    const entries = ['İstanbul 🔍', 'ÄBC.*[a-z]$', 'a'.repeat(500) + 'target', '🔍'.repeat(300)];
    expect(promptHits(entries, '  STANBUL  ')).toEqual([{ index: 0, before: 'İ', match: 'stanbul', after: ' 🔍' }]);
    expect(promptHits(entries, 'äbc.*[A-Z]$')).toEqual([{ index: 1, before: '', match: 'ÄBC.*[a-z]$', after: '' }]);
    expect(promptHits(entries, 'TARGET')).toEqual([{ index: 2, before: 'a'.repeat(10) + '…' + 'a'.repeat(10), match: 'target', after: '' }]);
    const delayed = promptHits(['First note ' + '🔍'.repeat(300) + 'needle', 'Other note ' + '🔍'.repeat(300) + 'needle'], 'needle');
    expect(delayed.map((row) => row.before)).toEqual(['First note…' + '🔍'.repeat(5), 'Other note…' + '🔍'.repeat(5)]);
    expect(promptHits(entries, '.+')).toEqual([]);
    expect(promptHits(entries, ' ').map((hit) => hit.index)).toEqual([0, 1, 2, 3]);
    expect(promptHits(['x' + entries[3]], '')[0]?.after).toBe('x' + '🔍'.repeat(70) + '…');
  });
});
