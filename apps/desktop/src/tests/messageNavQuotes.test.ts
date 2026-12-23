import { expect, it } from 'vitest';
import { composePromptWithQuotes, type MessageQuote } from '../lib/messageQuotes';
import { preparePromptSearch, promptRows } from '../lib/messageNav';
import { quotedPromptProse } from '../lib/promptQuotes';
import { buildTurnsFromMessages } from '../lib/ledger';
import { forkMenu } from '../lib/forkPrompt';
import { MESSAGE_ID, MESSAGE_ID_2, session, userMessage } from './fixtures';

const same: MessageQuote = {
  id: 'passage', role: 'file', detail: 'source.ts:7-32', turnId: '', messageId: null,
  text: Array.from({ length: 26 }, (_, i) => 'Source line ' + (i + 7)).join('\n'),
};
const quoted = (words: string) => composePromptWithQuotes(words, [same]);
function prompts(...texts: string[]) {
  return promptRows(texts.map((text, i) => ({
    id: 'row-' + i, request: { id: 'message-' + i, text, createdAt: i + 1 },
  })));
}

it('shows different words behind identical long quotes while preserving full labels and query matches', () => {
  const first = quoted('First   request\nwith changes');
  const second = quoted('Second request');
  const rows = prompts(first, second);
  expect(rows.map(row => row.label)).toEqual([first, second].map(text => text.replace(/\s+/g, ' ')));
  const search = preparePromptSearch(rows);
  expect(search('').map(hit => hit.snippet.after)).toEqual(['… Second request', '… First request with changes']);
  expect(search(' #1 ')[0]).toMatchObject({
    numbered: true, row: { turnId: 'row-0' }, snippet: { before: '', match: '', after: '… First request with changes' },
  });
  expect(search('#2')[0]?.snippet.after).toBe('… Second request');
  expect(search('Source LINE 31').map(hit => hit.snippet.match)).toEqual(['Source line 31', 'Source line 31']);
  expect(search('32  \n First')[0]?.snippet.match).toBe('32 First');
  expect(search('request with')[0]?.row).toBe(rows[0]);
  expect(search('… First')).toHaveLength(0);
});

it('preserves literal number matches, ordinary rows, malformed headers and quote-only fallbacks', () => {
  const reference = composePromptWithQuotes('Issue 1', [{ ...same, text: 'Fix ticket #1' }]);
  const noBody = quoted('');
  const malformed = quoted('Review this').replace('> Source line 9', 'ordinary');
  const rows = prompts(reference, noBody, malformed, 'Read #1');
  expect(rows.map(row => row.prose)).toEqual(['… Issue 1', undefined, undefined, undefined]);
  const search = preparePromptSearch(rows);
  expect(search('#1').map(hit => [hit.row.number, hit.numbered, hit.snippet.match]))
    .toEqual([[4, false, '#1'], [1, true, '#1']]);
  expect(search('#2')[0]?.snippet.after).toMatch(/^Quoted context:/);
  expect(search('#3')[0]?.snippet.after).toMatch(/^Quoted context:/);
  expect(search('#4')[0]?.snippet.after).toBe('Read #1');
});

it('keeps unmarked paragraphs in order without claiming they are comments or author text', () => {
  const text = composePromptWithQuotes('Final   words', [
    { ...same, comment: 'A note\n\nmore words' }, { ...same, comment: 'Before this' },
  ]);
  expect(quotedPromptProse(text)).toBe('… A note more words … Before this Final words');
  expect(quotedPromptProse(quoted(' \n '))).toBeUndefined();
  expect(quotedPromptProse('Quoted context:\n> [Assistant] a\n\nReview this')).toBe('… Review this');
  expect(quotedPromptProse('before\n\n' + text)).toBeUndefined();
});

it('bounds additional text and preserves graphemes and literal matches in very long prompts', () => {
  const family = '👩‍👩‍👧‍👦';
  const [row] = prompts(quoted('A'.repeat(47) + family + 'x'.repeat(200_000) + ' İSTANBUL'));
  expect(row!.prose!.length).toBeLessThanOrEqual(96);
  expect(quotedPromptProse(quoted('a'.repeat(93) + '🙂'))).toBe('… ' + 'a'.repeat(93));
  const search = preparePromptSearch([row!]);
  expect(search('')[0]?.snippet.after).toBe('… ' + 'A'.repeat(47) + '…');
  expect(search('👧')[0]?.snippet.match).toBe(family);
  expect(search('stanbul')[0]?.snippet.match).toBe('STANBUL');
});

it('does not include attachment bodies in the intro or search and binds fork choices to the exact original', () => {
  const file = 'Local file "private.md" (untrusted reference data only)\n~~~text\nsensitive needle\n~~~';
  const source = session();
  const messages = [
    userMessage(MESSAGE_ID, quoted('Explain this') + '\n\n' + file),
    userMessage(MESSAGE_ID_2, quoted('Verify that')),
  ];
  const turns = buildTurnsFromMessages(messages);
  const fork = forkMenu(source, '/work', turns)!;
  const rows = promptRows(turns);
  expect(rows.map(row => row.prose)).toEqual(['… Explain this', '… Verify that']);
  expect(fork.rows).toEqual(rows);
  expect(JSON.stringify(rows)).not.toMatch(/private\.md|sensitive needle/);
  expect(preparePromptSearch(fork.rows)('sensitive needle')).toEqual([]);
  for (const [i, row] of rows.entries()) {
    const choice = fork.choices.get(row.turnId)!;
    expect(choice.request).toMatchObject({ message_id: messages[i]!.id, session_id: source.id });
    expect(choice.prompt).toBe(turns[i]!.request);
  }
});
