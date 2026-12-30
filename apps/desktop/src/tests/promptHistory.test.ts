import { describe, expect, it } from 'vitest';
import { MAX_DRAFT_LENGTH, MAX_HISTORY_PROMPT_LENGTH, MAX_PROMPT_HISTORY } from '../lib/drafts';
import { ordinaryPrompt, promptHits, recallablePrompt, searchablePrompts } from '../lib/promptHistory';

describe('prompt search', () => {
  it('applies the ordinary draft guard and the stricter global history size separately', () => {
    const max = 'x'.repeat(MAX_DRAFT_LENGTH);
    const short = max.slice(0, MAX_HISTORY_PROMPT_LENGTH);
    expect(ordinaryPrompt(max)).toBe(max);
    expect(ordinaryPrompt(max + 'x')).toBeUndefined();
    expect(ordinaryPrompt(short + '\nTOKEN=example')).toBeUndefined();
    expect(recallablePrompt(short)).toBe(short);
    expect(recallablePrompt(short + 'x')).toBeUndefined();
    expect(recallablePrompt(max)).toBeUndefined();
  });
  it('vetoes recognizable legacy context without extracting a question from a string', () => {
    for (const hidden of [
      'Quoted context:\n> private\n\nMy question', 'intro\nQuoted context:\n> private',
      '/demo:lookup argument', '!command', '/inspect argument', 'Read @data.txt [local context 1 of 2, file]',
      'Look @a.png [attachment 2 of 2, image]', 'attachment references\nphoto', 'Read @pasted-text-1.txt',
      'Local folder "foo" is pasted below', '<background-result>out', 'do not print\u202e',
      'API key = value', 'bearer example', 'sk-placeholder', 'ghp_example', 'Cookie: value', 'hello\0world',
      'Review https://user:example@invalid.local/path', 'postgres://demo:example@invalid.local',
    ]) {
      expect(ordinaryPrompt(hidden)).toBeUndefined();
      expect(recallablePrompt(hidden)).toBeUndefined();
      expect(searchablePrompts(['my text', hidden, 'other text'])).toEqual(['my text', 'other text']);
    }
    expect(searchablePrompts(['@unresolved', '  普通の質問 🔍   ', 'How does token usage work?']))
      .toEqual(['@unresolved', '普通の質問 🔍', 'How does token usage work?']);
  });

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

  it('matches dotted I and canonically equal accents without stripping distinctions or changing case', () => {
    const text = 'İzmir İstanbul Cafe\u0301';
    expect(promptHits([text], 'i\u0307STANBUL')).toEqual([
      { index: 0, before: 'İzmir ', match: 'İstanbul', after: ' Cafe\u0301' },
    ]);
    expect(promptHits(['i\u0307zmir'], 'İzmir')[0]?.match).toBe('i\u0307zmir');
    expect(promptHits(['İzmir'], 'i')[0]?.match).toBe('İ');
    expect(promptHits([text], 'CAFÉ')[0]?.match).toBe('Cafe\u0301');
    expect(promptHits(['ÉDITION'], 'e\u0301dition')[0]?.match).toBe('ÉDITION');
    expect(promptHits(['각'], '각')[0]?.match).toBe('각');
    expect(promptHits(['ΕΛΛΗΝΙΚΟΣ'], 'ος')[0]?.match).toBe('ΟΣ');
    expect(promptHits(['ΕΛΛΗΝΙΚΟΣ'], 'οσ')[0]?.match).toBe('ΟΣ');
    expect(promptHits(['éclair'], 'eclair')).toEqual([]);
    expect(promptHits(['ı'], 'i')).toEqual([]);
    expect(promptHits(['Straße'], 'strasse')).toEqual([]);
  });

  it('returns the original span across line breaks, tabs and repeated spaces with literal punctuation', () => {
    const span = '東京\n\n \tİstanbul\u00a0 [A-Z].*';
    const prompt = 'Look ' + span + ' next';
    expect(promptHits([prompt], '  東京 i\u0307stanbul  [a-z].* ')).toEqual([
      { index: 0, before: 'Look ', match: span, after: ' next' },
    ]);
    expect(promptHits(['A   B', 'A\r\n B', 'AB'], 'a\t b').map(r => r.match)).toEqual(['A   B', 'A\r\n B']);
    expect(promptHits([prompt], '\t\u2003 \n')).toEqual([{ index: 0, before: '', match: '', after: prompt }]);
    expect(promptHits(['a '.repeat(24_999)], 'a '.repeat(124) + 'b')).toEqual([]);
  });

  it('highlights whole graphemes and locates both edges even across long runs and block boundaries', () => {
    const cluster = '👨🏻‍💻';
    expect(promptHits(['Look ' + cluster + ' behind'], '👨')).toEqual([
      { index: 0, before: 'Look ', match: cluster, after: ' behind' },
    ]);
    expect(promptHits(['İ ' + cluster + ' now'], '💻')).toEqual([
      { index: 0, before: 'İ ', match: cluster, after: ' now' },
    ]);
    expect(promptHits(['e\u0301'], '\u0301')[0]?.match).toBe('e\u0301');
    const prefix = 'İ e\u0301\n\t元 '.repeat(430);
    const span = 'Review' + '\n  '.repeat(1100) + 'cafe\u0301';
    for (const text of [span + prefix, prefix + span, prefix + span + prefix]) {
      expect(promptHits([text], 'review café')[0]?.match).toBe(span);
    }
    const marks = '\u0301\u0323'.repeat(12_000);
    expect(promptHits(['e' + marks + ' ' + span], 'review café')[0]?.match).toBe(span);
    const clipped = promptHits(['a'.repeat(139) + cluster + ' continuation'], '')[0]!;
    expect(clipped.after).toBe('a'.repeat(139) + cluster + '…');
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
