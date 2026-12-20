import { describe, expect, it } from 'vitest';
import {
  addMessageQuote,
  changeQuoteComment,
  composePromptWithQuotes,
  editingQuoteComment,
  MAX_FILE_CONTEXT_CHARS,
  MAX_QUOTE_COMMENT_CHARS,
  validQuoteComment,
  type MessageQuote,
  type QuoteCommentAction,
} from '../lib/messageQuotes';

const source: MessageQuote = {
  id: 'one', role: 'file', text: '  original\n\n    detail', detail: 'src/t.ts:10-12',
  turnId: 'turn', messageId: 'message',
};
const other: MessageQuote = {
  id: 'two', role: 'assistant', text: 'Hello', turnId: 'second', messageId: null,
};
const initial = [source, other];
const edit = (quotes: readonly MessageQuote[], action: QuoteCommentAction) =>
  changeQuoteComment(quotes, quotes[0], action);

describe('quote comments', () => {
  it('keeps every evidence line in the block and appends the saved user paragraph to the right card', () => {
    const opened = edit(initial, { type: 'open' });
    const typed = edit(opened, { type: 'edit', text: '  My note\r\n  keep spacing  ' });
    expect(editingQuoteComment(typed)).toBe(true);
    expect(composePromptWithQuotes('Next', typed)).toBe(composePromptWithQuotes('Next', initial));
    const saved = edit(typed, { type: 'save' });
    expect(editingQuoteComment(saved)).toBe(false);
    expect(saved[0]).toEqual({ ...source, comment: 'My note\n  keep spacing' });
    expect(saved[1]).toBe(other);
    expect(composePromptWithQuotes('Next', saved)).toBe(
      'Quoted context:\n> [File · src/t.ts:10-12]   original\n>\n>     detail\n\n' +
      'My note\n  keep spacing\n\n> [Assistant] Hello\n\nNext',
    );
    expect(addMessageQuote(saved, source, { id: 'extra' }).reason).toBe('duplicate');
    expect(addMessageQuote([], saved[0], { id: source.id }).quote).toEqual(source);
  });

  it('supports an explicit cancel and clearing a saved comment without deleting the quote', () => {
    const before = [{ ...source, comment: 'First' }];
    const opened = edit(before, { type: 'open' });
    expect(opened[0].commentDraft).toBe('First');
    const changed = edit(opened, { type: 'edit', text: ' \n ' });
    expect(edit(changed, { type: 'cancel' })).toEqual(before);
    const cleared = edit(changed, { type: 'save' });
    expect(cleared).toEqual([source]);
    expect(composePromptWithQuotes('Prompt', cleared)).toBe(composePromptWithQuotes('Prompt', [source]));
  });

  it('ignores stale writes after removal, replacement, later edits, cancel or another editor opening', () => {
    const opened = edit(initial, { type: 'open' });
    expect(changeQuoteComment(opened, other, { type: 'open' })).toBe(opened);
    const written = edit(opened, { type: 'edit', text: 'Latest' });
    for (const current of [written, [{ ...opened[0] }], edit(opened, { type: 'cancel' }), []]) {
      expect(changeQuoteComment(current, opened[0], { type: 'edit', text: 'Late' })).toBe(current);
      expect(changeQuoteComment(current, opened[0], { type: 'save' })).toBe(current);
    }
    expect(edit(initial, { type: 'edit', text: 'unopened' })).toBe(initial);
  });

  it('rejects excessive or malformed edits as a whole without clipping source or prompt', () => {
    const text = 'x'.repeat(MAX_FILE_CONTEXT_CHARS);
    const opened = edit([{ ...source, text }], { type: 'open' });
    const full = '🌕'.repeat(MAX_QUOTE_COMMENT_CHARS);
    expect(validQuoteComment(full)).toBe(true);
    const written = edit(opened, { type: 'edit', text: full });
    for (const value of [full + 'y', 'z'.repeat(1_000_000), '\ud800', '\udc00']) {
      expect(validQuoteComment(value)).toBe(false);
      expect(edit(written, { type: 'edit', text: value })).toBe(written);
    }
    const prompt = '  Full question  ';
    expect(composePromptWithQuotes(prompt, edit(written, { type: 'save' }))).toBe(
      'Quoted context:\n> [File · src/t.ts:10-12] ' + text + '\n\n' + full + '\n\n' + prompt,
    );
  });
});
